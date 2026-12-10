//! 3D cube coordinate types, bit-packing, and overflow-safe coordinate math.
//!
//! Ported from OpenCubicChunks `Coords.java`, `CubePos.java`, and `Box.java`.

use core::fmt;
use horizon_core::position::{BlockPos, ChunkPos, SectionPos};

/// Edge length of a cube in blocks (`16`).
pub const CUBE_SIZE: i32 = 16;

/// Number of blocks in a single `16×16×16` cube (`4096`).
pub const CUBE_VOLUME: usize = 16 * 16 * 16;

/// Number of `(local_x, local_z)` block columns in a chunk/cube (`256`).
pub const COLUMN_AREA: usize = 16 * 16;

/// Number of 3D `4×4×4` biome cells per `16×16×16` cube (`64`).
pub const BIOMES_PER_CUBE: usize = 4 * 4 * 4;

/// Sentinel returned by heightmaps when a block column has no opaque blocks.
pub const NO_HEIGHT: i32 = i32::MIN + 32;

/// Hard lower bound on supported block Y (`i32::MIN + 4096`), keeping a 4096-block
/// guard band so neighbor, worldgen, and lighting offsets cannot overflow `i32`.
pub const MIN_SUPPORTED_BLOCK_Y: i32 = i32::MIN + 4096;

/// Hard upper bound on supported block Y (`i32::MAX - 4095`).
pub const MAX_SUPPORTED_BLOCK_Y: i32 = i32::MAX - 4095;

/// Default lower block Y bound for a cubic world (`-(1 << 30)`).
pub const DEFAULT_MIN_BLOCK_Y: i32 = -(1 << 30);

/// Default upper block Y bound for a cubic world (`+(1 << 30)`).
pub const DEFAULT_MAX_BLOCK_Y: i32 = 1 << 30;

/// Sentinel Y written inside a 64-bit vanilla `BlockPos` when the real `Y` falls
/// outside `[-2047, 2047]` and must be followed by a full 32-bit `VarInt` Y.
pub const PACKED_BLOCK_POS_EXTENDED_Y_SENTINEL: i32 = -2048;

/// Local block coordinate in `0..16`.
#[inline]
pub const fn block_to_local(val: i32) -> usize {
    (val & 0xf) as usize
}

/// Floor-divides a block coordinate by 16 via arithmetic right shift.
#[inline]
pub const fn block_to_cube(val: i32) -> i32 {
    val >> 4
}

/// Floor-divides a floating-point world coordinate into a cube coordinate.
#[inline]
pub fn block_to_cube_f64(val: f64) -> i32 {
    block_to_cube(val.floor() as i32)
}

/// Ceiling-divides a block coordinate by 16 (`-((-val) >> 4)`).
#[inline]
pub const fn block_ceil_to_cube(val: i32) -> i32 {
    (val.wrapping_neg() >> 4).wrapping_neg()
}

/// Cube-local 3D biome coordinate in `0..4`.
#[inline]
pub const fn block_to_local_biome_3d(val: i32) -> usize {
    ((val & 15) >> 2) as usize
}

/// World-space 3D biome quart coordinate (`val >> 2`).
#[inline]
pub const fn block_to_biome_3d(val: i32) -> i32 {
    val >> 2
}

/// Minimum block coordinate for a 3D biome quart coordinate (`val << 2`).
#[inline]
pub const fn biome_3d_to_min_block(val: i32) -> i32 {
    val.wrapping_shl(2)
}

/// Minimum block coordinate inside cube `cube_val`.
#[inline]
pub const fn cube_to_min_block(cube_val: i32) -> i32 {
    cube_val.wrapping_shl(4)
}

/// Maximum block coordinate inside cube `cube_val`.
#[inline]
pub const fn cube_to_max_block(cube_val: i32) -> i32 {
    cube_to_min_block(cube_val).wrapping_add(15)
}

/// Center block coordinate (`+8`) inside cube `cube_val`.
#[inline]
pub const fn cube_to_center_block(cube_val: i32) -> i32 {
    local_to_block(cube_val, CUBE_SIZE / 2)
}

/// Converts a cube coordinate plus local offset `0..16` into a block coordinate.
#[inline]
pub const fn local_to_block(cube_val: i32, local_val: i32) -> i32 {
    cube_to_min_block(cube_val).wrapping_add(local_val)
}

/// Overflow-safe midpoint of two [`BlockPos`] values (rounds toward `-∞`).
#[inline]
pub const fn mid_pos(p1: BlockPos, p2: BlockPos) -> BlockPos {
    BlockPos::new(
        (p1.x >> 1) + (p2.x >> 1) + (p1.x & p2.x & 1),
        (p1.y >> 1) + (p2.y >> 1) + (p1.y & p2.y & 1),
        (p1.z >> 1) + (p2.z >> 1) + (p1.z & p2.z & 1),
    )
}

