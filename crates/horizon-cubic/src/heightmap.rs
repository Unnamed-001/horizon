//! Segment-compressed unbounded-Y heightmaps and opacity indices.
//!
//! Ported from OpenCubicChunks `ServerHeightMap.java`, `StagingHeightMap.java`,
//! and `ClientHeightMap.java`.

use crate::coords::{
    COLUMN_AREA, MAX_SUPPORTED_BLOCK_Y, MIN_SUPPORTED_BLOCK_Y, NO_HEIGHT, column_xz_index,
    local_to_block,
};
use std::io;

/// Maximum downward speculative scan depth on the client when breaking the top
/// opaque block before the server sends an authoritative heightmap update.
pub const MAX_CLIENT_LIGHT_SCAN_DEPTH: i32 = 64;

/// Binary opacity index tracking every vertical opacity transition across unbounded
/// 32-bit `Y` for all 256 `(local_x, local_z)` block columns of a `16×∞×16` column.
///
/// Representation per column `i`:
/// - `segments[i] == None`: either empty (`ymin[i] == NO_HEIGHT && ymax[i] == NO_HEIGHT`)
///   or a single contiguous opaque span `[ymin[i], ymax[i]]`. Zero extra heap allocation.
/// - `segments[i] == Some(segs)`: sorted alternating transition Ys of odd length `>= 3`,
///   where even indices start opaque spans (`segs[0] == ymin[i]`), odd indices start
///   transparent gaps, and the final opaque span ends at `ymax[i]` inclusive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerHeightMap {
    ymin: Box<[i32; COLUMN_AREA]>,
    ymax: Box<[i32; COLUMN_AREA]>,
    segments: Box<[Option<Vec<i32>>; COLUMN_AREA]>,
    lowest_top_y: i32,
    lowest_dirty: bool,
}

impl Default for ServerHeightMap {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerHeightMap {
    /// Creates an empty heightmap where all 256 columns have [`NO_HEIGHT`].
    pub fn new() -> Self {
        Self {
            ymin: Box::new([NO_HEIGHT; COLUMN_AREA]),
            ymax: Box::new([NO_HEIGHT; COLUMN_AREA]),
            segments: Box::new(core::array::from_fn(|_| None)),
            lowest_top_y: NO_HEIGHT,
            lowest_dirty: false,
        }
    }

    /// Updates binary opacity (`opacity != 0`) at `(local_x, block_y, local_z)`.
    pub fn on_opacity_change(&mut self, local_x: usize, block_y: i32, local_z: usize, opacity: u8) {
        if !(MIN_SUPPORTED_BLOCK_Y..=MAX_SUPPORTED_BLOCK_Y).contains(&block_y) {
            return;
        }
        let xz = column_xz_index(local_x, local_z);
        let is_opaque = opacity != 0;

        if self.segments[xz].is_none() {
            if is_opaque {
                self.set_no_segments_opaque(xz, block_y);
            } else {
                self.set_no_segments_transparent(xz, block_y);
            }
        } else {
            self.set_opacity_with_segments(xz, block_y, is_opaque);
        }

        self.lowest_dirty = true;
    }

    /// Highest opaque block Y in column `(local_x, local_z)`, or [`NO_HEIGHT`].
    #[inline]
    pub fn top_block_y(&self, local_x: usize, local_z: usize) -> i32 {
        self.ymax[column_xz_index(local_x, local_z)]
    }

    /// Lowest opaque block Y in column `(local_x, local_z)`, or [`NO_HEIGHT`].
    #[inline]
    pub fn bottom_block_y(&self, local_x: usize, local_z: usize) -> i32 {
        self.ymin[column_xz_index(local_x, local_z)]
    }

