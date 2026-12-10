//! 3D visibility selection, distance-bucket watcher sorting, and cube ticket tracking.
//!
//! Ported from OpenCubicChunks `CuboidalCubeSelector.java`,
//! `WatchersSortingList3D.java`, and `TicketList.java`.

use crate::coords::CubePos;
use horizon_core::position::ChunkPos;
use std::collections::{HashMap, HashSet};

/// Default maximum horizontal/vertical render distance used to size distance buckets.
pub const DEFAULT_MAX_RENDER_DISTANCE: usize = 64;

/// Exact set of columns and cubes to load/unload when a player moves between cubes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionDelta {
    pub cubes_to_load: HashSet<CubePos>,
    pub cubes_to_remove: HashSet<CubePos>,
    pub columns_to_load: HashSet<ChunkPos>,
    pub columns_to_remove: HashSet<ChunkPos>,
}

/// Axis-aligned 3D cuboid visibility selector (`[x ± h, y ± v, z ± h]`).
#[derive(Clone, Copy, Debug, Default)]
pub struct CuboidalCubeSelector;

impl CuboidalCubeSelector {
    #[inline]
    pub const fn is_within_volume(
        center: CubePos,
        point: CubePos,
        horizontal: i32,
        vertical: i32,
    ) -> bool {
        let dx = center.x - point.x;
        let dy = center.y - point.y;
        let dz = center.z - point.z;
        dx >= -horizontal
            && dx <= horizontal
            && dy >= -vertical
            && dy <= vertical
            && dz >= -horizontal
            && dz <= horizontal
    }

    /// Invokes `consumer` for every cube visible from `center`.
    pub fn for_all_visible_from(
        center: CubePos,
        horizontal_view_distance: i32,
        vertical_view_distance: i32,
        mut consumer: impl FnMut(CubePos),
    ) {
        for x in (center.x - horizontal_view_distance)..=(center.x + horizontal_view_distance) {
            for y in (center.y - vertical_view_distance)..=(center.y + vertical_view_distance) {
                for z in
                    (center.z - horizontal_view_distance)..=(center.z + horizontal_view_distance)
                {
                    consumer(CubePos::new(x, y, z));
                }
            }
        }
    }

    /// Computes exact 2D column and 3D cube load/unload deltas when moving from `old_pos` to `new_pos`.
    pub fn find_changed(
        old_pos: CubePos,
        new_pos: CubePos,
        horizontal_view_distance: i32,
        vertical_view_distance: i32,
    ) -> SelectionDelta {
        let mut delta = SelectionDelta::default();
        let dx = new_pos.x - old_pos.x;
        let dy = new_pos.y - old_pos.y;
        let dz = new_pos.z - old_pos.z;

        let old_col = CubePos::new(old_pos.x, 0, old_pos.z);
        let new_col = CubePos::new(new_pos.x, 0, new_pos.z);

        for cx in (new_pos.x - horizontal_view_distance)..=(new_pos.x + horizontal_view_distance) {
            for cz in
                (new_pos.z - horizontal_view_distance)..=(new_pos.z + horizontal_view_distance)
            {
                if !Self::is_within_volume(
                    old_col,
                    CubePos::new(cx, 0, cz),
                    horizontal_view_distance,
                    vertical_view_distance,
                ) {
                    delta.columns_to_load.insert(ChunkPos::new(cx, cz));
                }
                if !Self::is_within_volume(
                    new_col,
                    CubePos::new(cx - dx, 0, cz - dz),
                    horizontal_view_distance,
                    vertical_view_distance,
                ) {
                    delta
                        .columns_to_remove
                        .insert(ChunkPos::new(cx - dx, cz - dz));
                }

                for cy in
                    (new_pos.y - vertical_view_distance)..=(new_pos.y + vertical_view_distance)
                {
                    let cur = CubePos::new(cx, cy, cz);
                    if !Self::is_within_volume(
                        old_pos,
                        cur,
                        horizontal_view_distance,
                        vertical_view_distance,
                    ) {
                        delta.cubes_to_load.insert(cur);
                    }
                    let prev = CubePos::new(cx - dx, cy - dy, cz - dz);
                    if !Self::is_within_volume(
                        new_pos,
                        prev,
                        horizontal_view_distance,
                        vertical_view_distance,
                    ) {
                        delta.cubes_to_remove.insert(prev);
                    }
                }
            }
        }

        debug_assert!(delta.cubes_to_load.is_disjoint(&delta.cubes_to_remove));
        debug_assert!(delta.columns_to_load.is_disjoint(&delta.columns_to_remove));
        delta
    }

