//! 3D cube lighting deferral metadata and heightmap-drift tracking.
//!
//! Ported from OpenCubicChunks `LightingHooks.java` and `LightingManager.CubeLightData`:
//! - `neighbor_light_checks_sky` / `neighbor_light_checks_block`: 48-bit bitmasks
//!   (6 faces × 4 `8×8` quadrants × 2 directions `IN`/`OUT`) recording cross-cube light
//!   propagation that hit an unloaded neighbor and must be replayed on load.
//! - `last_height_map` + `last_save_height_map_info`: detects skylight occlusion changes
//!   that happened above a cube while it was unloaded, scheduling targeted column relights
//!   when the cube reloads.

use crate::coords::{COLUMN_AREA, CubePos, block_to_cube, block_to_local, local_to_block};
use horizon_core::position::BlockPos;

/// Light channel for 3D cubic propagation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LightKind {
    Sky,
    Block,
}

/// Six cardinal directions matching Minecraft's `EnumFacing`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl Face {
    pub const ALL: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];

    #[inline]
    pub const fn offset(self) -> (i32, i32, i32) {
        match self {
            Self::Down => (0, -1, 0),
            Self::Up => (0, 1, 0),
            Self::North => (0, 0, -1),
            Self::South => (0, 0, 1),
            Self::West => (-1, 0, 0),
            Self::East => (1, 0, 0),
        }
    }

    #[inline]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Down => Self::Up,
            Self::Up => Self::Down,
            Self::North => Self::South,
            Self::South => Self::North,
            Self::West => Self::East,
            Self::East => Self::West,
        }
    }

    /// Computes the `8×8` quadrant id (`0..4`) on this face for a world or local block position.
    #[inline]
    pub const fn quadrant_id(self, x: i32, y: i32, z: i32) -> u8 {
        let (x1, x2) = match self {
            Self::West | Self::East => (y, z),
            Self::Down | Self::Up => (x, z),
            Self::North | Self::South => (x, y),
        };
        let q1 = (block_to_local(x1) >> 3) as u8;
        let q2 = (block_to_local(x2) >> 3) as u8;
        q1 | (q2 << 1)
    }

    /// Encodes the 3-bit face identifier (`0..6`) used by `LightingHooks.getFlagIndex`.
    #[inline]
    pub const fn flag_face_id(self) -> u32 {
        let (dx, dy, dz) = self.offset();
        let axis_id = ((dx & 1) | ((dy & 1) << 1)) as u32;
        let axis_dir = ((dx as u32) >> 31) | ((dy as u32) >> 31) | ((dz as u32) >> 31);
        (axis_id << 1) | axis_dir
    }
}

/// Whether a deferred boundary light update enters (`In`) or leaves (`Out`) this cube.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum BoundaryFacing {
    In = 0,
    Out = 1,
}

/// Bit index (`0..48`) inside [`CubeLightData::neighbor_light_checks_sky`] / `block`.
#[inline]
pub const fn boundary_flag_index(face: Face, quadrant: u8, facing: BoundaryFacing) -> u32 {
    debug_assert!(quadrant < 4);
    (face.flag_face_id() << 3) | ((quadrant as u32) << 1) | (facing as u32)
}

/// Returns the inclusive `(min, max)` world [`BlockPos`] of the `8×8` boundary slice on
/// `face` and `quadrant` inside `cube`.
pub const fn quadrant_boundary_slice(cube: CubePos, face: Face, quadrant: u8) -> (BlockPos, BlockPos) {
    let q1_min = ((quadrant & 1) as i32) * 8;
    let q1_max = q1_min + 7;
    let q2_min = (((quadrant >> 1) & 1) as i32) * 8;
    let q2_max = q2_min + 7;

    let (min_lx, max_lx, min_ly, max_ly, min_lz, max_lz) = match face {
        Face::West => (0, 0, q1_min, q1_max, q2_min, q2_max),
        Face::East => (15, 15, q1_min, q1_max, q2_min, q2_max),
        Face::Down => (q1_min, q1_max, 0, 0, q2_min, q2_max),
        Face::Up => (q1_min, q1_max, 15, 15, q2_min, q2_max),
        Face::North => (q1_min, q1_max, q2_min, q2_max, 0, 0),
        Face::South => (q1_min, q1_max, q2_min, q2_max, 15, 15),
    };

    (
        cube.local_to_block(min_lx, min_ly, min_lz),
        cube.local_to_block(max_lx, max_ly, max_lz),
    )
}

/// Vertical block range inside a cube that requires skylight relighting after a heightmap change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeightChangeRange {
    pub local_x: usize,
    pub local_z: usize,
    pub min_block_y: i32,
    pub max_block_y: i32,
}