    /// Returns the highest opaque block Y strictly below `block_y`, or [`NO_HEIGHT`].
    pub fn top_block_y_below(&self, local_x: usize, local_z: usize, block_y: i32) -> i32 {
        let i = column_xz_index(local_x, local_z);
        let ymax = self.ymax[i];
        let ymin = self.ymin[i];

        if ymax == NO_HEIGHT || block_y <= ymin {
            return NO_HEIGHT;
        }
        if block_y > ymax {
            return ymax;
        }

        let Some(segs) = self.segments[i].as_deref() else {
            // Single contiguous opaque span [ymin, ymax], and ymin < block_y <= ymax.
            return block_y - 1;
        };

        let seg_idx = match segs.binary_search(&block_y) {
            Ok(idx) => idx,
            Err(idx) => {
                debug_assert!(idx > 0, "block_y > ymin must land at or after segs[0]");
                idx - 1
            }
        };

        if seg_idx == 0 {
            // Lowest segment is always opaque.
            return block_y - 1;
        }

        if seg_idx % 2 == 1 {
            // Inside a transparent gap: top of the opaque segment immediately underneath.
            return segs[seg_idx] - 1;
        }

        // Inside an opaque segment above at least one transparent gap.
        if block_y != segs[seg_idx] {
            block_y - 1
        } else {
            segs[seg_idx - 1] - 1
        }
    }

    /// Returns the lowest opaque block Y strictly above `block_y`, or [`NO_HEIGHT`]
    /// when no opaque block exists above `block_y` (open sky).
    pub fn lowest_opaque_above(&self, local_x: usize, local_z: usize, block_y: i32) -> i32 {
        let i = column_xz_index(local_x, local_z);
        let ymax = self.ymax[i];
        let ymin = self.ymin[i];

        if ymax == NO_HEIGHT || block_y >= ymax {
            return NO_HEIGHT;
        }
        if block_y < ymin {
            return ymin;
        }

        let query = block_y + 1;
        let Some(segs) = self.segments[i].as_deref() else {
            // Single contiguous opaque span [ymin, ymax], and ymin < query <= ymax.
            return query;
        };

        let seg_idx = match segs.binary_search(&query) {
            Ok(idx) => idx,
            Err(idx) => {
                debug_assert!(idx > 0, "query > ymin must land at or after segs[0]");
                idx - 1
            }
        };

        if seg_idx % 2 == 0 {
            // Inside an opaque segment: `query` itself is opaque.
            query
        } else {
            // Inside a transparent gap: next opaque segment starts at `segs[seg_idx + 1]`.
            segs[seg_idx + 1]
        }
    }

    /// Minimum [`Self::top_block_y`] across all 256 columns (cached).
    pub fn lowest_top_block_y(&mut self) -> i32 {
        if self.lowest_dirty {
            let mut lowest = i32::MAX;
            for &y in self.ymax.iter() {
                if y < lowest {
                    lowest = y;
                }
            }
            self.lowest_top_y = lowest;
            self.lowest_dirty = false;
        }
        self.lowest_top_y
    }

    /// Returns vanilla-style heightmap values (`top_block_y + 1`, or `NO_HEIGHT + 1`
    /// when empty) for `LastHeightMap` snapshots and column packets.
    pub fn vanilla_heightmap(&self) -> [i32; COLUMN_AREA] {
        core::array::from_fn(|i| self.ymax[i].wrapping_add(1))
    }

    /// Raw slice of all 256 top opaque block Ys.
    #[inline]
    pub fn top_block_ys(&self) -> &[i32; COLUMN_AREA] {
        &self.ymax
    }

    /// Serializes the opacity index in OpenCubicChunks big-endian binary format:
    /// per column: `ymin (be i32)`, `ymax (be i32)`, `count (be u16)`, `segments (count × be i32)`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut total = 0usize;
        for segs in self.segments.iter() {
            total += 4 + 4 + 2;
            if let Some(v) = segs {
                total += v.len() * 4;
            }
        }
        let mut out = Vec::with_capacity(total);
        for i in 0..COLUMN_AREA {
            out.extend_from_slice(&self.ymin[i].to_be_bytes());
            out.extend_from_slice(&self.ymax[i].to_be_bytes());
            match &self.segments[i] {
                None => out.extend_from_slice(&0u16.to_be_bytes()),
                Some(v) => {
                    let count = u16::try_from(v.len()).expect("segment count exceeds u16::MAX");
                    out.extend_from_slice(&count.to_be_bytes());
                    for &s in v {
                        out.extend_from_slice(&s.to_be_bytes());
                    }
                }
            }
        }
        out
    }

