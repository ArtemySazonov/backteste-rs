//! Exact price-level totals, independent of order identity and FIFO queues.
//! Both stores expose the same price-priority stream to the execution engine.
use super::{ring::Ring, BookError, OrderBookBackend};
use crate::{Decimal, Side};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub(super) enum Levels {
    Tree(BTreeMap<Decimal, u64>),
    Ring(Box<Ring>),
}

impl Default for Levels {
    fn default() -> Self {
        Self::Tree(BTreeMap::new())
    }
}

impl Levels {
    pub fn new(backend: OrderBookBackend, side: Side) -> Self {
        match backend {
            OrderBookBackend::Tree => Self::default(),
            OrderBookBackend::Ring {
                capacity,
                price_scale,
            } => Self::Ring(Box::new(Ring::new(side, capacity, price_scale))),
        }
    }

    pub fn backend(&self) -> OrderBookBackend {
        match self {
            Self::Tree(_) => OrderBookBackend::Tree,
            Self::Ring(ring) => ring.backend(),
        }
    }

    pub fn add(&mut self, price: Decimal, volume: u64) -> Result<(), BookError> {
        match self {
            Self::Tree(tree) => increase(tree.entry(price).or_default(), volume),
            Self::Ring(ring) => ring.add(price, volume),
        }
    }

    /// Return true when the final order at the level is gone.
    pub fn reduce(&mut self, price: Decimal, volume: u64) -> Result<bool, BookError> {
        match self {
            Self::Tree(tree) => reduce_tree(tree, price, volume),
            Self::Ring(ring) => ring.reduce(price, volume),
        }
    }

    /// Bypass the iterator merge for an inside quote. Zero is reserved for
    /// historical market orders and never participates in execution.
    pub fn best(&self, side: Side) -> Option<(Decimal, u64)> {
        let (tree, dense) = match self {
            Self::Tree(tree) => (tree, None),
            Self::Ring(ring) => (&ring.overflow, ring.best_resident()),
        };
        let sparse = match side {
            Side::Buy => tree
                .last_key_value()
                .filter(|(price, _)| price.coefficient() > 0),
            Side::Sell => tree.iter().find(|(price, _)| price.coefficient() > 0),
        };
        let Some((&price, &volume)) = sparse else {
            return dense;
        };
        if dense.is_some_and(|(resident, _)| better(side, resident, price)) {
            dense
        } else {
            Some((price, volume))
        }
    }

    pub fn iter(&self, side: Side) -> impl Iterator<Item = (Decimal, u64)> + '_ {
        let (tree, ring) = match self {
            Self::Tree(tree) => (tree, None),
            Self::Ring(ring) => (&ring.overflow, Some(ring.as_ref())),
        };
        let mut sparse = tree.iter();
        let mut sparse = std::iter::from_fn(move || {
            let (&price, &volume) = match side {
                Side::Buy => sparse.next_back(),
                Side::Sell => sparse.next(),
            }?;
            Some((price, volume))
        })
        .peekable();
        let mut dense = ring.into_iter().flat_map(Ring::iter).peekable();

        // Mid-window off-grid prices and old displaced levels can fall
        // between two resident prices. Merge lazily, even at depth one.
        std::iter::from_fn(move || {
            let Some(&(price, _)) = dense.peek() else {
                return sparse.next();
            };
            let take_sparse = sparse
                .peek()
                .is_some_and(|&(other, _)| better(side, other, price));
            if take_sparse {
                sparse.next()
            } else {
                dense.next()
            }
        })
    }
}

fn better(side: Side, a: Decimal, b: Decimal) -> bool {
    match side {
        Side::Buy => a > b,
        Side::Sell => a < b,
    }
}

pub(super) fn increase(total: &mut u64, volume: u64) -> Result<(), BookError> {
    *total = total.checked_add(volume).ok_or(BookError::Overflow)?;
    Ok(())
}

pub(super) fn reduce_tree(
    tree: &mut BTreeMap<Decimal, u64>,
    price: Decimal,
    volume: u64,
) -> Result<bool, BookError> {
    let total = tree.get_mut(&price).ok_or(BookError::UnknownOrder)?;
    *total = total.checked_sub(volume).ok_or(BookError::Overfill)?;
    let empty = *total == 0;
    if empty {
        tree.remove(&price);
    }
    Ok(empty)
}