    /// Computes columns and cubes that fall out of range when view distances decrease.
    pub fn find_unloaded_on_view_distance_decrease(
        player_pos: CubePos,
        old_horizontal: i32,
        new_horizontal: i32,
        old_vertical: i32,
        new_vertical: i32,
    ) -> (HashSet<CubePos>, HashSet<ChunkPos>) {
        let mut cubes = HashSet::new();
        let mut columns = HashSet::new();
        let player_col = CubePos::new(player_pos.x, 0, player_pos.z);

        for cx in (player_pos.x - old_horizontal)..=(player_pos.x + old_horizontal) {
            for cz in (player_pos.z - old_horizontal)..=(player_pos.z + old_horizontal) {
                if !Self::is_within_volume(
                    player_col,
                    CubePos::new(cx, 0, cz),
                    new_horizontal,
                    new_vertical,
                ) {
                    columns.insert(ChunkPos::new(cx, cz));
                }
                for cy in (player_pos.y - old_vertical)..=(player_pos.y + old_vertical) {
                    let cube = CubePos::new(cx, cy, cz);
                    if !Self::is_within_volume(player_pos, cube, new_horizontal, new_vertical) {
                        cubes.insert(cube);
                    }
                }
            }
        }
        (cubes, columns)
    }
}

/// Amortized 3D distance-bucket priority queue for cube generation, sending, and ticking.
///
/// Groups [`CubePos`] entries into approximate Euclidean-distance buckets relative to
/// the nearest player, supporting O(1) insert/remove and redistributing up to 10
/// non-empty buckets per tick.
#[derive(Clone, Debug)]
pub struct WatchersSortingList3D {
    buckets: Vec<Vec<CubePos>>,
    /// Maps each member `CubePos` to `(bucket_idx, index_in_bucket)` for O(1) swap-remove.
    locations: HashMap<CubePos, (usize, usize)>,
    player_positions: Vec<CubePos>,
    distributing_bucket: usize,
}

impl Default for WatchersSortingList3D {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_RENDER_DISTANCE)
    }
}

impl WatchersSortingList3D {
    /// Creates a new sorting list sized for `max_render_distance`.
    pub fn new(max_render_distance: usize) -> Self {
        let bucket_count = ((max_render_distance as f64) * 3.0_f64.sqrt()) as usize + 1;
        let bucket_count = bucket_count.max(2);
        Self {
            buckets: (0..bucket_count).map(|_| Vec::new()).collect(),
            locations: HashMap::new(),
            player_positions: Vec::new(),
            distributing_bucket: 0,
        }
    }

    #[inline]
    pub fn bucket_count(&self) -> usize {
        self.buckets.len()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.locations.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.locations.is_empty()
    }

    #[inline]
    pub fn contains(&self, pos: CubePos) -> bool {
        self.locations.contains_key(&pos)
    }

    /// Updates player cube positions and amortizes redistribution across up to 10 non-empty buckets.
    pub fn tick(&mut self, players: &[CubePos]) {
        self.player_positions.clear();
        self.player_positions.extend_from_slice(players);

        let bucket_count = self.buckets.len();
        let mut redistributed = 0usize;
        for _ in 0..bucket_count {
            if redistributed >= 10 {
                break;
            }
            let b = self.distributing_bucket;
            self.distributing_bucket = (b + 1) % bucket_count;
            if self.buckets[b].is_empty() {
                continue;
            }
            self.redistribute_bucket(b);
            redistributed += 1;
        }
    }

    /// Redistributes all entries in `bucket` according to current `player_positions`.
    pub fn redistribute_bucket(&mut self, bucket: usize) {
        let mut i = 0;
        while i < self.buckets[bucket].len() {
            let pos = self.buckets[bucket][i];
            let new_bucket = self.compute_bucket_idx(pos);
            if new_bucket == bucket {
                i += 1;
                continue;
            }
            self.buckets[bucket].swap_remove(i);
            if i < self.buckets[bucket].len() {
                let moved = self.buckets[bucket][i];
                self.locations.insert(moved, (bucket, i));
            }
            let dst_idx = self.buckets[new_bucket].len();
            self.buckets[new_bucket].push(pos);
            self.locations.insert(pos, (new_bucket, dst_idx));
        }
    }

