//! Open-addressed 3D spatial hash map backed by a gapless dense array.
//!
//! Ported from OpenCubicChunks `XYZMap.java`:
//! - Fast O(1) expected lookups using multiplicative prime hashing (`1183822147`)
//!   and linear probing.
//! - Gapless dense backing storage (`Vec<(CubePos, V)>`) for cache-friendly O(N)
//!   iteration, randomized wrapped iteration, and O(1) swap-remove.

use crate::coords::CubePos;

/// Multiplicative prime hash seed from OpenCubicChunks `XYZMap`.
const HASH_SEED: u32 = 1_183_822_147;

/// Default maximum load factor (`0.75`).
const DEFAULT_LOAD_FACTOR: f32 = 0.75;

/// Minimum hash table slot array capacity (power of two, >= 4 so `load_threshold >= 1`).
const MIN_TABLE_CAPACITY: usize = 8;

/// Computes the 32-bit spatial hash used by OpenCubicChunks `XYZMap`.
#[inline]
pub const fn xyz_hash(x: i32, y: i32, z: i32) -> u32 {
    let mut hash = HASH_SEED;
    hash = hash.wrapping_add(x as u32);
    hash = hash.wrapping_mul(HASH_SEED);
    hash = hash.wrapping_add(y as u32);
    hash = hash.wrapping_mul(HASH_SEED);
    hash = hash.wrapping_add(z as u32);
    hash.wrapping_mul(HASH_SEED)
}

/// 3D spatial hash map keyed by [`CubePos`] with dense, gapless iteration.
#[derive(Clone, Debug)]
pub struct XyzMap<V> {
    /// Gapless dense storage of `(key, value)` pairs.
    entries: Vec<(CubePos, V)>,
    /// Open-addressed hash table storing 1-based indices into `entries` (`0` = empty).
    slots: Vec<u32>,
    mask: usize,
    load_factor: f32,
    load_threshold: usize,
}

impl<V> Default for XyzMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> XyzMap<V> {
    /// Creates an empty map with default load factor (`0.75`) and small initial capacity.
    pub fn new() -> Self {
        Self::with_capacity_and_load_factor(MIN_TABLE_CAPACITY, DEFAULT_LOAD_FACTOR)
    }

    /// Creates an empty map able to hold at least `capacity` entries without resizing.
    pub fn with_capacity(capacity: usize) -> Self {
        let slots_needed = ((capacity as f64) / (DEFAULT_LOAD_FACTOR as f64)).ceil() as usize + 2;
        Self::with_capacity_and_load_factor(slots_needed, DEFAULT_LOAD_FACTOR)
    }