/// Minimum coordinate of the `(+8, +8, +8)`-shifted `16³` population window
/// containing `coord`.
#[inline]
pub const fn min_cube_population_pos(coord: i32) -> i32 {
    local_to_block(block_to_cube(coord.wrapping_sub(CUBE_SIZE / 2)), CUBE_SIZE / 2)
}

/// 12-bit cube-local block address: `local_x | (local_z << 4) | (local_y << 8)`.
#[inline]
pub const fn local_block_address(local_x: usize, local_y: usize, local_z: usize) -> u16 {
    (((local_y & 15) << 8) | ((local_z & 15) << 4) | (local_x & 15)) as u16
}

/// 8-bit column-local XZ index: `local_x | (local_z << 4)`.
#[inline]
pub const fn column_xz_index(local_x: usize, local_z: usize) -> usize {
    ((local_z & 15) << 4) | (local_x & 15)
}

/// 6-bit cube-local 3D biome index: `bx | (by << 2) | (bz << 4)`.
#[inline]
pub const fn local_biome_3d_index(bx: usize, by: usize, bz: usize) -> usize {
    (bx & 3) | ((by & 3) << 2) | ((bz & 3) << 4)
}

/// Deterministic coordinate seed hash ported from `Coords.coordsSeedHash`.
#[inline]
pub const fn coords_seed_hash(seed: i64, x: i32, y: i32, z: i32) -> i64 {
    let mut hash: i64 = 3;
    hash = hash.wrapping_mul(41).wrapping_add(seed);
    hash = hash.wrapping_mul(41).wrapping_add(x as i64);
    hash = hash.wrapping_mul(41).wrapping_add(y as i64);
    hash.wrapping_mul(41).wrapping_add(z as i64)
}

/// Packs a [`BlockPos`] for cubic-aware wire protocols.
///
/// When `pos.y` fits in `[-2047, 2047]`, returns `(pos.pack(), None)` so vanilla-range
/// traffic adds zero bytes. Otherwise writes sentinel `y = -2048` in the `i64` and
/// returns `Some(pos.y)` to be written immediately afterward as a `VarInt`.
#[inline]
pub const fn pack_cubic_block_pos(pos: BlockPos) -> (i64, Option<i32>) {
    if pos.y >= -2047 && pos.y <= 2047 {
        (pos.pack(), None)
    } else {
        let sentinel = BlockPos::new(pos.x, PACKED_BLOCK_POS_EXTENDED_Y_SENTINEL, pos.z);
        (sentinel.pack(), Some(pos.y))
    }
}

/// Unpacks a cubic-aware [`BlockPos`] from its packed `i64` and optional extended `Y`.
#[inline]
pub const fn unpack_cubic_block_pos(packed: i64, extended_y: Option<i32>) -> BlockPos {
    let base = BlockPos::unpack(packed);
    if base.y == PACKED_BLOCK_POS_EXTENDED_Y_SENTINEL
        && let Some(real_y) = extended_y
    {
        return BlockPos::new(base.x, real_y, base.z);
    }
    base
}

