//! Exact price-level totals, independent of order identity and FIFO queues.
//! Both stores expose the same price-priority stream to the execution engine.
use super::{ring::Ring, OrderBookBackend, Totals};
use crate::{Decimal, Side};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub(super) enum Levels {
    Tree(BTreeMap<Decimal, Totals>),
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

    pub fn get(&self, price: Decimal) -> Option<Totals> {
        match self {
            Self::Tree(tree) => tree.get(&price).copied(),
            Self::Ring(ring) => ring.get(price),
        }
    }

    /// Install a checked absolute value. No arithmetic or validation during commit.
    pub fn set(&mut self, price: Decimal, totals: Totals) {
        match self {
            Self::Tree(tree) => set_tree(tree, price, totals),
            Self::Ring(ring) => ring.set(price, totals),
        }
    }

    /// Bypass the iterator merge for an inside quote. Zero is reserved for
    /// historical market orders and never participates in execution.
    pub fn best(&self, side: Side) -> Option<(Decimal, Totals)> {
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
        let Some((&price, &totals)) = sparse else {
            return dense;
        };
        if dense.is_some_and(|(resident, _)| better(side, resident, price)) {
            dense
        } else {
            Some((price, totals))
        }
    }

    pub fn iter(&self, side: Side) -> impl Iterator<Item = (Decimal, Totals)> + '_ {
        let (tree, ring) = match self {
            Self::Tree(tree) => (tree, None),
            Self::Ring(ring) => (&ring.overflow, Some(ring.as_ref())),
        };
        let mut sparse = tree.iter();
        let mut sparse = std::iter::from_fn(move || {
            let (&price, &totals) = match side {
                Side::Buy => sparse.next_back(),
                Side::Sell => sparse.next(),
            }?;
            Some((price, totals))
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

pub(super) fn set_tree(tree: &mut BTreeMap<Decimal, Totals>, price: Decimal, totals: Totals) {
    if totals.visible == 0 {
        tree.remove(&price);
    } else {
        tree.insert(price, totals);
    }
}