    /// Creates an empty map with explicit table capacity and load factor (`0.0 < load_factor <= 0.95`).
    pub fn with_capacity_and_load_factor(capacity: usize, load_factor: f32) -> Self {
        assert!(
            load_factor > 0.0 && load_factor <= 0.95,
            "load_factor must be in (0.0, 0.95], got {load_factor}"
        );
        let table_len = capacity.max(MIN_TABLE_CAPACITY).next_power_of_two();
        let load_threshold = compute_load_threshold(table_len, load_factor);
        Self {
            entries: Vec::with_capacity(load_threshold),
            slots: vec![0; table_len],
            mask: table_len - 1,
            load_factor,
            load_threshold,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes all entries without releasing allocated capacity.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.slots.fill(0);
    }

    #[inline]
    fn slot_index(&self, pos: CubePos) -> usize {
        (xyz_hash(pos.x, pos.y, pos.z) as usize) & self.mask
    }

    #[inline]
    fn next_slot(&self, slot: usize) -> usize {
        (slot + 1) & self.mask
    }

    /// Looks up the dense entry index for `pos`, if present.
    #[inline]
    fn find_slot(&self, pos: CubePos) -> Option<(usize, usize)> {
        let mut slot = self.slot_index(pos);
        loop {
            let ptr = self.slots[slot];
            if ptr == 0 {
                return None;
            }
            let entry_idx = (ptr - 1) as usize;
            if self.entries[entry_idx].0 == pos {
                return Some((slot, entry_idx));
            }
            slot = self.next_slot(slot);
        }
    }

    #[inline]
    pub fn contains(&self, pos: CubePos) -> bool {
        self.find_slot(pos).is_some()
    }

    #[inline]
    pub fn contains_xyz(&self, x: i32, y: i32, z: i32) -> bool {
        self.contains(CubePos::new(x, y, z))
    }

    #[inline]
    pub fn get(&self, pos: CubePos) -> Option<&V> {
        let (_, idx) = self.find_slot(pos)?;
        Some(&self.entries[idx].1)
    }

    #[inline]
    pub fn get_xyz(&self, x: i32, y: i32, z: i32) -> Option<&V> {
        self.get(CubePos::new(x, y, z))
    }

    #[inline]
    pub fn get_mut(&mut self, pos: CubePos) -> Option<&mut V> {
        let (_, idx) = self.find_slot(pos)?;
        Some(&mut self.entries[idx].1)
    }

    #[inline]
    pub fn get_mut_xyz(&mut self, x: i32, y: i32, z: i32) -> Option<&mut V> {
        self.get_mut(CubePos::new(x, y, z))
    }

    /// Inserts `(pos, value)`, returning the previous value if `pos` was already present.
    pub fn insert(&mut self, pos: CubePos, value: V) -> Option<V> {
        let mut slot = self.slot_index(pos);
        loop {
            let ptr = self.slots[slot];
            if ptr == 0 {
                break;
            }
            let entry_idx = (ptr - 1) as usize;
            if self.entries[entry_idx].0 == pos {
                return Some(core::mem::replace(&mut self.entries[entry_idx].1, value));
            }
            slot = self.next_slot(slot);
        }

        let new_idx = self.entries.len();
        self.entries.push((pos, value));
        self.slots[slot] = (new_idx + 1) as u32;

        if self.entries.len() > self.load_threshold {
            self.grow();
        }
        None
    }

    /// Removes and returns the value at `pos`, if present.
    pub fn remove(&mut self, pos: CubePos) -> Option<V> {
        let (hole_slot, hole_idx) = self.find_slot(pos)?;
        Some(self.collapse_at(hole_slot, hole_idx))
    }

    #[inline]
    pub fn remove_xyz(&mut self, x: i32, y: i32, z: i32) -> Option<V> {
        self.remove(CubePos::new(x, y, z))
    }

    /// Retains only entries for which `pred(pos, &mut value)` returns `true`.
    pub fn retain(&mut self, mut pred: impl FnMut(CubePos, &mut V) -> bool) {
        let mut i = 0;
        while i < self.entries.len() {
            let pos = self.entries[i].0;
            if pred(pos, &mut self.entries[i].1) {
                i += 1;
            } else {
                let (slot, _) = self
                    .find_slot(pos)
                    .expect("dense entry missing from hash slots");
                self.collapse_at(slot, i);
                // Do not increment `i`: swap_remove moved the last entry into `i`.
            }
        }
    }

    /// Dense slice of all `(CubePos, V)` entries.
    #[inline]
    pub fn as_slice(&self) -> &[(CubePos, V)] {
        &self.entries
    }

    /// Iterates over all `(CubePos, &V)` pairs in dense storage order.
    #[inline]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (CubePos, &V)> {
        self.entries.iter().map(|(pos, v)| (*pos, v))
    }

    /// Iterates over all `(CubePos, &mut V)` pairs in dense storage order.
    #[inline]
    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = (CubePos, &mut V)> {
        self.entries.iter_mut().map(|(pos, v)| (*pos, v))
    }

    /// Iterates over all values starting from a deterministic seed-selected offset
    /// and wrapping around once (ported from `XYZMap.randomWrappedIterator`).
    pub fn random_wrapped_iter(&self, seed: u32) -> impl Iterator<Item = (CubePos, &V)> {
        let len = self.entries.len();
        let start = if len == 0 {
            0
        } else {
            ((seed.wrapping_add(1) as usize) & self.mask) % len
        };
        self.entries[start..]
            .iter()
            .chain(self.entries[..start].iter())
            .map(|(pos, v)| (*pos, v))
    }