    /// Deserializes an opacity index previously written by [`Self::to_bytes`].
    pub fn from_bytes(data: &[u8]) -> io::Result<Self> {
        let mut map = Self::new();
        let mut pos = 0usize;
        for i in 0..COLUMN_AREA {
            if pos + 10 > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated ServerHeightMap header",
                ));
            }
            let ymin = i32::from_be_bytes(data[pos..pos + 4].try_into().unwrap());
            let ymax = i32::from_be_bytes(data[pos + 4..pos + 8].try_into().unwrap());
            let count = u16::from_be_bytes(data[pos + 8..pos + 10].try_into().unwrap()) as usize;
            pos += 10;

            let seg_bytes = count * 4;
            if pos + seg_bytes > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated ServerHeightMap segments",
                ));
            }
            map.ymin[i] = ymin;
            map.ymax[i] = ymax;
            if count == 0 {
                map.segments[i] = None;
            } else {
                if count.is_multiple_of(2) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("ServerHeightMap column {i} has even segment count {count}"),
                    ));
                }
                let mut segs = Vec::with_capacity(count);
                for _ in 0..count {
                    segs.push(i32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()));
                    pos += 4;
                }
                map.segments[i] = if count == 1 { None } else { Some(segs) };
            }
        }
        map.lowest_dirty = true;
        Ok(map)
    }

    /// Inspects raw transition segments for a column (primarily for diagnostics/tests).
    pub fn segments(&self, local_x: usize, local_z: usize) -> Option<&[i32]> {
        self.segments[column_xz_index(local_x, local_z)].as_deref()
    }

    fn set_no_segments_opaque(&mut self, xz: usize, block_y: i32) {
        let ymin = self.ymin[xz];
        let ymax = self.ymax[xz];

        if ymin == NO_HEIGHT && ymax == NO_HEIGHT {
            self.ymin[xz] = block_y;
            self.ymax[xz] = block_y;
            return;
        }
        if block_y == ymin - 1 {
            self.ymin[xz] = block_y;
            return;
        }
        if block_y == ymax + 1 {
            self.ymax[xz] = block_y;
            return;
        }
        if block_y > ymax + 1 {
            self.segments[xz] = Some(vec![ymin, ymax + 1, block_y]);
            self.ymax[xz] = block_y;
            return;
        }
        if block_y < ymin - 1 {
            self.segments[xz] = Some(vec![block_y, block_y + 1, ymin]);
            self.ymin[xz] = block_y;
            return;
        }
        debug_assert!(block_y >= ymin && block_y <= ymax);
    }

    fn set_no_segments_transparent(&mut self, xz: usize, block_y: i32) {
        let ymin = self.ymin[xz];
        let ymax = self.ymax[xz];

        if ymin == NO_HEIGHT && ymax == NO_HEIGHT {
            return;
        }
        debug_assert!(ymin != NO_HEIGHT && ymax != NO_HEIGHT);

        if ymax == ymin {
            if block_y == ymin {
                self.ymin[xz] = NO_HEIGHT;
                self.ymax[xz] = NO_HEIGHT;
            }
            return;
        }
        if block_y < ymin || block_y > ymax {
            return;
        }
        if block_y == ymin {
            self.ymin[xz] = ymin + 1;
            return;
        }
        if block_y == ymax {
            self.ymax[xz] = ymax - 1;
            return;
        }

        // Bisect the single opaque range into [ymin, block_y-1], gap [block_y], [block_y+1, ymax].
        self.segments[xz] = Some(vec![ymin, block_y, block_y + 1]);
    }

    fn set_opacity_with_segments(&mut self, xz: usize, block_y: i32, is_opaque: bool) {
        let segs = self.segments[xz].as_mut().unwrap();
        let search = segs.binary_search(&block_y);

        // Below bottom?
        if matches!(search, Err(0)) {
            if !is_opaque {
                return;
            }
            if block_y == self.ymin[xz] - 1 {
                segs[0] = block_y;
                self.ymin[xz] = block_y;
            } else {
                segs.splice(0..0, [block_y, block_y + 1]);
                self.ymin[xz] = block_y;
            }
            return;
        }

        // Above top?
        if block_y > self.ymax[xz] {
            if !is_opaque {
                return;
            }
            if block_y == self.ymax[xz] + 1 {
                self.ymax[xz] = block_y;
            } else {
                segs.push(self.ymax[xz] + 1);
                segs.push(block_y);
                self.ymax[xz] = block_y;
            }
            return;
        }

        let j = match search {
            Ok(idx) => idx,
            Err(idx) => idx - 1,
        };
        let seg_is_opaque = (j % 2) == 0;
        if seg_is_opaque == is_opaque {
            return;
        }

        let last = segs.len() - 1;
        let seg_bottom = segs[j];
        let seg_top = if j == last {
            self.ymax[xz]
        } else {
            segs[j + 1] - 1
        };

        if seg_top == seg_bottom {
            debug_assert_eq!(seg_bottom, block_y);
            debug_assert!(last >= 2);
            if j == last {
                self.ymax[xz] = segs[j - 1] - 1;
                if j == 2 {
                    self.segments[xz] = None;
                } else {
                    segs.truncate(j - 1);
                }
            } else if j == 0 {
                self.ymin[xz] = segs[2];
                if last == 2 {
                    self.segments[xz] = None;
                } else {
                    segs.drain(0..2);
                }
            } else {
                segs.drain(j..j + 2);
                if segs.len() == 1 {
                    self.segments[xz] = None;
                }
            }
            return;
        }

        if block_y == seg_top {
            if j == last {
                self.ymax[xz] -= 1;
            } else {
                segs[j + 1] -= 1;
            }
            return;
        }

        if block_y == seg_bottom {
            segs[j] += 1;
            if j == 0 {
                self.ymin[xz] += 1;
            }
            return;
        }

        // Split segment `j` around `block_y`.
        segs.splice(j + 1..j + 1, [block_y, block_y + 1]);
    }
}