/// 3D coordinate of a `16×16×16` cube in cube space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CubePos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl CubePos {
    pub const ZERO: Self = Self { x: 0, y: 0, z: 0 };

    #[inline]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub const fn from_block_coords(block_x: i32, block_y: i32, block_z: i32) -> Self {
        Self::new(
            block_to_cube(block_x),
            block_to_cube(block_y),
            block_to_cube(block_z),
        )
    }

    #[inline]
    pub const fn from_block_pos(pos: BlockPos) -> Self {
        Self::from_block_coords(pos.x, pos.y, pos.z)
    }

    #[inline]
    pub fn from_entity_coords(x: f64, y: f64, z: f64) -> Self {
        Self::new(
            block_to_cube_f64(x),
            block_to_cube_f64(y),
            block_to_cube_f64(z),
        )
    }

    #[inline]
    pub const fn from_section_pos(pos: SectionPos) -> Self {
        Self::new(pos.x, pos.y, pos.z)
    }

    #[inline]
    pub const fn to_section_pos(self) -> SectionPos {
        SectionPos::new(self.x, self.y, self.z)
    }

    #[inline]
    pub const fn chunk_pos(self) -> ChunkPos {
        ChunkPos::new(self.x, self.z)
    }

    #[inline]
    pub const fn min_block_x(self) -> i32 {
        cube_to_min_block(self.x)
    }

    #[inline]
    pub const fn min_block_y(self) -> i32 {
        cube_to_min_block(self.y)
    }

    #[inline]
    pub const fn min_block_z(self) -> i32 {
        cube_to_min_block(self.z)
    }

    #[inline]
    pub const fn max_block_x(self) -> i32 {
        cube_to_max_block(self.x)
    }

    #[inline]
    pub const fn max_block_y(self) -> i32 {
        cube_to_max_block(self.y)
    }

    #[inline]
    pub const fn max_block_z(self) -> i32 {
        cube_to_max_block(self.z)
    }

    #[inline]
    pub const fn center_block_x(self) -> i32 {
        cube_to_center_block(self.x)
    }

    #[inline]
    pub const fn center_block_y(self) -> i32 {
        cube_to_center_block(self.y)
    }

    #[inline]
    pub const fn center_block_z(self) -> i32 {
        cube_to_center_block(self.z)
    }

    #[inline]
    pub const fn min_block_pos(self) -> BlockPos {
        BlockPos::new(self.min_block_x(), self.min_block_y(), self.min_block_z())
    }

    #[inline]
    pub const fn max_block_pos(self) -> BlockPos {
        BlockPos::new(self.max_block_x(), self.max_block_y(), self.max_block_z())
    }

    #[inline]
    pub const fn center_block_pos(self) -> BlockPos {
        BlockPos::new(
            self.center_block_x(),
            self.center_block_y(),
            self.center_block_z(),
        )
    }

    #[inline]
    pub const fn local_to_block(self, local_x: i32, local_y: i32, local_z: i32) -> BlockPos {
        BlockPos::new(
            self.min_block_x().wrapping_add(local_x),
            self.min_block_y().wrapping_add(local_y),
            self.min_block_z().wrapping_add(local_z),
        )
    }

    #[inline]
    pub const fn add(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self::new(
            self.x.wrapping_add(dx),
            self.y.wrapping_add(dy),
            self.z.wrapping_add(dz),
        )
    }

    #[inline]
    pub const fn sub(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self::new(
            self.x.wrapping_sub(dx),
            self.y.wrapping_sub(dy),
            self.z.wrapping_sub(dz),
        )
    }

    #[inline]
    pub const fn above(self) -> Self {
        self.add(0, 1, 0)
    }

    #[inline]
    pub const fn below(self) -> Self {
        self.add(0, -1, 0)
    }

    #[inline]
    pub const fn contains_block(self, pos: BlockPos) -> bool {
        self.x == block_to_cube(pos.x)
            && self.y == block_to_cube(pos.y)
            && self.z == block_to_cube(pos.z)
    }

    /// Squared Euclidean distance in cube units, computed in `i128` to never overflow.
    #[inline]
    pub const fn dist_squared(self, other: Self) -> u128 {
        let dx = other.x as i128 - self.x as i128;
        let dy = other.y as i128 - self.y as i128;
        let dz = other.z as i128 - self.z as i128;
        (dx * dx + dy * dy + dz * dz) as u128
    }

    /// Invokes `action` for each cube in `[x-range, x+range) × [y-range, y+range) × [z-range, z+range)`.
    pub fn for_each_within_range(self, range: i32, mut action: impl FnMut(Self)) {
        for x in (self.x - range)..(self.x + range) {
            for y in (self.y - range)..(self.y + range) {
                for z in (self.z - range)..(self.z + range) {
                    action(Self::new(x, y, z));
                }
            }
        }
    }
}

impl fmt::Display for CubePos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CubePos({}, {}, {})", self.x, self.y, self.z)
    }
}

impl From<SectionPos> for CubePos {
    #[inline]
    fn from(pos: SectionPos) -> Self {
        Self::from_section_pos(pos)
    }
}

impl From<CubePos> for SectionPos {
    #[inline]
    fn from(pos: CubePos) -> Self {
        pos.to_section_pos()
    }
}

/// Inclusive 3D integer bounding box used for population and pregeneration requirements.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Box3d {
    pub x1: i32,
    pub y1: i32,
    pub z1: i32,
    pub x2: i32,
    pub y2: i32,
    pub z2: i32,
}

impl Box3d {
    /// Default full-population neighborhood (`[-1..=0]³`): all neighbor cubes whose
    /// `populate()` may write into the cube at `(0, 0, 0)`.
    pub const DEFAULT_FULL_POPULATION_REQUIREMENTS: Self = Self {
        x1: -1,
        y1: -1,
        z1: -1,
        x2: 0,
        y2: 0,
        z2: 0,
    };

    /// Default pregeneration neighborhood (`[0..=1]³`): all neighbor cubes that must
    /// have terrain generated before populating `(0, 0, 0)`.
    pub const DEFAULT_PREGENERATION_REQUIREMENTS: Self = Self {
        x1: 0,
        y1: 0,
        z1: 0,
        x2: 1,
        y2: 1,
        z2: 1,
    };