    fn grow(&mut self) {
        let new_len = self.slots.len() * 2;
        let new_mask = new_len - 1;
        let mut new_slots = vec![0u32; new_len];

        for (idx, (pos, _)) in self.entries.iter().enumerate() {
            let mut slot = (xyz_hash(pos.x, pos.y, pos.z) as usize) & new_mask;
            while new_slots[slot] != 0 {
                slot = (slot + 1) & new_mask;
            }
            new_slots[slot] = (idx + 1) as u32;
        }

        self.slots = new_slots;
        self.mask = new_mask;
        self.load_threshold = compute_load_threshold(new_len, self.load_factor);
    }

    fn collapse_at(&mut self, hole_slot: usize, hole_idx: usize) -> V {
        let last_idx = self.entries.len() - 1;
        if hole_idx != last_idx {
            // Find the slot of the last element BEFORE clearing `hole_slot` so its
            // probe chain is still intact even if it probed past `hole_slot`.
            let last_pos = self.entries[last_idx].0;
            let mut last_slot = self.slot_index(last_pos);
            let last_ptr = (last_idx + 1) as u32;
            while self.slots[last_slot] != last_ptr {
                last_slot = self.next_slot(last_slot);
            }
            self.slots[last_slot] = (hole_idx + 1) as u32;
        }

        self.slots[hole_slot] = 0;
        let (_, removed) = self.entries.swap_remove(hole_idx);

        // Re-insert the contiguous probe cluster following `hole_slot`.
        let mut scan = self.next_slot(hole_slot);
        while self.slots[scan] != 0 {
            let ptr = self.slots[scan];
            self.slots[scan] = 0;
            let pos = self.entries[(ptr - 1) as usize].0;
            let mut dst = self.slot_index(pos);
            while self.slots[dst] != 0 {
                dst = self.next_slot(dst);
            }
            self.slots[dst] = ptr;
            scan = self.next_slot(scan);
        }

        removed
    }
}

#[inline]
fn compute_load_threshold(table_len: usize, load_factor: f32) -> usize {
    let raw = (table_len as f32 * load_factor) as usize;
    raw.saturating_sub(2).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn insert_lookup_overwrite_remove_matches_hashmap() {
        let mut map = XyzMap::new();
        let mut oracle = HashMap::new();

        let mut state: u64 = 0x1234_5678_9abc_def0;
        let mut next_u32 = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) as u32
        };

        for step in 0..5_000 {
            let x = (next_u32() % 24) as i32 - 12;
            let y = ((next_u32() % 48) as i32 - 24) * 100_000;
            let z = (next_u32() % 24) as i32 - 12;
            let pos = CubePos::new(x, y, z);

            match next_u32() % 3 {
                0 | 1 => {
                    let prev_m = map.insert(pos, step);
                    let prev_o = oracle.insert(pos, step);
                    assert_eq!(prev_m, prev_o);
                }
                _ => {
                    let rem_m = map.remove(pos);
                    let rem_o = oracle.remove(&pos);
                    assert_eq!(rem_m, rem_o);
                }
            }

            assert_eq!(map.len(), oracle.len());
            assert_eq!(map.get(pos), oracle.get(&pos));
        }

        for (&pos, &val) in &oracle {
            assert_eq!(map.get(pos), Some(&val));
        }

        // Verify wrapped iterator visits every entry exactly once.
        let mut seen = HashMap::new();
        for (pos, &val) in map.random_wrapped_iter(42) {
            assert!(seen.insert(pos, val).is_none());
        }
        assert_eq!(seen, oracle);

        // Verify retain.
        map.retain(|pos, _| pos.y >= 0);
        oracle.retain(|pos, _| pos.y >= 0);
        assert_eq!(map.len(), oracle.len());
        for (&pos, &val) in &oracle {
            assert_eq!(map.get(pos), Some(&val));
        }
    }
}