/// Per-cube lighting tracking metadata persisted alongside each `16×16×16` cube.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CubeLightData {
    /// 48-bit deferred boundary check flags for block light.
    pub neighbor_light_checks_block: u64,
    /// 48-bit deferred boundary check flags for sky light.
    pub neighbor_light_checks_sky: u64,
    /// Snapshot of the column's vanilla-style heightmap (`top_block_y + 1`) read from disk.
    /// Cleared to `None` once on-load height-change relighting has been scheduled.
    pub last_height_map: Option<Box<[i32; COLUMN_AREA]>>,
    /// 2 bits per XZ column (`256 × 2 = 512` bits = `8 × u64`):
    /// - `00`: unknown (must save)
    /// - `01`: height was above this cube
    /// - `10`: height was below this cube
    /// - `11`: height was inside this cube
    pub last_save_height_map_info: [u64; 8],
}

impl Default for CubeLightData {
    fn default() -> Self {
        Self::new()
    }
}

impl CubeLightData {
    pub const fn new() -> Self {
        Self {
            neighbor_light_checks_block: 0,
            neighbor_light_checks_sky: 0,
            last_height_map: None,
            last_save_height_map_info: [0; 8],
        }
    }

    #[inline]
    fn flags(&self, light: LightKind) -> u64 {
        match light {
            LightKind::Sky => self.neighbor_light_checks_sky,
            LightKind::Block => self.neighbor_light_checks_block,
        }
    }

    #[inline]
    fn flags_mut(&mut self, light: LightKind) -> &mut u64 {
        match light {
            LightKind::Sky => &mut self.neighbor_light_checks_sky,
            LightKind::Block => &mut self.neighbor_light_checks_block,
        }
    }

    /// Marks the boundary quadrant corresponding to `pos` for deferred relighting.
    #[inline]
    pub fn flag_boundary_for_pos(
        &mut self,
        light: LightKind,
        face: Face,
        pos: BlockPos,
        facing: BoundaryFacing,
    ) {
        let quadrant = face.quadrant_id(pos.x, pos.y, pos.z);
        self.flag_quadrant(light, face, quadrant, facing);
    }

    /// Marks `(face, quadrant, facing)` for deferred relighting.
    #[inline]
    pub fn flag_quadrant(
        &mut self,
        light: LightKind,
        face: Face,
        quadrant: u8,
        facing: BoundaryFacing,
    ) {
        *self.flags_mut(light) |= 1u64 << boundary_flag_index(face, quadrant, facing);
    }

    /// Merges `OUT` boundary flags from neighbor `out_cube` into `IN` flags on `in_cube`.
    #[inline]
    pub fn merge_boundary_flags(
        in_cube: &mut Self,
        out_cube: &Self,
        dir: Face,
        light: LightKind,
        quadrant: u8,
    ) {
        let in_idx = boundary_flag_index(dir, quadrant, BoundaryFacing::In);
        let out_idx = boundary_flag_index(dir.opposite(), quadrant, BoundaryFacing::Out);
        let bit = (out_cube.flags(light) >> out_idx) & 1;
        *in_cube.flags_mut(light) |= bit << in_idx;
    }

    /// Merges and consumes deferred boundary flags between `in_cube` and `out_cube` along `dir`.
    /// Returns `true` if `in_cube`'s `(dir, quadrant)` `8×8` face slice must be relit.
    pub fn consume_boundary_check(
        in_cube: &mut Self,
        out_cube: &mut Self,
        dir: Face,
        light: LightKind,
        quadrant: u8,
    ) -> bool {
        Self::merge_boundary_flags(in_cube, out_cube, dir, light, quadrant);
        let in_mask = 1u64 << boundary_flag_index(dir, quadrant, BoundaryFacing::In);
        let out_mask = 1u64 << boundary_flag_index(dir.opposite(), quadrant, BoundaryFacing::Out);

        let needed = (in_cube.flags(light) & in_mask) != 0;
        if needed {
            *in_cube.flags_mut(light) &= !in_mask;
            *out_cube.flags_mut(light) &= !out_mask;
        }
        needed
    }

    /// Records the saved `LastHeightMap` (`top_block_y + 1`) read from disk and computes
    /// its 2-bit-per-column classification relative to `cube_y`.
    pub fn load_last_height_map(&mut self, cube_y: i32, last_height_map: [i32; COLUMN_AREA]) {
        self.last_save_height_map_info = encode_heightmap_relation(cube_y, &last_height_map);
        self.last_height_map = Some(Box::new(last_height_map));
    }

    /// Updates `last_save_height_map_info` after persisting this cube with `column_vanilla_heightmap`.
    pub fn mark_saved(&mut self, cube_y: i32, column_vanilla_heightmap: &[i32; COLUMN_AREA]) {
        self.last_save_height_map_info = encode_heightmap_relation(cube_y, column_vanilla_heightmap);
    }

    /// Returns `true` if the column heightmap has crossed this cube since its last save
    /// (requiring a save to keep `LastHeightMap` accurate even if blocks were untouched).
    pub fn needs_saving(&self, cube_y: i32, column_vanilla_heightmap: &[i32; COLUMN_AREA]) -> bool {
        for (i, &h) in column_vanilla_heightmap.iter().enumerate() {
            let idx = i >> 5;
            let bit = (i & 31) << 1;
            let saved_flags = (self.last_save_height_map_info[idx] >> bit) & 3;
            if saved_flags == 0 {
                return true;
            }
            let current_flags = classify_column_height(cube_y, h);
            if saved_flags != current_flags {
                return true;
            }
        }
        false
    }

