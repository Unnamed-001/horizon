//! Core engine-independent building blocks for 3D Cubic Chunks (`16×16×16` cubes
//! across 32-bit `Y` coordinates) in Horizon.
//!
//! Ported from OpenCubicChunks and adapted to Horizon's `horizon-core` primitives:
//! - [`coords`]: [`CubePos`](coords::CubePos), [`Box3d`](coords::Box3d), overflow-safe
//!   coordinate math, and vertical bounds.
//! - [`xyz_map`]: [`XyzMap`](xyz_map::XyzMap), an open-addressed 3D spatial hash map
//!   with a gapless dense backing array for fast iteration and O(1) swap-remove.
//! - [`heightmap`]: [`ServerHeightMap`](heightmap::ServerHeightMap) (segment-compressed
//!   unbounded-Y opacity index), [`StagingHeightMap`](heightmap::StagingHeightMap), and
//!   [`ClientHeightMap`](heightmap::ClientHeightMap).
//! - [`lighting`]: [`CubeLightData`](lighting::CubeLightData) (48-bit boundary light
//!   deferral flags and `LastHeightMap` drift tracking).
//! - [`region3d`]: [`ShadowPagingRegion`](region3d::ShadowPagingRegion) and
//!   [`SaveSection`](region3d::SaveSection) (crash-safe 3-pass region storage with
//!   overflow `.ext` files for `region2d/` columns and `region3d/` cubes).
//! - [`visibility`][]: [`CuboidalCubeSelector`](visibility::CuboidalCubeSelector),
//!   [`WatchersSortingList3D`](visibility::WatchersSortingList3D), and
//!   [`TicketList`](visibility::TicketList).

pub mod coords;
pub mod heightmap;
pub mod lighting;
pub mod region3d;
pub mod visibility;
pub mod xyz_map;

pub use coords::{
    BIOMES_PER_CUBE, Box3d, CUBE_SIZE, CubePos, DEFAULT_MAX_BLOCK_Y, DEFAULT_MIN_BLOCK_Y,
    MAX_SUPPORTED_BLOCK_Y, MIN_SUPPORTED_BLOCK_Y, NO_HEIGHT,
};
pub use heightmap::{ClientHeightMap, ServerHeightMap, StagingHeightMap};
pub use lighting::{BoundaryFacing, CubeLightData, Face, HeightChangeRange, LightKind};
pub use region3d::{
    EntryLocation2D, EntryLocation3D, RegionEntryKey, RegionKey, RegionWriteOutcome, SaveSection,
    ShadowPagingRegion,
};
pub use visibility::{
    CuboidalCubeSelector, SelectionDelta, TickTransition, TicketId, TicketList,
    WatchersSortingList3D,
};
pub use xyz_map::XyzMap;
