//! A circular window of price ticks, oriented from best toward worse.
//! The sparse index is permanent storage for prices outside the window.
//! Every positive level lives in exactly one store, even across a large gap.
use super::{
    levels::{increase, reduce_tree},
    BookError, OrderBookBackend,
};
use crate::{Decimal, Side};
use std::{collections::BTreeMap, ops::Range};

#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    price: Decimal,
    volume: u64,
}

#[derive(Clone, Debug)]
pub(super) struct Ring {
    side: Side,
    scale: u32,
    /// Priority coordinate of the best resident level. Lower is always better.
    base: u128,
    /// Physical slot corresponding to base, valid while len > 0.
    head: usize,
    len: usize,
    slots: Vec<Slot>,
    occupied: Vec<u64>,
    pub overflow: BTreeMap<Decimal, u64>,
}

impl Ring {
    pub fn new(side: Side, capacity: usize, scale: u32) -> Self {
        Self {
            side,
            scale,
            base: 0,
            head: 0,
            len: 0,
            slots: vec![Slot::default(); capacity],
            occupied: vec![0; capacity.div_ceil(64)],
            overflow: BTreeMap::new(),
        }
    }

    pub fn backend(&self) -> OrderBookBackend {
        OrderBookBackend::Ring {
            capacity: self.slots.len(),
            price_scale: self.scale,
        }
    }

    // Decimal is canonical. A finer scale cannot be made coarser exactly.
    // Zero-priced MOEX market orders stay in the sparse snapshot path.
    fn key(&self, price: Decimal) -> Option<u128> {
        if price.coefficient() <= 0 {
            return None;
        }
        let extra = self.scale.checked_sub(price.scale())?;
        let ticks = (price.coefficient() as u128).checked_mul(10_u128.pow(extra))?;
        Some(match self.side {
            Side::Buy => u128::MAX - ticks,
            Side::Sell => ticks,
        })
    }

    fn wrap(&self, index: usize) -> usize {
        let capacity = self.slots.len();
        if index < capacity {
            index
        } else {
            index - capacity
        }
    }

    fn index(&self, key: u128) -> Option<usize> {
        let offset = key.checked_sub(self.base)?;
        (offset < self.slots.len() as u128).then(|| self.wrap(self.head + offset as usize))
    }

    pub fn add(&mut self, price: Decimal, volume: u64) -> Result<(), BookError> {
        let Some(key) = self.key(price) else {
            return increase(self.overflow.entry(price).or_default(), volume);
        };
        if let Some(index) = self.index(key) {
            let slot = &mut self.slots[index];
            if slot.volume != 0 {
                debug_assert_eq!(slot.price, price);
                return increase(&mut slot.volume, volume);
            }
        }
        // A previously displaced level can be inside the window again.
        // Keep it in one place until its last order is removed.
        if let Some(total) = self.overflow.get_mut(&price) {
            return increase(total, volume);
        }
        if self.len == 0 {
            self.base = key;
            self.head = 0;
        } else if key < self.base {
            self.advance(key);
        }
        let Some(index) = self.index(key) else {
            self.overflow.insert(price, volume);
            return Ok(());
        };
        self.slots[index] = Slot { price, volume };
        self.occupied[index / 64] |= 1 << (index % 64);
        self.len += 1;
        Ok(())
    }

    /// Rotate just the displaced arc. A gap of a billion ticks costs at
    /// most one bitmap traversal plus insertion of displaced live levels.
    fn advance(&mut self, key: u128) {
        let capacity = self.slots.len();
        let shift = (self.base - key).min(capacity as u128) as usize;
        let head = self.wrap(self.head + capacity - shift);
        for mut arc in arcs(head, shift, capacity) {
            while let Some(index) = occupied_in(&self.occupied, arc.clone()) {
                let slot = self.clear(index);
                let old = self.overflow.insert(slot.price, slot.volume);
                debug_assert!(old.is_none());
                arc.start = index + 1;
            }
        }
        self.head = head;
        self.base = key;
    }

    fn clear(&mut self, index: usize) -> Slot {
        self.occupied[index / 64] &= !(1 << (index % 64));
        self.len -= 1;
        std::mem::take(&mut self.slots[index])
    }

    pub fn reduce(&mut self, price: Decimal, volume: u64) -> Result<bool, BookError> {
        let index = self.key(price).and_then(|key| self.index(key));
        let Some(index) = index.filter(|&index| self.slots[index].volume != 0) else {
            return reduce_tree(&mut self.overflow, price, volume);
        };
        let slot = &mut self.slots[index];
        debug_assert_eq!(slot.price, price);
        slot.volume = slot.volume.checked_sub(volume).ok_or(BookError::Overfill)?;
        if slot.volume != 0 {
            return Ok(false);
        }
        self.clear(index);
        if index == self.head && self.len > 0 {
            let size = self.slots.len();
            self.head = arcs(index, size, size)
                .into_iter()
                .find_map(|arc| occupied_in(&self.occupied, arc))
                .expect("nonempty ring has an occupied slot");
            self.base = self
                .key(self.slots[self.head].price)
                .expect("resident tick");
        }
        Ok(true)
    }

    /// The head always identifies an occupied slot for a non-empty ring.
    pub fn best_resident(&self) -> Option<(Decimal, u64)> {
        (self.len != 0).then(|| {
            let slot = self.slots[self.head];
            (slot.price, slot.volume)
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = (Decimal, u64)> + '_ {
        let size = self.slots.len();
        arcs(self.head, size, size)
            .into_iter()
            .flat_map(move |mut arc| {
                std::iter::from_fn(move || {
                    let index = occupied_in(&self.occupied, arc.clone())?;
                    arc.start = index + 1;
                    let slot = self.slots[index];
                    Some((slot.price, slot.volume))
                })
            })
            .take(self.len)
    }
}

/// Split the requested circular interval at the physical end of the array.
fn arcs(start: usize, count: usize, capacity: usize) -> [Range<usize>; 2] {
    let first = count.min(capacity - start);
    [start..start + first, 0..count - first]
}

/// Skip empty words. The upper bound may cut the last word short.
fn occupied_in(words: &[u64], range: Range<usize>) -> Option<usize> {
    let mut at = range.start;
    while at < range.end {
        let word = words[at / 64] & (u64::MAX << (at % 64));
        if word != 0 {
            let slot = (at / 64) * 64 + word.trailing_zeros() as usize;
            return (slot < range.end).then_some(slot);
        }
        at = (at / 64 + 1) * 64;
    }
    None
}