/// Entry stored per loaded-but-not-yet-surface-tracked cube inside [`StagingHeightMap`].
#[derive(Clone, Debug)]
struct StagedCube {
    cube_y: i32,
    /// Highest opaque local Y in `0..16` for each `(lx, lz)`, or `-1` if column is transparent.
    local_top_y: Box<[i8; COLUMN_AREA]>,
}

/// Tracks loaded cubes whose opacities have not yet been committed to [`ServerHeightMap`]
/// (`is_surface_tracked == false`). Effective column sky height is
/// `max(server_heightmap.top_block_y(lx, lz), staging.top_block_y(lx, lz))`.
#[derive(Clone, Debug)]
pub struct StagingHeightMap {
    /// Kept sorted descending by `cube_y` (top-to-bottom).
    staged: Vec<StagedCube>,
    heightmap: Box<[i32; COLUMN_AREA]>,
    /// 256-bit dirty mask (`4 × u64`).
    dirty: [u64; 4],
}

impl Default for StagingHeightMap {
    fn default() -> Self {
        Self::new()
    }
}

impl StagingHeightMap {
    pub fn new() -> Self {
        Self {
            staged: Vec::new(),
            heightmap: Box::new([NO_HEIGHT; COLUMN_AREA]),
            dirty: [0; 4],
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.staged.is_empty()
    }

    /// Registers a staged cube with its per-column highest opaque local Y (`-1` if transparent).
    /// Pass `None` if the cube is completely empty/transparent.
    pub fn add_staged_cube(&mut self, cube_y: i32, local_top_y: Option<[i8; COLUMN_AREA]>) {
        let data = match local_top_y {
            Some(arr) => {
                self.dirty = [u64::MAX; 4];
                Box::new(arr)
            }
            None => Box::new([-1i8; COLUMN_AREA]),
        };
        match self.staged.binary_search_by(|c| cube_y.cmp(&c.cube_y)) {
            Ok(pos) => {
                self.staged[pos].local_top_y = data;
                self.dirty = [u64::MAX; 4];
            }
            Err(pos) => {
                self.staged.insert(
                    pos,
                    StagedCube {
                        cube_y,
                        local_top_y: data,
                    },
                );
            }
        }
    }

    /// Removes a previously staged cube once it is committed to [`ServerHeightMap`] or unloaded.
    pub fn remove_staged_cube(&mut self, cube_y: i32) -> bool {
        let Some(pos) = self.staged.iter().position(|c| c.cube_y == cube_y) else {
            return false;
        };
        let removed = self.staged.remove(pos);
        if removed.local_top_y.iter().any(|&v| v >= 0) {
            self.dirty = [u64::MAX; 4];
        }
        true
    }

    /// Updates a staged cube's column top local Y (`-1` if all transparent) and updates
    /// the cached top block Y incrementally.
    pub fn on_opacity_change(
        &mut self,
        cube_y: i32,
        local_x: usize,
        block_y: i32,
        local_z: usize,
        opacity: u8,
        new_cube_local_top_y: i8,
    ) {
        let idx = column_xz_index(local_x, local_z);
        if let Some(cube) = self.staged.iter_mut().find(|c| c.cube_y == cube_y) {
            cube.local_top_y[idx] = new_cube_local_top_y;
        }
        let current = self.top_block_y(local_x, local_z);
        if opacity > 0 {
            if block_y > current {
                self.heightmap[idx] = block_y;
            }
        } else if block_y == current {
            self.set_dirty(idx);
        }
    }

    /// Returns the highest opaque block Y among staged cubes for `(local_x, local_z)`.
    pub fn top_block_y(&mut self, local_x: usize, local_z: usize) -> i32 {
        let idx = column_xz_index(local_x, local_z);
        if !self.is_dirty(idx) {
            return self.heightmap[idx];
        }
        self.clear_dirty(idx);
        let top = self.compute_column(idx);
        self.heightmap[idx] = top;
        top
    }

    fn compute_column(&self, idx: usize) -> i32 {
        for cube in &self.staged {
            let local_y = cube.local_top_y[idx];
            if local_y >= 0 {
                return local_to_block(cube.cube_y, local_y as i32);
            }
        }
        NO_HEIGHT
    }

    #[inline]
    fn is_dirty(&self, idx: usize) -> bool {
        (self.dirty[idx >> 6] >> (idx & 63)) & 1 != 0
    }

    #[inline]
    fn set_dirty(&mut self, idx: usize) {
        self.dirty[idx >> 6] |= 1u64 << (idx & 63);
    }

    #[inline]
    fn clear_dirty(&mut self, idx: usize) {
        self.dirty[idx >> 6] &= !(1u64 << (idx & 63));
    }
}

/// Client-side heightmap storing only `ymax[256]` with bounded speculative downward
/// scanning when the top block is broken locally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientHeightMap {
    ymax: Box<[i32; COLUMN_AREA]>,
    lowest_top_y: i32,
    lowest_dirty: bool,
}