    /// Consumes `last_height_map` and returns all vertical block ranges inside `cube_y`
    /// where the column sky height changed while this cube was unloaded.
    pub fn take_on_load_height_relight_ranges(
        &mut self,
        cube_y: i32,
        is_surface_tracked: bool,
        mut current_top_block_y: impl FnMut(usize, usize) -> i32,
    ) -> Vec<HeightChangeRange> {
        if !is_surface_tracked {
            return Vec::new();
        }
        let Some(last) = self.last_height_map.take() else {
            return Vec::new();
        };

        let mut ranges = Vec::new();
        for i in 0..COLUMN_AREA {
            let local_x = i & 0xf;
            let local_z = i >> 4;
            let current_y = current_top_block_y(local_x, local_z).wrapping_add(1);
            let last_y = last[i];
            if current_y == last_y {
                continue;
            }
            let min_update_y = current_y.min(last_y);
            let max_update_y = current_y.max(last_y).wrapping_sub(1);
            let min_cube_y = block_to_cube(min_update_y);
            let max_cube_y = block_to_cube(max_update_y);
            if min_cube_y > cube_y || max_cube_y < cube_y {
                continue;
            }
            let min_local = if min_cube_y == cube_y {
                block_to_local(min_update_y) as i32
            } else {
                0
            };
            let max_local = if max_cube_y == cube_y {
                block_to_local(max_update_y) as i32
            } else {
                15
            };
            ranges.push(HeightChangeRange {
                local_x,
                local_z,
                min_block_y: local_to_block(cube_y, min_local),
                max_block_y: local_to_block(cube_y, max_local),
            });
        }
        ranges
    }
}

#[inline]
fn classify_column_height(cube_y: i32, vanilla_height: i32) -> u64 {
    let cy = block_to_cube(vanilla_height.wrapping_sub(1));
    let mut flags = 0u64;
    if cy >= cube_y {
        flags |= 1;
    }
    if cy <= cube_y {
        flags |= 2;
    }
    flags
}

fn encode_heightmap_relation(cube_y: i32, vanilla_heightmap: &[i32; COLUMN_AREA]) -> [u64; 8] {
    let mut info = [0u64; 8];
    for (i, &h) in vanilla_heightmap.iter().enumerate() {
        let flags = classify_column_height(cube_y, h);
        info[i >> 5] |= flags << ((i & 31) << 1);
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_flags_are_unique_across_all_48_slots() {
        let mut seen = 0u64;
        for face in Face::ALL {
            for q in 0..4u8 {
                for facing in [BoundaryFacing::In, BoundaryFacing::Out] {
                    let idx = boundary_flag_index(face, q, facing);
                    assert!(idx < 48);
                    let bit = 1u64 << idx;
                    assert_eq!(seen & bit, 0, "duplicate bit {idx}");
                    seen |= bit;
                }
            }
        }
        assert_eq!(seen, (1u64 << 48) - 1);
    }

    #[test]
    fn merge_and_consume_boundary_flags() {
        let mut a = CubeLightData::new();
        let mut b = CubeLightData::new();
        // Cube B tried to propagate sky light downward into unloaded cube A.
        b.flag_boundary_for_pos(
            LightKind::Sky,
            Face::Down,
            BlockPos::new(10, 16, 12),
            BoundaryFacing::Out,
        );
        let q = Face::Down.quadrant_id(10, 16, 12);
        assert!(CubeLightData::consume_boundary_check(
            &mut a,
            &mut b,
            Face::Up,
            LightKind::Sky,
            q
        ));
        // Consumed once -> second check is false.
        assert!(!CubeLightData::consume_boundary_check(
            &mut a,
            &mut b,
            Face::Up,
            LightKind::Sky,
            q
        ));
    }

    #[test]
    fn last_height_map_detects_crossings_and_relight_ranges() {
        let mut data = CubeLightData::new();
        let mut saved_hmap = [100i32; COLUMN_AREA];
        data.load_last_height_map(5, saved_hmap); // cube 5 covers blocks 80..=95
        assert!(!data.needs_saving(5, &saved_hmap));

        // Roof at y=100 was removed while cube 5 was unloaded; new surface is at y=85 (inside cube 5).
        saved_hmap[0] = 86;
        assert!(data.needs_saving(5, &saved_hmap));

        let ranges = data.take_on_load_height_relight_ranges(5, true, |lx, lz| {
            if lx == 0 && lz == 0 { 85 } else { 99 }
        });
        assert_eq!(
            ranges,
            vec![HeightChangeRange {
                local_x: 0,
                local_z: 0,
                min_block_y: 86,
                max_block_y: 95,
            }]
        );
    }
}