    /// Constructs a normalized inclusive box (`x1 <= x2`, `y1 <= y2`, `z1 <= z2`).
    #[inline]
    pub const fn new(x1: i32, y1: i32, z1: i32, x2: i32, y2: i32, z2: i32) -> Self {
        let (x1, x2) = if x1 <= x2 { (x1, x2) } else { (x2, x1) };
        let (y1, y2) = if y1 <= y2 { (y1, y2) } else { (y2, y1) };
        let (z1, z2) = if z1 <= z2 { (z1, z2) } else { (z2, z1) };
        Self {
            x1,
            y1,
            z1,
            x2,
            y2,
            z2,
        }
    }

    #[inline]
    pub const fn add(self, other: Self) -> Self {
        Self::new(
            self.x1 + other.x1,
            self.y1 + other.y1,
            self.z1 + other.z1,
            self.x2 + other.x2,
            self.y2 + other.y2,
            self.z2 + other.z2,
        )
    }

    #[inline]
    pub const fn offset(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self {
            x1: self.x1 + dx,
            y1: self.y1 + dy,
            z1: self.z1 + dz,
            x2: self.x2 + dx,
            y2: self.y2 + dy,
            z2: self.z2 + dz,
        }
    }

    #[inline]
    pub const fn expand(self, other: Self) -> Self {
        Self {
            x1: if self.x1 < other.x1 { self.x1 } else { other.x1 },
            y1: if self.y1 < other.y1 { self.y1 } else { other.y1 },
            z1: if self.z1 < other.z1 { self.z1 } else { other.z1 },
            x2: if self.x2 > other.x2 { self.x2 } else { other.x2 },
            y2: if self.y2 > other.y2 { self.y2 } else { other.y2 },
            z2: if self.z2 > other.z2 { self.z2 } else { other.z2 },
        }
    }

    #[inline]
    pub const fn contains(self, x: i32, y: i32, z: i32) -> bool {
        x >= self.x1
            && x <= self.x2
            && y >= self.y1
            && y <= self.y2
            && z >= self.z1
            && z <= self.z2
    }

    pub fn for_each_point(self, mut f: impl FnMut(i32, i32, i32)) {
        for x in self.x1..=self.x2 {
            for y in self.y1..=self.y2 {
                for z in self.z1..=self.z2 {
                    f(x, y, z);
                }
            }
        }
    }

    pub fn all_match(self, mut pred: impl FnMut(i32, i32, i32) -> bool) -> bool {
        for x in self.x1..=self.x2 {
            for y in self.y1..=self.y2 {
                for z in self.z1..=self.z2 {
                    if !pred(x, y, z) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_and_extreme_y_conversions() {
        assert_eq!(block_to_cube(-1), -1);
        assert_eq!(block_to_cube(-16), -1);
        assert_eq!(block_to_cube(-17), -2);
        assert_eq!(block_to_local(-1), 15);
        assert_eq!(block_to_local(-16), 0);
        assert_eq!(block_ceil_to_cube(0), 0);
        assert_eq!(block_ceil_to_cube(1), 1);
        assert_eq!(block_ceil_to_cube(16), 1);
        assert_eq!(block_ceil_to_cube(-1), 0);
        assert_eq!(block_ceil_to_cube(-16), -1);

        let extreme = BlockPos::new(100, DEFAULT_MAX_BLOCK_Y - 1, -200);
        let cube = CubePos::from_block_pos(extreme);
        assert!(cube.contains_block(extreme));
        assert_eq!(
            cube.local_to_block(
                block_to_local(extreme.x) as i32,
                block_to_local(extreme.y) as i32,
                block_to_local(extreme.z) as i32,
            ),
            extreme
        );
    }

    #[test]
    fn mid_pos_avoids_i32_overflow() {
        let a = BlockPos::new(i32::MAX - 2, i32::MIN + 2, 1_000_000_000);
        let b = BlockPos::new(i32::MAX, i32::MIN + 4, 1_000_000_002);
        assert_eq!(
            mid_pos(a, b),
            BlockPos::new(i32::MAX - 1, i32::MIN + 3, 1_000_000_001)
        );
    }

    #[test]
    fn cubic_block_pos_packing_round_trips_inside_and_outside_vanilla_range() {
        for y in [-1_000_000_000, -2049, -2048, -2047, 0, 2047, 2048, 1_000_000_000] {
            let pos = BlockPos::new(-12345, y, 67890);
            let (packed, extra) = pack_cubic_block_pos(pos);
            if (-2047..=2047).contains(&y) {
                assert!(extra.is_none());
            } else {
                assert_eq!(extra, Some(y));
            }
            assert_eq!(unpack_cubic_block_pos(packed, extra), pos);
        }
    }

    #[test]
    fn cube_dist_squared_handles_32bit_extremes() {
        let a = CubePos::new(0, i32::MIN / 16, 0);
        let b = CubePos::new(0, i32::MAX / 16, 0);
        assert!(a.dist_squared(b) > u64::MAX as u128 / 1_000_000);
    }
}