impl Default for ClientHeightMap {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientHeightMap {
    pub fn new() -> Self {
        Self {
            ymax: Box::new([NO_HEIGHT; COLUMN_AREA]),
            lowest_top_y: NO_HEIGHT,
            lowest_dirty: false,
        }
    }

    pub fn from_heights(heights: [i32; COLUMN_AREA]) -> Self {
        Self {
            ymax: Box::new(heights),
            lowest_top_y: NO_HEIGHT,
            lowest_dirty: true,
        }
    }

    #[inline]
    pub fn top_block_y(&self, local_x: usize, local_z: usize) -> i32 {
        self.ymax[column_xz_index(local_x, local_z)]
    }

    #[inline]
    pub fn set_height(&mut self, local_x: usize, local_z: usize, height: i32) {
        self.ymax[column_xz_index(local_x, local_z)] = height;
        self.lowest_dirty = true;
    }

    pub fn lowest_top_block_y(&mut self) -> i32 {
        if self.lowest_dirty {
            let mut lowest = i32::MAX;
            for &y in self.ymax.iter() {
                if y < lowest {
                    lowest = y;
                }
            }
            self.lowest_top_y = lowest;
            self.lowest_dirty = false;
        }
        self.lowest_top_y
    }

    /// Updates the client heightmap speculatively when a block's opacity changes locally.
    ///
    /// If the top opaque block became transparent, scans downward at most
    /// [`MAX_CLIENT_LIGHT_SCAN_DEPTH`] blocks using `is_opaque_at(y)` until the server
    /// sends an authoritative heightmap update.
    pub fn on_opacity_change(
        &mut self,
        local_x: usize,
        change_y: i32,
        local_z: usize,
        new_opacity: u8,
        mut is_opaque_at: impl FnMut(i32) -> bool,
    ) {
        let old_top_y = self.top_block_y(local_x, local_z);
        if change_y > old_top_y && new_opacity != 0 {
            self.set_height(local_x, local_z, change_y);
            return;
        }
        if !(new_opacity == 0 && change_y == old_top_y) {
            return;
        }
        let mut new_top = old_top_y - 1;
        let stop_y = old_top_y - MAX_CLIENT_LIGHT_SCAN_DEPTH;
        while new_top > stop_y && !is_opaque_at(new_top) {
            new_top -= 1;
        }
        self.set_height(local_x, local_z, new_top);
    }