    /// Adds `pos` if not already present. Returns `true` if newly inserted.
    pub fn add(&mut self, pos: CubePos) -> bool {
        if self.locations.contains_key(&pos) {
            return false;
        }
        let bucket = self.compute_bucket_idx(pos);
        let idx = self.buckets[bucket].len();
        self.buckets[bucket].push(pos);
        self.locations.insert(pos, (bucket, idx));
        true
    }

    /// Removes `pos` in O(1) time. Returns `true` if it was present.
    pub fn remove(&mut self, pos: CubePos) -> bool {
        let Some((bucket, idx)) = self.locations.remove(&pos) else {
            return false;
        };
        let list = &mut self.buckets[bucket];
        list.swap_remove(idx);
        if idx < list.len() {
            let moved = list[idx];
            self.locations.insert(moved, (bucket, idx));
        }
        true
    }

    /// Removes all entries for which `pred(pos)` returns `false`.
    pub fn retain(&mut self, mut pred: impl FnMut(CubePos) -> bool) {
        for bucket in 0..self.buckets.len() {
            let mut i = 0;
            while i < self.buckets[bucket].len() {
                let pos = self.buckets[bucket][i];
                if pred(pos) {
                    i += 1;
                } else {
                    self.locations.remove(&pos);
                    self.buckets[bucket].swap_remove(i);
                    if i < self.buckets[bucket].len() {
                        let moved = self.buckets[bucket][i];
                        self.locations.insert(moved, (bucket, i));
                    }
                }
            }
        }
    }

    /// Iterates entries ordered from nearest bucket (`0`) up through `max_bucket` inclusive.
    pub fn iter_up_to_distance(&self, max_bucket: usize) -> impl Iterator<Item = CubePos> + '_ {
        let end = (max_bucket + 1).min(self.buckets.len());
        self.buckets[..end].iter().flat_map(|b| b.iter().copied())
    }

    /// Iterates all entries ordered from nearest bucket to farthest.
    pub fn iter(&self) -> impl Iterator<Item = CubePos> + '_ {
        self.iter_up_to_distance(self.buckets.len().saturating_sub(1))
    }

    fn compute_bucket_idx(&self, pos: CubePos) -> usize {
        let max_bucket = self.buckets.len() - 1;
        if self.player_positions.is_empty() {
            return max_bucket;
        }

        let mut dist_sq_min: u64 = u64::MAX;
        for &p in &self.player_positions {
            let dx = (pos.x as i64 - p.x as i64).unsigned_abs();
            let dy = (pos.y as i64 - p.y as i64).unsigned_abs();
            let dz = (pos.z as i64 - p.z as i64).unsigned_abs();
            let dist_sq = dx
                .saturating_mul(dx)
                .saturating_add(dy.saturating_mul(dy))
                .saturating_add(dz.saturating_mul(dz));
            if dist_sq < dist_sq_min {
                dist_sq_min = dist_sq;
            }
        }

        // Fast approximate integer sqrt from WatchersSortingList3D.computeBucketIdx.
        let approx_dist = if dist_sq_min == 0 {
            0usize
        } else {
            let log2 = 64 - dist_sq_min.leading_zeros();
            let shift = log2 >> 1;
            (dist_sq_min >> shift).min(max_bucket as u64) as usize
        };
        approx_dist.min(max_bucket)
    }
}

/// Opaque ticket identifier keeping a cube loaded (and optionally ticking).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TicketId {
    pub id: u64,
    pub should_tick: bool,
}

impl TicketId {
    #[inline]
    pub const fn new(id: u64, should_tick: bool) -> Self {
        Self { id, should_tick }
    }
}

/// Edge transition reported by [`TicketList::add`] and [`TicketList::remove`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickTransition {
    Unchanged,
    /// Cube transitioned from `tick_refs == 0` to `tick_refs == 1` (add to forced-tick set).
    BecameForced,
    /// Cube transitioned from `tick_refs == 1` to `tick_refs == 0` (remove from forced-tick set).
    StoppedForced,
}

/// Per-cube loading and forced-tick ticket list (ported from `TicketList.java`).
#[derive(Clone, Debug, Default)]
pub struct TicketList {
    tickets: Vec<TicketId>,
    tick_refs: usize,
}