    /// Encodes all 256 top Ys as big-endian `i32`s (`1024` bytes).
    pub fn to_bytes(&self) -> [u8; COLUMN_AREA * 4] {
        let mut out = [0u8; COLUMN_AREA * 4];
        for (i, &h) in self.ymax.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&h.to_be_bytes());
        }
        out
    }

    /// Decodes 256 big-endian `i32` top Ys.
    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < COLUMN_AREA * 4 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated ClientHeightMap payload",
            ));
        }
        let heights = core::array::from_fn(|i| {
            i32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        });
        Ok(Self::from_heights(heights))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ArrayOracle {
        opaque: [bool; 64],
    }

    impl ArrayOracle {
        fn new() -> Self {
            Self {
                opaque: [false; 64],
            }
        }
        fn set(&mut self, y: usize, opacity: u8) {
            self.opaque[y] = opacity != 0;
        }
        fn max_y(&self) -> i32 {
            for y in (0..self.opaque.len()).rev() {
                if self.opaque[y] {
                    return y as i32;
                }
            }
            NO_HEIGHT
        }
        fn max_y_below(&self, y: i32) -> i32 {
            for i in (0..y).rev() {
                if self.opaque[i as usize] {
                    return i;
                }
            }
            NO_HEIGHT
        }
        fn min_y_above(&self, y: i32) -> i32 {
            let start = (y + 1).max(0) as usize;
            for i in start..self.opaque.len() {
                if self.opaque[i] {
                    return i as i32;
                }
            }
            NO_HEIGHT
        }
    }

    fn assert_invariants(map: &ServerHeightMap) {
        for lx in 0..16 {
            for lz in 0..16 {
                let ymin = map.bottom_block_y(lx, lz);
                let ymax = map.top_block_y(lx, lz);
                if let Some(segs) = map.segments(lx, lz) {
                    assert!(segs.len() >= 3 && segs.len() % 2 == 1);
                    assert_eq!(segs[0], ymin);
                    assert!(*segs.last().unwrap() <= ymax);
                    for w in segs.windows(2) {
                        assert!(w[0] < w[1]);
                    }
                }
            }
        }
    }

    #[test]
    fn opacity_index_basic_transitions_and_floating_island() {
        let mut index = ServerHeightMap::new();
        assert_eq!(index.top_block_y(0, 0), NO_HEIGHT);

        index.on_opacity_change(0, 10, 0, 255);
        assert_eq!(index.top_block_y(0, 0), 10);
        assert!(index.segments(0, 0).is_none());

        index.on_opacity_change(0, 11, 0, 255);
        index.on_opacity_change(0, 9, 0, 255);
        assert_eq!(index.bottom_block_y(0, 0), 9);
        assert_eq!(index.top_block_y(0, 0), 11);
        assert!(index.segments(0, 0).is_none());

        // Bisect
        index.on_opacity_change(0, 10, 0, 0);
        assert_eq!(index.segments(0, 0), Some(&[9, 10, 11][..]));
        assert_eq!(index.top_block_y_below(0, 0, 11), 9);

        // Floating island at extreme Y
        index.on_opacity_change(0, 1_000_000, 0, 255);
        assert_eq!(index.top_block_y(0, 0), 1_000_000);
        assert_eq!(index.top_block_y_below(0, 0, 1_000_000), 11);

        // Remove floating island -> collapses back
        index.on_opacity_change(0, 1_000_000, 0, 0);
        assert_eq!(index.top_block_y(0, 0), 11);
        assert_eq!(index.segments(0, 0), Some(&[9, 10, 11][..]));

        // Fill middle back -> collapses to no-segments
        index.on_opacity_change(0, 10, 0, 255);
        assert!(index.segments(0, 0).is_none());
        assert_invariants(&index);
    }

    #[test]
    fn opacity_index_exhaustive_combinations_and_serialization() {
        // Port of TestOpacityIndex.allCombinationsTest() (10^4 = 10,000 sequences).
        const MAX_HEIGHT: usize = 5;
        const NUM_BLOCKS: usize = 4;
        let mut encoded = [0usize; NUM_BLOCKS];

        loop {
            let mut index = ServerHeightMap::new();
            let mut oracle = ArrayOracle::new();

            for &code in &encoded {
                let y = code / 2;
                let opacity = (code % 2) as u8;
                index.on_opacity_change(0, y as i32, 0, opacity);
                oracle.set(y, opacity);
            }

            assert_invariants(&index);
            assert_eq!(index.top_block_y(0, 0), oracle.max_y());
            for y in 0..MAX_HEIGHT as i32 {
                assert_eq!(index.top_block_y_below(0, 0, y), oracle.max_y_below(y));
                assert_eq!(index.lowest_opaque_above(0, 0, y), oracle.min_y_above(y));
            }
            assert_eq!(index.lowest_opaque_above(0, 0, -1), oracle.min_y_above(-1));

            // Round-trip binary serialization.
            let bytes = index.to_bytes();
            let restored = ServerHeightMap::from_bytes(&bytes).unwrap();
            assert_eq!(restored.to_bytes(), bytes);

            encoded[0] += 1;
            for i in 0..NUM_BLOCKS - 1 {
                if encoded[i] == MAX_HEIGHT * 2 {
                    encoded[i] = 0;
                    encoded[i + 1] += 1;
                }
            }
            if encoded[NUM_BLOCKS - 1] == MAX_HEIGHT * 2 {
                break;
            }
        }
    }

    #[test]
    fn staging_and_client_heightmaps() {
        let mut staging = StagingHeightMap::new();
        assert_eq!(staging.top_block_y(3, 5), NO_HEIGHT);

        let mut low_cube = [-1i8; COLUMN_AREA];
        low_cube[column_xz_index(3, 5)] = 12;
        staging.add_staged_cube(-100, Some(low_cube));
        assert_eq!(staging.top_block_y(3, 5), local_to_block(-100, 12));

        let mut high_cube = [-1i8; COLUMN_AREA];
        high_cube[column_xz_index(3, 5)] = 4;
        staging.add_staged_cube(500, Some(high_cube));
        assert_eq!(staging.top_block_y(3, 5), local_to_block(500, 4));

        assert!(staging.remove_staged_cube(500));
        assert_eq!(staging.top_block_y(3, 5), local_to_block(-100, 12));

        let mut client = ClientHeightMap::new();
        client.set_height(2, 4, 200);
        client.on_opacity_change(2, 200, 4, 0, |y| y == 180);
        assert_eq!(client.top_block_y(2, 4), 180);
        let raw = client.to_bytes();
        assert_eq!(ClientHeightMap::from_bytes(&raw).unwrap(), client);
    }
}