impl TicketList {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `ticket` if not already present.
    pub fn add(&mut self, ticket: TicketId) -> TickTransition {
        if self.tickets.iter().any(|t| t.id == ticket.id) {
            return TickTransition::Unchanged;
        }
        self.tickets.push(ticket);
        if ticket.should_tick {
            self.tick_refs += 1;
            if self.tick_refs == 1 {
                return TickTransition::BecameForced;
            }
        }
        TickTransition::Unchanged
    }

    /// Removes the ticket with `id` if present.
    pub fn remove(&mut self, id: u64) -> TickTransition {
        let Some(pos) = self.tickets.iter().position(|t| t.id == id) else {
            return TickTransition::Unchanged;
        };
        let removed = self.tickets.swap_remove(pos);
        if removed.should_tick {
            debug_assert!(self.tick_refs > 0);
            self.tick_refs -= 1;
            if self.tick_refs == 0 {
                return TickTransition::StoppedForced;
            }
        }
        TickTransition::Unchanged
    }

    #[inline]
    pub fn contains(&self, id: u64) -> bool {
        self.tickets.iter().any(|t| t.id == id)
    }

    #[inline]
    pub fn should_tick(&self) -> bool {
        self.tick_refs > 0
    }

    #[inline]
    pub fn can_unload(&self) -> bool {
        self.tickets.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.tickets.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.tickets.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuboidal_selector_deltas_match_exact_set_difference() {
        let old = CubePos::new(10, -500, -3);
        let new = CubePos::new(12, -499, -2);
        let h = 3;
        let v = 2;

        let mut old_cubes = HashSet::new();
        CuboidalCubeSelector::for_all_visible_from(old, h, v, |c| {
            old_cubes.insert(c);
        });
        let mut new_cubes = HashSet::new();
        CuboidalCubeSelector::for_all_visible_from(new, h, v, |c| {
            new_cubes.insert(c);
        });

        let delta = CuboidalCubeSelector::find_changed(old, new, h, v);
        let expected_load: HashSet<_> = new_cubes.difference(&old_cubes).copied().collect();
        let expected_remove: HashSet<_> = old_cubes.difference(&new_cubes).copied().collect();
        assert_eq!(delta.cubes_to_load, expected_load);
        assert_eq!(delta.cubes_to_remove, expected_remove);
    }

    #[test]
    fn watchers_sorting_list_orders_near_before_far_and_redistributes() {
        let mut list = WatchersSortingList3D::new(32);
        list.tick(&[CubePos::new(0, 0, 0)]);

        let near = CubePos::new(1, 0, 0);
        let mid = CubePos::new(0, 8, 0);
        let far = CubePos::new(20, -20, 20);

        assert!(list.add(far));
        assert!(list.add(mid));
        assert!(list.add(near));
        assert!(!list.add(near)); // duplicate ignored
        assert_eq!(list.len(), 3);

        let ordered: Vec<_> = list.iter().collect();
        assert_eq!(ordered, vec![near, mid, far]);

        // Player teleports to `far`; redistribute all buckets.
        for _ in 0..(list.bucket_count() / 10 + 2) {
            list.tick(&[far]);
        }
        let reordered: Vec<_> = list.iter().collect();
        assert_eq!(reordered[0], far);

        assert!(list.remove(mid));
        assert!(!list.contains(mid));
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn ticket_list_tracks_forced_transitions_and_unload_eligibility() {
        let mut tickets = TicketList::new();
        assert!(tickets.can_unload());
        assert!(!tickets.should_tick());

        assert_eq!(tickets.add(TicketId::new(1, false)), TickTransition::Unchanged);
        assert!(!tickets.can_unload());
        assert!(!tickets.should_tick());

        assert_eq!(tickets.add(TicketId::new(2, true)), TickTransition::BecameForced);
        assert!(tickets.should_tick());
        assert_eq!(tickets.add(TicketId::new(3, true)), TickTransition::Unchanged);
        assert_eq!(tickets.remove(2), TickTransition::Unchanged);
        assert!(tickets.should_tick());
        assert_eq!(tickets.remove(3), TickTransition::StoppedForced);
        assert!(!tickets.should_tick());
        assert!(!tickets.can_unload());
        assert_eq!(tickets.remove(1), TickTransition::Unchanged);
        assert!(tickets.can_unload());
    }
}
