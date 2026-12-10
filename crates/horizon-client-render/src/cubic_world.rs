//! 3D Cubic Chunks terrain generator and shadow-paging persistence (`region2d/` + `region3d/`).
//!
//! Generates continuous playable 3D terrain across 32-bit `Y` coordinates:
//! - Sweeping alpine mountain ranges rising far above vanilla's `Y = 320` cap (up to `Y ≈ +900`)
//! - Oceans (`sea_level = 63`), beaches, valleys, snow peaks, and surface oak trees
//! - Repeating floating sky island strata above `Y = +450` (every 512 blocks up into the sky)
//! - Infinite bedrock-free underground down to `Y = -536,870,912` with stone → deepslate
//!   transition, 3D Swiss-cheese caverns, glowing cave pockets, and ore veins at every depth
//!
//! Persistence uses [`horizon_cubic::SaveSection`] (3-pass crash-safe shadow paging with
//! `.ext` overflow) storing column opacity indices in `region2d/r2.<rx>.<rz>.2dr` and
//! `16×16×16` cubes in `region3d/r3.<rx>.<ry>.<rz>.3dr`.

use crate::chunk::{BIOME_STRATEGY, Chunk, Light, Section, block_strategy, index};
use crate::streaming::{ChunkGenerator, Proto};
use horizon_core::paletted::PalettedContainer;
use horizon_cubic::{
    CubeLightData, CubePos, EntryLocation2D, EntryLocation3D, SaveSection, ServerHeightMap,
};
use horizon_world::registry::BlockRegistry;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Default vertical streaming radius in cubes (`±8` cubes = `±128` blocks vertically).
pub const DEFAULT_VERTICAL_VIEW_DISTANCE: i32 = 8;

/// Sea level for Cubic Chunks worlds.
pub const CUBIC_SEA_LEVEL: i32 = 63;

/// Resolved vanilla block state IDs used by [`CubicTerrainGenerator`].
#[derive(Clone, Copy, Debug)]
pub struct CubicPalette {
    pub air: u32,
    pub water: u32,
    pub grass_block: u32,
    pub dirt: u32,
    pub sand: u32,
    pub gravel: u32,
    pub stone: u32,
    pub bedrock: u32,
    pub deepslate: u32,
    pub tuff: u32,
    pub snow_block: u32,
    pub coal_ore: u32,
    pub iron_ore: u32,
    pub gold_ore: u32,
    pub diamond_ore: u32,
    pub deepslate_coal_ore: u32,
    pub deepslate_iron_ore: u32,
    pub deepslate_gold_ore: u32,
    pub deepslate_diamond_ore: u32,
    pub shroomlight: u32,
    pub oak_log: u32,
    pub oak_leaves: u32,
    pub plains_biome: u16,
    pub mountain_biome: u16,
    pub ocean_biome: u16,
    pub cave_biome: u16,
}

impl CubicPalette {
    pub fn from_registry(registry: &BlockRegistry, biomes: &crate::biome::Biomes) -> Self {
        let get = |name: &str, fallback: u32| -> u32 {
            registry.default_state(name).map_or(fallback, |id| id.0)
        };
        let air = get("minecraft:air", 0);
        let stone = get("minecraft:stone", air);
        let deepslate = get("minecraft:deepslate", stone);
        let dirt = get("minecraft:dirt", stone);
        let biome = |name: &str| -> u16 { biomes.id(name) };

        Self {
            air,
            water: get("minecraft:water", air),
            grass_block: get("minecraft:grass_block", dirt),
            dirt,
            sand: get("minecraft:sand", dirt),
            gravel: get("minecraft:gravel", stone),
            stone,
            bedrock: get("minecraft:bedrock", stone),
            deepslate,
            tuff: get("minecraft:tuff", deepslate),
            snow_block: get("minecraft:snow_block", stone),
            coal_ore: get("minecraft:coal_ore", stone),
            iron_ore: get("minecraft:iron_ore", stone),
            gold_ore: get("minecraft:gold_ore", stone),
            diamond_ore: get("minecraft:diamond_ore", stone),
            deepslate_coal_ore: get("minecraft:deepslate_coal_ore", deepslate),
            deepslate_iron_ore: get("minecraft:deepslate_iron_ore", deepslate),
            deepslate_gold_ore: get("minecraft:deepslate_gold_ore", deepslate),
            deepslate_diamond_ore: get("minecraft:deepslate_diamond_ore", deepslate),
            shroomlight: get("minecraft:shroomlight", stone),
            oak_log: get("minecraft:oak_log", dirt),
            oak_leaves: get("minecraft:oak_leaves", dirt),
            plains_biome: biome("minecraft:plains"),
            mountain_biome: biome("minecraft:jagged_peaks"),
            ocean_biome: biome("minecraft:ocean"),
            cave_biome: biome("minecraft:lush_caves"),
        }
    }
}

/// Thread-safe shadow-paging 2D/3D save store (`region2d/` + `region3d/`) for a cubic dimension.
pub struct CubicSaveStore {
    root: PathBuf,
    columns: Mutex<SaveSection<EntryLocation2D>>,
    cubes: Mutex<SaveSection<EntryLocation3D>>,
}

/// Binary format version tag for cubic region payloads.
const COLUMN_MAGIC: [u8; 4] = *b"HC2D";
const CUBE_MAGIC: [u8; 4] = *b"HC3D";

impl CubicSaveStore {
    pub fn open(dimension_root: impl Into<PathBuf>) -> Self {
        let root = dimension_root.into();
        let columns = SaveSection::new(root.join("region2d"));
        let cubes = SaveSection::new(root.join("region3d"));
        Self {
            root,
            columns: Mutex::new(columns),
            cubes: Mutex::new(cubes),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Loads a column's persisted [`ServerHeightMap`] (`OpacityIndex`) from `region2d/`.
    pub fn load_column_opacity(&self, cx: i32, cz: i32) -> io::Result<Option<ServerHeightMap>> {
        let mut guard = self.columns.lock().unwrap();
        let Some(raw) = guard.load(EntryLocation2D::new(cx, cz))? else {
            return Ok(None);
        };
        if raw.len() < 8 || raw[0..4] != COLUMN_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid cubic column payload magic",
            ));
        }
        let decompressed = lz4_flex::decompress_size_prepended(&raw[4..])
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        Ok(Some(ServerHeightMap::from_bytes(&decompressed)?))
    }

    /// Saves a batch of column opacity indices into `region2d/`.
    pub fn save_column_opacities(&self, entries: &[((i32, i32), &ServerHeightMap)]) -> io::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut encoded = Vec::with_capacity(entries.len());
        for &((cx, cz), map) in entries {
            let compressed = lz4_flex::compress_prepend_size(&map.to_bytes());
            let mut payload = Vec::with_capacity(4 + compressed.len());
            payload.extend_from_slice(&COLUMN_MAGIC);
            payload.extend_from_slice(&compressed);
            encoded.push((EntryLocation2D::new(cx, cz), payload));
        }
        let mut guard = self.columns.lock().unwrap();
        guard.save_batch(
            encoded
                .iter()
                .map(|(k, v)| (*k, Some(v.as_slice()))),
        )?;
        guard.flush()
    }

    /// Loads a single `16×16×16` cube (section + lighting metadata) from `region3d/`.
    pub fn load_cube(
        &self,
        pos: CubePos,
    ) -> io::Result<Option<(Section, CubeLightData)>> {
        let mut guard = self.cubes.lock().unwrap();
        let Some(raw) = guard.load(EntryLocation3D::from_cube_pos(pos))? else {
            return Ok(None);
        };
        decode_cube_payload(&raw).map(Some)
    }

    /// Saves a batch of `16×16×16` cubes into `region3d/`.
    pub fn save_cubes<'a>(
        &self,
        entries: impl IntoIterator<Item = (CubePos, &'a Section, Option<&'a CubeLightData>)>,
    ) -> io::Result<()> {
        let mut encoded = Vec::new();
        for (pos, section, light_data) in entries {
            let payload = encode_cube_payload(section, light_data);
            encoded.push((EntryLocation3D::from_cube_pos(pos), payload));
        }
        if encoded.is_empty() {
            return Ok(());
        }
        let mut guard = self.cubes.lock().unwrap();
        guard.save_batch(
            encoded
                .iter()
                .map(|(k, v)| (*k, Some(v.as_slice()))),
        )?;
        guard.flush()
    }

    /// Flushes both 2D column and 3D cube shadow-paging regions to disk.
    pub fn flush(&self) -> io::Result<()> {
        self.columns.lock().unwrap().flush()?;
        self.cubes.lock().unwrap().flush()?;
        Ok(())
    }
}

fn encode_cube_payload(section: &Section, light_data: Option<&CubeLightData>) -> Vec<u8> {
    // Uncompressed binary layout:
    // - 4096 × u32 LE block states (16 KiB, compresses tightly with LZ4)
    // - 64 × u16 LE biomes (128 B)
    // - 4096 × u8 packed light (4 KiB)
    // - u64 LE neighbor_light_checks_sky + u64 LE neighbor_light_checks_block (16 B)
    let mut raw = Vec::with_capacity(4096 * 4 + 64 * 2 + 4096 + 16);
    let mut blocks = [0u32; 4096];
    section.unpack(&mut blocks);
    for &b in &blocks {
        raw.extend_from_slice(&b.to_le_bytes());
    }
    for i in 0..64 {
        let bio = section.biomes.get(i) as u16;
        raw.extend_from_slice(&bio.to_le_bytes());
    }
    let light_arr = section.light.to_array();
    raw.extend_from_slice(&*light_arr);
    let (sky_flags, block_flags) = light_data.map_or((0u64, 0u64), |d| {
        (d.neighbor_light_checks_sky, d.neighbor_light_checks_block)
    });
    raw.extend_from_slice(&sky_flags.to_le_bytes());
    raw.extend_from_slice(&block_flags.to_le_bytes());

    let compressed = lz4_flex::compress_prepend_size(&raw);
    let mut out = Vec::with_capacity(4 + compressed.len());
    out.extend_from_slice(&CUBE_MAGIC);
    out.extend_from_slice(&compressed);
    out
}

fn decode_cube_payload(data: &[u8]) -> io::Result<(Section, CubeLightData)> {
    if data.len() < 8 || data[0..4] != CUBE_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid cubic cube payload magic",
        ));
    }
    let raw = lz4_flex::decompress_size_prepended(&data[4..])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    const EXPECTED: usize = 4096 * 4 + 64 * 2 + 4096 + 16;
    if raw.len() != EXPECTED {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected cubic payload length {}, expected {EXPECTED}", raw.len()),
        ));
    }

    let mut pos = 0usize;
    let mut blocks = [0u32; 4096];
    for slot in &mut blocks {
        *slot = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap());
        pos += 4;
    }
    let mut biomes = PalettedContainer::new(BIOME_STRATEGY, 0);
    for i in 0..64 {
        let b = u16::from_le_bytes(raw[pos..pos + 2].try_into().unwrap());
        biomes.set(i, u32::from(b));
        pos += 2;
    }
    let light_bytes: &[u8; 4096] = raw[pos..pos + 4096].try_into().unwrap();
    let light = Light::from_slice(light_bytes);
    pos += 4096;
    let sky_flags = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap());
    let block_flags = u64::from_le_bytes(raw[pos + 8..pos + 16].try_into().unwrap());

    let mut section = Section {
        blocks: PalettedContainer::from_values(block_strategy(), &blocks),
        biomes,
        light,
    };
    section.compact();

    let mut light_data = CubeLightData::new();
    light_data.neighbor_light_checks_sky = sky_flags;
    light_data.neighbor_light_checks_block = block_flags;
    Ok((section, light_data))
}

/// Deterministic 3D cubic terrain generator spanning arbitrary 32-bit `Y`
/// (or a finite cubic range such as `-1024..+1024` for Extended Normal worlds).
#[derive(Clone)]
pub struct CubicTerrainGenerator {
    seed: u64,
    palette: CubicPalette,
    save: Option<Arc<CubicSaveStore>>,
    min_y: i32,
    max_y: i32,
    bedrock_floor: bool,
    layout: crate::chunk::ColumnLayout,
}

impl CubicTerrainGenerator {
    pub fn new(seed: i64, palette: CubicPalette, save: Option<Arc<CubicSaveStore>>) -> Self {
        Self {
            seed: seed as u64,
            palette,
            save,
            min_y: crate::chunk::CUBIC_MIN_Y,
            max_y: crate::chunk::CUBIC_MAX_Y,
            bedrock_floor: false,
            layout: crate::chunk::ColumnLayout::CUBIC,
        }
    }

    /// Constrains terrain generation and column layout to `[min_y, max_y)` (used for
    /// bounded `-1024..+1024` Normal Overworld with an optional bedrock floor at `min_y`).
    pub fn with_bounds(
        mut self,
        min_y: i32,
        max_y: i32,
        bedrock_floor: bool,
        layout: crate::chunk::ColumnLayout,
    ) -> Self {
        self.min_y = min_y;
        self.max_y = max_y;
        self.bedrock_floor = bedrock_floor;
        self.layout = layout;
        self
    }

    #[inline]
    pub fn save_store(&self) -> Option<&Arc<CubicSaveStore>> {
        self.save.as_ref()
    }

    /// Deterministic surface height at `(wx, wz)` — produces valleys, oceans (`63`),
    /// and towering alpine mountains soaring up to `Y ≈ +850`.
    pub fn surface_height(&self, wx: i32, wz: i32) -> i32 {
        let x = wx as f64;
        let z = wz as f64;
        let cont = fbm2d(self.seed ^ 0x1111_2222, x * 0.0008, z * 0.0008, 4);
        let ridge = 1.0 - fbm2d(self.seed ^ 0x3333_4444, x * 0.0022, z * 0.0022, 4).abs();
        let detail = fbm2d(self.seed ^ 0x5555_6666, x * 0.012, z * 0.012, 3);

        // Mountain factor kicks in smoothly where continentalness > 0.15, allowing
        // towering peaks well above vanilla's Y=320 ceiling!
        let mtn_raw = ((cont - 0.05) * 1.45).clamp(0.0, 1.0);
        let mountain = mtn_raw * mtn_raw * ridge * ridge * 780.0;
        let base = 68.0 + cont * 48.0 + detail * 14.0 + mountain;
        base.floor() as i32
    }

    /// Finds a safe solid spawn Y near `(wx, wz)`.
    pub fn spawn_y(&self, wx: i32, wz: i32) -> i32 {
        self.surface_height(wx, wz).max(CUBIC_SEA_LEVEL) + 2
    }

    /// Loads a cube from `region3d/` if previously saved, or generates it procedurally.
    /// Returns `(section, light_data, loaded_from_save)`.
    pub fn load_or_generate_cube(&self, pos: CubePos) -> (Section, CubeLightData, bool) {
        if let Some(save) = &self.save {
            match save.load_cube(pos) {
                Ok(Some((sec, ld))) => return (sec, ld, true),
                Ok(None) => {}
                Err(e) => log::warn!("Horizon cubic: failed to load cube {pos}: {e}"),
            }
        }
        (self.generate_cube(pos), CubeLightData::new(), false)
    }

    /// Procedurally generates a single `16×16×16` cube at arbitrary 32-bit `CubePos`.
    pub fn generate_cube(&self, pos: CubePos) -> Section {
        let p = self.palette;
        let bx0 = pos.min_block_x();
        let by0 = pos.min_block_y();
        let bz0 = pos.min_block_z();

        // Precompute 16×16 surface heights for this column.
        let mut surfaces = [0i32; 256];
        let mut max_surf = i32::MIN;
        let mut min_surf = i32::MAX;
        for lz in 0..16i32 {
            for lx in 0..16i32 {
                let h = self.surface_height(bx0 + lx, bz0 + lz);
                surfaces[(lz as usize) << 4 | lx as usize] = h;
                max_surf = max_surf.max(h);
                min_surf = min_surf.min(h);
            }
        }

        let top_y = by0 + 15;
        // Outside configured vertical bounds (e.g. bounded `-1024..+1024` Normal world): empty air.
        if by0 < self.min_y || by0 >= self.max_y {
            let mut sec = Section {
                blocks: PalettedContainer::new(block_strategy(), p.air),
                biomes: PalettedContainer::new(BIOME_STRATEGY, u32::from(p.plains_biome)),
                light: Light::Uniform(0xF0),
            };
            sec.compact();
            return sec;
        }
        let sky_band_local = by0.rem_euclid(512);
        let in_sky_island_band = top_y >= 440 && top_y < self.max_y - 32 && sky_band_local < 112;

        // Fast-path: pure sky air well above surface and outside sky-island bands.
        if by0 > max_surf.max(CUBIC_SEA_LEVEL) + 12 && !in_sky_island_band {
            let mut sec = Section {
                blocks: PalettedContainer::new(block_strategy(), p.air),
                biomes: PalettedContainer::new(BIOME_STRATEGY, u32::from(p.plains_biome)),
                light: Light::Uniform(0xF0),
            };
            sec.compact();
            return sec;
        }

        let mut blocks = [p.air; 4096];
        let mut any_non_air = false;

        for lz in 0..16i32 {
            let wz = bz0 + lz;
            for lx in 0..16i32 {
                let wx = bx0 + lx;
                let surf = surfaces[(lz as usize) << 4 | lx as usize];

                for ly in 0..16i32 {
                    let wy = by0 + ly;
                    let state = self.sample_block(wx, wy, wz, surf, in_sky_island_band);
                    if state != p.air {
                        blocks[index(lx, ly, lz)] = state;
                        any_non_air = true;
                    }
                }
            }
        }

        // Add simple deterministic oak trees on grass surfaces inside this cube.
        if by0 <= max_surf + 8 && top_y >= min_surf - 2 {
            self.place_local_trees(bx0, by0, bz0, &surfaces, &mut blocks, &mut any_non_air);
        }

        // Fill 4×4×4 biomes.
        let mut biomes = PalettedContainer::new(BIOME_STRATEGY, u32::from(p.plains_biome));
        for qy in 0..4i32 {
            let wy = by0 + qy * 4 + 2;
            for qz in 0..4i32 {
                for qx in 0..4i32 {
                    let surf = surfaces[((qz * 4 + 2) as usize) << 4 | (qx * 4 + 2) as usize];
                    let b = if wy < surf - 24 {
                        p.cave_biome
                    } else if surf < CUBIC_SEA_LEVEL - 2 {
                        p.ocean_biome
                    } else if surf > 160 {
                        p.mountain_biome
                    } else {
                        p.plains_biome
                    };
                    biomes.set(((qy << 4) | (qz << 2) | qx) as usize, u32::from(b));
                }
            }
        }

        let blocks_container = if any_non_air {
            PalettedContainer::from_values(block_strategy(), &blocks)
        } else {
            PalettedContainer::new(block_strategy(), p.air)
        };
        let mut section = Section {
            blocks: blocks_container,
            biomes,
            light: Light::Uniform(if by0 > max_surf { 0xF0 } else { 0x00 }),
        };
        section.compact();
        section
    }

    #[inline]
    fn sample_block(
        &self,
        wx: i32,
        wy: i32,
        wz: i32,
        surf: i32,
        in_sky_island_band: bool,
    ) -> u32 {
        let p = self.palette;

        // Solid bedrock floor on bounded worlds (e.g. Extended Normal `-1024..+1024`).
        if self.bedrock_floor && wy <= self.min_y + 4 {
            if wy == self.min_y {
                return p.bedrock;
            }
            let chance = (wy - self.min_y) as u64;
            if hash3(self.seed ^ 0xBED0_0001, wx, wy, wz) % (chance + 1) == 0 {
                return p.bedrock;
            }
        }

        // Above terrain surface: either water (ocean), floating sky islands, or air.
        if wy > surf {
            if wy <= CUBIC_SEA_LEVEL {
                return p.water;
            }
            if in_sky_island_band {
                return self.sample_sky_island(wx, wy, wz);
            }
            return p.air;
        }

        // 3D Swiss-cheese caves & deep caverns (works at ANY negative depth down to -536M!).
        let depth = surf - wy;
        if depth >= 4 {
            let cave = fbm3d(
                self.seed ^ 0x7777_8888,
                wx as f64 * 0.028,
                wy as f64 * 0.036,
                wz as f64 * 0.028,
                2,
            );
            // Slightly larger caverns deep underground for fun vertical exploration.
            let threshold = if wy < -64 { 0.56 } else { 0.62 };
            if cave > threshold {
                // Rare glowing ceiling lights in deep caverns so deep caves aren't pitch black.
                if wy < -32 && cave < threshold + 0.015 && hash3(self.seed ^ 0x9999, wx, wy, wz) % 64 == 0 {
                    return p.shroomlight;
                }
                return p.air;
            }
        }

        // Surface & topsoil strata.
        if wy == surf {
            if surf <= CUBIC_SEA_LEVEL + 2 {
                return if surf < CUBIC_SEA_LEVEL - 4 {
                    p.gravel
                } else {
                    p.sand
                };
            }
            if surf >= 210 {
                return p.snow_block;
            }
            return p.grass_block;
        }
        if depth <= 3 {
            if surf <= CUBIC_SEA_LEVEL + 2 {
                return p.sand;
            }
            if surf >= 220 {
                return p.stone;
            }
            return p.dirt;
        }

        // Underground stone / deepslate + ore veins across infinite depth.
        let deep = wy < 0;
        let h = hash3(self.seed ^ 0xDEAD_BEEF, wx, wy, wz);
        let ore_cluster = fbm3d(
            self.seed ^ 0xCAFE_BABE,
            wx as f64 * 0.14,
            wy as f64 * 0.14,
            wz as f64 * 0.14,
            1,
        );
        if ore_cluster > 0.68 {
            return match h & 15 {
                0..=5 => if deep { p.deepslate_coal_ore } else { p.coal_ore },
                6..=10 => if deep { p.deepslate_iron_ore } else { p.iron_ore },
                11..=13 => if deep { p.deepslate_gold_ore } else { p.gold_ore },
                _ => if deep { p.deepslate_diamond_ore } else { p.diamond_ore },
            };
        }
        if deep {
            if (h & 31) == 0 { p.tuff } else { p.deepslate }
        } else {
            p.stone
        }
    }

    #[inline]
    fn sample_sky_island(&self, wx: i32, wy: i32, wz: i32) -> u32 {
        let p = self.palette;
        let stratum = wy.div_euclid(512) as u64;
        let local_y = wy.rem_euclid(512) as f64;
        // Island vertical envelope centered around local_y = 48 (thickness ~36 blocks).
        let center = 48.0;
        let dist = ((local_y - center) / 22.0).abs();
        if dist >= 1.3 {
            return p.air;
        }
        let n = fbm3d(
            self.seed ^ stratum.wrapping_mul(0x9E37_79B9_7F4A_7C15),
            wx as f64 * 0.015,
            local_y * 0.03,
            wz as f64 * 0.015,
            2,
        );
        let density = n - dist * 0.72;
        if density > 0.22 {
            // Check block directly above to place grass cap on sky island tops.
            let above_dist = (((local_y + 1.0) - center) / 22.0).abs();
            let above_n = fbm3d(
                self.seed ^ stratum.wrapping_mul(0x9E37_79B9_7F4A_7C15),
                wx as f64 * 0.015,
                (local_y + 1.0) * 0.03,
                wz as f64 * 0.015,
                2,
            );
            if above_n - above_dist * 0.72 <= 0.22 {
                p.grass_block
            } else if local_y > center {
                p.dirt
            } else {
                p.stone
            }
        } else {
            p.air
        }
    }

    fn place_local_trees(
        &self,
        bx0: i32,
        by0: i32,
        bz0: i32,
        surfaces: &[i32; 256],
        blocks: &mut [u32; 4096],
        any_non_air: &mut bool,
    ) {
        let p = self.palette;
        // Place at most a few trees safely inside [2..14] so canopy stays inside this cube horizontally.
        for lz in 2..14i32 {
            for lx in 2..14i32 {
                let surf = surfaces[(lz as usize) << 4 | lx as usize];
                if surf <= CUBIC_SEA_LEVEL + 3 || surf >= 195 {
                    continue;
                }
                let wx = bx0 + lx;
                let wz = bz0 + lz;
                if hash3(self.seed ^ 0x5452_4545, wx, 0, wz) % 140 != 0 {
                    continue;
                }
                let trunk_h = 4 + (hash3(self.seed ^ 0x1357, wx, surf, wz) % 3) as i32;
                let mut set_if_in_cube = |x: i32, wy: i32, z: i32, state: u32| {
                    let ly = wy - by0;
                    if (0..16).contains(&x) && (0..16).contains(&ly) && (0..16).contains(&z) {
                        blocks[index(x, ly, z)] = state;
                        *any_non_air = true;
                    }
                };
                for dy in 1..=trunk_h {
                    set_if_in_cube(lx, surf + dy, lz, p.oak_log);
                }
                let crown_base = surf + trunk_h - 1;
                for dy in 0..=2 {
                    let r: i32 = if dy == 2 { 1 } else { 2 };
                    for dz in -r..=r {
                        for dx in -r..=r {
                            if dx == 0 && dz == 0 && dy < 2 {
                                continue;
                            }
                            if dx.abs() == r && dz.abs() == r && dy > 0 {
                                continue;
                            }
                            set_if_in_cube(lx + dx, crown_base + dy, lz + dz, p.oak_leaves);
                        }
                    }
                }
            }
        }
    }
}

impl ChunkGenerator for CubicTerrainGenerator {
    type Worker = ();

    fn worker(&self) -> Self::Worker {}

    fn load(&self, x: i32, z: i32) -> Option<Chunk> {
        // Every column in a cubic world starts as a sparse cubic column,
        // restoring its persisted `ServerHeightMap` from `region2d/` if present.
        let mut chunk = Chunk::empty_cubic_with_layout(x, z, self.layout);
        if let Some(save) = &self.save {
            match save.load_column_opacity(x, z) {
                Ok(Some(opacity)) => {
                    if let Some(col) = &mut chunk.cubic {
                        col.opacity = opacity;
                    }
                }
                Ok(None) => {}
                Err(e) => log::warn!("Horizon cubic: failed to load column ({x}, {z}): {e}"),
            }
        }
        chunk.lit = true;
        chunk.light_loaded = true;
        Some(chunk)
    }

    fn proto(&self, _worker: &mut Self::Worker, x: i32, z: i32) -> Proto {
        Box::new(self.load(x, z).unwrap_or_else(|| Chunk::empty_cubic(x, z)))
    }

    fn finish(&self, proto: Proto) -> Chunk {
        proto
            .downcast::<Chunk>()
            .map(|c| *c)
            .unwrap_or_else(|_| Chunk::empty_cubic(0, 0))
    }

    fn save_finished(&self, chunk: Chunk) {
        let Some(save) = &self.save else { return };
        let Some(col) = &chunk.cubic else { return };
        let _ = save.save_column_opacities(&[((chunk.x, chunk.z), &col.opacity)]);
        if !col.dirty_cubes.is_empty() {
            let entries: Vec<_> = col
                .dirty_cubes
                .iter()
                .filter_map(|&cy| {
                    let sec = col.cubes.get(&cy)?;
                    let ld = col.light_data.get(&cy);
                    Some((CubePos::new(chunk.x, cy, chunk.z), sec.as_ref(), ld))
                })
                .collect();
            let _ = save.save_cubes(entries);
        }
    }
}

/// Fast deterministic value-noise helpers (zero heap allocations, exact across platforms).
#[inline]
fn hash3(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    let mut h = seed
        ^ (x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ (z as i64 as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

#[inline]
fn hash_to_f64(h: u64) -> f64 {
    ((h >> 11) as f64) * (1.0 / ((1u64 << 53) as f64)) * 2.0 - 1.0
}

#[inline]
fn smoothstep(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn value_noise_2d(seed: u64, x: f64, z: f64) -> f64 {
    let xi = x.floor() as i32;
    let zi = z.floor() as i32;
    let tx = smoothstep(x - f64::from(xi));
    let tz = smoothstep(z - f64::from(zi));
    let v00 = hash_to_f64(hash3(seed, xi, 0, zi));
    let v10 = hash_to_f64(hash3(seed, xi + 1, 0, zi));
    let v01 = hash_to_f64(hash3(seed, xi, 0, zi + 1));
    let v11 = hash_to_f64(hash3(seed, xi + 1, 0, zi + 1));
    lerp(lerp(v00, v10, tx), lerp(v01, v11, tx), tz)
}

fn value_noise_3d(seed: u64, x: f64, y: f64, z: f64) -> f64 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let zi = z.floor() as i32;
    let tx = smoothstep(x - f64::from(xi));
    let ty = smoothstep(y - f64::from(yi));
    let tz = smoothstep(z - f64::from(zi));

    let c000 = hash_to_f64(hash3(seed, xi, yi, zi));
    let c100 = hash_to_f64(hash3(seed, xi + 1, yi, zi));
    let c010 = hash_to_f64(hash3(seed, xi, yi + 1, zi));
    let c110 = hash_to_f64(hash3(seed, xi + 1, yi + 1, zi));
    let c001 = hash_to_f64(hash3(seed, xi, yi, zi + 1));
    let c101 = hash_to_f64(hash3(seed, xi + 1, yi, zi + 1));
    let c011 = hash_to_f64(hash3(seed, xi, yi + 1, zi + 1));
    let c111 = hash_to_f64(hash3(seed, xi + 1, yi + 1, zi + 1));

    let x00 = lerp(c000, c100, tx);
    let x10 = lerp(c010, c110, tx);
    let x01 = lerp(c001, c101, tx);
    let x11 = lerp(c011, c111, tx);
    lerp(lerp(x00, x10, ty), lerp(x01, x11, ty), tz)
}

fn fbm2d(seed: u64, mut x: f64, mut z: f64, octaves: u32) -> f64 {
    let mut amp = 0.5;
    let mut sum = 0.0;
    let mut norm = 0.0;
    for oct in 0..octaves {
        sum += amp * value_noise_2d(seed.wrapping_add(u64::from(oct) * 0x9E37_79B9), x, z);
        norm += amp;
        x *= 2.02;
        z *= 2.02;
        amp *= 0.5;
    }
    sum / norm
}

fn fbm3d(seed: u64, mut x: f64, mut y: f64, mut z: f64, octaves: u32) -> f64 {
    let mut amp = 0.5;
    let mut sum = 0.0;
    let mut norm = 0.0;
    for oct in 0..octaves {
        sum += amp * value_noise_3d(seed.wrapping_add(u64::from(oct) * 0x9E37_79B9), x, y, z);
        norm += amp;
        x *= 2.03;
        y *= 2.03;
        z *= 2.03;
        amp *= 0.5;
    }
    sum / norm
}

/// Saves all modified cubic columns and cubes from `world` into `store`.
pub fn save_cubic_world(world: &mut crate::world::World, store: &CubicSaveStore) -> io::Result<()> {
    let mut columns_to_save = Vec::new();
    let mut cubes_to_save = Vec::new();
    let mut modified_chunks: Vec<(i32, i32)> = Vec::new();

    for (&(cx, cz), chunk) in world.chunks.iter() {
        let Some(col) = &chunk.cubic else { continue };
        if !col.dirty_cubes.is_empty() || world.modified.contains(&(cx, cz)) {
            modified_chunks.push((cx, cz));
        }
    }

    // Collect snapshots cleanly.
    let snapshots: Vec<Arc<Chunk>> = modified_chunks
        .iter()
        .filter_map(|k| world.chunks.get(k).cloned())
        .collect();

    for chunk in &snapshots {
        let Some(col) = &chunk.cubic else { continue };
        columns_to_save.push(((chunk.x, chunk.z), &col.opacity));
        for &cy in &col.dirty_cubes {
            if let Some(sec) = col.cubes.get(&cy) {
                cubes_to_save.push((
                    CubePos::new(chunk.x, cy, chunk.z),
                    sec.as_ref(),
                    col.light_data.get(&cy),
                ));
            }
        }
    }

    store.save_column_opacities(&columns_to_save)?;
    store.save_cubes(cubes_to_save)?;

    for key in modified_chunks {
        world.modified.remove(&key);
        world.chunks.mutate_chunk(key, |chunk| {
            if let Some(col) = &mut Arc::make_mut(chunk).cubic {
                col.dirty_cubes.clear();
            }
        });
    }
    Ok(())
}

/// Ensures vertical cubes around `center_y ± vertical_radius` are loaded/generated,
/// lit with `light_cubic_cube`, and marked dirty for meshing; unloads and saves cubes
/// outside `center_y ± (vertical_radius + 2)`, returning unloaded `(cx, cy, cz)` keys
/// so the renderer can drop their GPU meshes.
pub fn step_cubic_vertical_streaming(
    world: &mut crate::world::World,
    generator: &CubicTerrainGenerator,
    tables: &crate::light::LightTables,
    center: (i32, i32),
    center_y: i32,
    h_radius: i32,
    v_radius: i32,
    max_cubes_per_step: usize,
) -> (Vec<(i32, i32, i32)>, Vec<(i32, i32, i32)>) {
    let mut unloaded_sections = Vec::new();
    if !world.shape.is_cubic() {
        return (Vec::new(), unloaded_sections);
    }
    let keep_min_y = center_y - v_radius - 2;
    let keep_max_y = center_y + v_radius + 2;

    // 1. Unload out-of-range vertical cubes (saving dirty cubes + column opacity first).
    let keys: Vec<(i32, i32)> = world.chunks.keys().copied().collect();
    for (cx, cz) in keys {
        let out_of_range: Vec<i32> = world
            .chunks
            .get(&(cx, cz))
            .and_then(|c| c.cubic.as_ref())
            .map(|col| {
                col.cubes
                    .keys()
                    .copied()
                    .filter(|&cy| cy < keep_min_y || cy > keep_max_y)
                    .collect()
            })
            .unwrap_or_default();
        if out_of_range.is_empty() {
            continue;
        }
        if let Some(save) = generator.save_store()
            && let Some(chunk) = world.chunks.get(&(cx, cz)).cloned()
            && let Some(col) = &chunk.cubic
        {
            let dirty_entries: Vec<_> = out_of_range
                .iter()
                .filter(|cy| col.dirty_cubes.contains(cy))
                .filter_map(|&cy| {
                    let sec = col.cubes.get(&cy)?;
                    Some((CubePos::new(cx, cy, cz), sec.as_ref(), col.light_data.get(&cy)))
                })
                .collect();
            if !dirty_entries.is_empty() {
                let _ = save.save_column_opacities(&[((cx, cz), &col.opacity)]);
                let _ = save.save_cubes(dirty_entries);
            }
        }
        world.chunks.mutate_chunk((cx, cz), |chunk| {
            let chunk = Arc::make_mut(chunk);
            for &cy in &out_of_range {
                chunk.remove_cubic_section(cy);
            }
        });
        for cy in out_of_range {
            world.dirty_sections.remove((cx, cy, cz));
            world.immediate_sections.remove((cx, cy, cz));
            unloaded_sections.push((cx, cy, cz));
        }
    }

    // 2. Collect missing cubes within `[center_y - v_radius, center_y + v_radius]`
    //    clamped to the dimension's vertical section bounds, nearest first.
    let min_sec = world.shape.min_section();
    let max_sec = min_sec + world.shape.section_count() as i32 - 1;
    let lo_cy = (center_y - v_radius).max(min_sec);
    let hi_cy = (center_y + v_radius).min(max_sec);
    let mut missing: Vec<(i64, i32, i32, i32)> = Vec::new();
    for (cx, cz) in world.chunks.keys().copied() {
        if (cx - center.0).abs() > h_radius || (cz - center.1).abs() > h_radius {
            continue;
        }
        let Some(col) = world.chunks.get(&(cx, cz)).and_then(|c| c.cubic.as_ref()) else {
            continue;
        };
        let dx = i64::from(cx - center.0);
        let dz = i64::from(cz - center.1);
        let h_sq = dx * dx + dz * dz;
        for cy in lo_cy..=hi_cy {
            if !col.cubes.contains_key(&cy) {
                let dy = i64::from(cy - center_y);
                missing.push((h_sq + dy * dy, cx, cy, cz));
            }
        }
    }

    if missing.is_empty() {
        return (Vec::new(), unloaded_sections);
    }
    missing.sort_unstable_by_key(|&(d, _, _, _)| d);
    missing.truncate(max_cubes_per_step);

    // 3. Load/generate the selected cubes and insert them into their columns.
    //    Track only truly sky-occluding blocks (`dampening >= 15`) in `ServerHeightMap`.
    let mut newly_added: Vec<(i32, i32, i32)> = Vec::with_capacity(missing.len());
    let mut non_empty_added: Vec<(i32, i32, i32)> = Vec::new();
    for (_, cx, cy, cz) in missing {
        let pos = CubePos::new(cx, cy, cz);
        let (sec, light_data, from_save) = generator.load_or_generate_cube(pos);
        let is_empty_air = sec.is_uniform(0);
        world.chunks.mutate_chunk((cx, cz), |chunk| {
            let chunk = Arc::make_mut(chunk);
            chunk.insert_cubic_section_with_opacity(
                cy,
                Arc::new(sec),
                !from_save,
                |state| tables.is_opaque_state(state),
            );
            if let Some(col) = &mut chunk.cubic {
                col.light_data.insert(cy, light_data);
                if from_save {
                    col.lit_cubes.insert(cy);
                }
            }
            chunk.lit = true;
        });
        newly_added.push((cx, cy, cz));
        if !is_empty_air {
            non_empty_added.push((cx, cy, cz));
        }
    }

    // 4. Light newly generated cubes AND re-light already-loaded direct neighbors of
    //    non-empty arrivals so streaming order never leaves dark/bright 16×16 border seams.
    let sky_light = world.shape.sky_light;
    let mut to_light: crate::fast_hash::FxHashSet<(i32, i32, i32)> = Default::default();
    for &(cx, cy, cz) in &newly_added {
        let needs_light = world
            .chunks
            .get(&(cx, cz))
            .and_then(|c| c.cubic.as_ref())
            .is_some_and(|col| !col.lit_cubes.contains(&cy));
        if needs_light {
            to_light.insert((cx, cy, cz));
        }
    }
    for &(cx, cy, cz) in &non_empty_added {
        for (dx, dy, dz) in [
            (-1, 0, 0),
            (1, 0, 0),
            (0, -1, 0),
            (0, 1, 0),
            (0, 0, -1),
            (0, 0, 1),
        ] {
            let n = (cx + dx, cy + dy, cz + dz);
            if world
                .chunks
                .get(&(n.0, n.2))
                .is_some_and(|c| c.section_by_key(n.1).is_some())
            {
                to_light.insert(n);
            }
        }
    }
    for (cx, cy, cz) in to_light {
        let region_owned: [[Option<Arc<Chunk>>; 3]; 3] = core::array::from_fn(|dz| {
            core::array::from_fn(|dx| {
                world
                    .chunks
                    .get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                    .cloned()
            })
        });
        let region_ref: [[Option<&Chunk>; 3]; 3] = core::array::from_fn(|dz| {
            core::array::from_fn(|dx| region_owned[dz][dx].as_deref())
        });
        let lit = crate::light::light_cubic_cube(&region_ref, cy, tables, sky_light);
        world.chunks.mutate_chunk((cx, cz), |chunk| {
            let chunk = Arc::make_mut(chunk);
            if let Some(sec) = chunk.section_by_key_mut(cy) {
                Arc::make_mut(sec).light = lit;
            }
            if let Some(col) = &mut chunk.cubic {
                col.lit_cubes.insert(cy);
            }
        });
        world.dirty_sections.insert((cx, cy, cz));
    }
    for &(cx, cy, cz) in &newly_added {
        // Mark the cube and any loaded direct face neighbors dirty so seamless borders mesh.
        world.dirty_sections.insert((cx, cy, cz));
        for (dx, dy, dz) in [
            (-1, 0, 0),
            (1, 0, 0),
            (0, -1, 0),
            (0, 1, 0),
            (0, 0, -1),
            (0, 0, 1),
        ] {
            let nx = cx + dx;
            let ny = cy + dy;
            let nz = cz + dz;
            if world
                .chunks
                .get(&(nx, nz))
                .is_some_and(|c| c.section_by_key(ny).is_some())
            {
                world.dirty_sections.insert((nx, ny, nz));
            }
        }
    }

    (newly_added, unloaded_sections)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_palette() -> CubicPalette {
        CubicPalette {
            air: 0,
            water: 1,
            grass_block: 2,
            dirt: 3,
            sand: 4,
            gravel: 5,
            stone: 6,
            bedrock: 21,
            deepslate: 7,
            tuff: 8,
            snow_block: 9,
            coal_ore: 10,
            iron_ore: 11,
            gold_ore: 12,
            diamond_ore: 13,
            deepslate_coal_ore: 14,
            deepslate_iron_ore: 15,
            deepslate_gold_ore: 16,
            deepslate_diamond_ore: 17,
            shroomlight: 18,
            oak_log: 19,
            oak_leaves: 20,
            plains_biome: 0,
            mountain_biome: 1,
            ocean_biome: 2,
            cave_biome: 3,
        }
    }

    fn scratch_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = if Path::new("D:\\").exists() {
            PathBuf::from("D:\\tmp")
        } else {
            std::env::temp_dir()
        };
        let dir = root.join(format!("{prefix}-{}-{nanos}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn cubic_generator_and_save_store_round_trip_at_extreme_y() {
        let dir = scratch_dir("horizon-cubic-world");
        let store = Arc::new(CubicSaveStore::open(&dir));
        let generator = CubicTerrainGenerator::new(42, test_palette(), Some(store.clone()));

        // Generate deep underground cube (Y = -50_000) and high sky cube (Y = +50_000).
        let deep_pos = CubePos::new(0, -3125, 0); // block Y = -50_000..-49_985
        let sky_pos = CubePos::new(0, 3125, 0); // block Y = +50_000..+50_015
        let mut deep_sec = generator.generate_cube(deep_pos);
        assert!(
            !deep_sec.is_uniform(0),
            "deep underground cube at Y=-50,000 must contain solid rock/caves"
        );
        // Place a custom marker block at Y = -50_000 and Y = +50_000.
        deep_sec.set(index(3, 4, 5), 17);
        let mut sky_sec = generator.generate_cube(sky_pos);
        sky_sec.set(index(7, 8, 9), 2);

        let mut opacity = ServerHeightMap::new();
        opacity.on_opacity_change(7, 50_008, 9, 1);
        opacity.on_opacity_change(3, -49_996, 5, 1);
        store.save_column_opacities(&[((0, 0), &opacity)]).unwrap();
        store
            .save_cubes([(deep_pos, &deep_sec, None), (sky_pos, &sky_sec, None)])
            .unwrap();

        // Reopen fresh store from disk and verify exact round-trip.
        let reopened = CubicSaveStore::open(&dir);
        let loaded_opacity = reopened.load_column_opacity(0, 0).unwrap().unwrap();
        assert_eq!(loaded_opacity.top_block_y(7, 9), 50_008);
        assert_eq!(loaded_opacity.top_block_y(3, 5), -49_996);

        let (loaded_deep, _) = reopened.load_cube(deep_pos).unwrap().unwrap();
        assert_eq!(loaded_deep.get(index(3, 4, 5)), 17);

        let (loaded_sky, _) = reopened.load_cube(sky_pos).unwrap().unwrap();
        assert_eq!(loaded_sky.get(index(7, 8, 9)), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cubic_world_streaming_edit_relight_save_and_reload_end_to_end() {
        use crate::chunk::LevelShape;
        use crate::light::{LightChanges, LightTables, relight};
        use crate::world::World;
        use horizon_world::registry::BlockStateId;

        let dir = scratch_dir("horizon-cubic-e2e");
        let store = Arc::new(CubicSaveStore::open(&dir));
        let generator = CubicTerrainGenerator::new(1337, test_palette(), Some(store.clone()));
        let mut pairs = vec![(15u8, 0u8); 32];
        pairs[0] = (0, 0); // air
        pairs[1] = (1, 0); // water
        pairs[18] = (15, 15); // shroomlight
        let tables = LightTables::from_dampening_and_emission(&pairs);

        let mut world = World::new(BlockStateId(0), 1337);
        world.shape = LevelShape::CUBIC_OVERWORLD;
        for dz in -1..=1 {
            for dx in -1..=1 {
                world.chunks.insert(
                    (dx, dz),
                    Arc::new(generator.load(dx, dz).unwrap_or_else(|| Chunk::empty_cubic(dx, dz))),
                );
            }
        }

        // 1. Stream surface, deep underground (Y = -50_000), and sky (Y = +50_000).
        let spawn_y = generator.spawn_y(8, 8);
        let _ = step_cubic_vertical_streaming(&mut world, &generator, &tables, (0, 0), spawn_y >> 4, 1, 1, 64);
        assert!(world.dirty_sections.len() > 0, "streaming must dirty generated cubes for meshing");

        let _ = step_cubic_vertical_streaming(&mut world, &generator, &tables, (0, 0), -3125, 1, 1, 64);
        let _ = step_cubic_vertical_streaming(&mut world, &generator, &tables, (0, 0), 3125, 1, 1, 64);

        // 2. Edit blocks at Y = -49_995 and Y = +50_005, place a glowing block, and relight!
        let _ = world.set(4, -49_995, 4, BlockStateId(18)); // shroomlight
        let _ = world.set(4, -49_994, 4, BlockStateId(0)); // air right above light source
        let _ = world.set(6, 50_005, 6, BlockStateId(9)); // snow block high in the sky
        let mut changed = LightChanges::default();
        relight(
            &mut world.chunks,
            &tables,
            true,
            &[(4, -49_995, 4), (4, -49_994, 4), (6, 50_005, 6)],
            false,
            &mut changed,
        );
        let light_above_glow = world.light(4, -49_994, 4) & 0x0F;
        assert!(
            light_above_glow >= 14,
            "block light must propagate cleanly at Y = -49,994 (got {light_above_glow})"
        );

        // 3. Save to region2d/ + region3d/ and reload into a fresh World!
        save_cubic_world(&mut world, &store).unwrap();
        drop(world);
        drop(store);

        let reopened_store = Arc::new(CubicSaveStore::open(&dir));
        let reopened_gen =
            CubicTerrainGenerator::new(1337, test_palette(), Some(reopened_store.clone()));
        let mut world2 = World::new(BlockStateId(0), 1337);
        world2.shape = LevelShape::CUBIC_OVERWORLD;
        world2
            .chunks
            .insert((0, 0), Arc::new(reopened_gen.load(0, 0).unwrap()));

        let _ = step_cubic_vertical_streaming(&mut world2, &reopened_gen, &tables, (0, 0), -3125, 0, 0, 16);
        assert_eq!(world2.block(4, -49_995, 4), BlockStateId(18));
        assert_eq!(world2.block(4, -49_994, 4), BlockStateId(0));
        assert!(
            (world2.light(4, -49_994, 4) & 0x0F) >= 14,
            "persisted block light at Y = -49,994 must reload intact"
        );

        let _ = step_cubic_vertical_streaming(&mut world2, &reopened_gen, &tables, (0, 0), 3125, 0, 0, 16);
        assert_eq!(world2.block(6, 50_005, 6), BlockStateId(9));
        let col = world2.chunks.get(&(0, 0)).unwrap().cubic.as_ref().unwrap();
        assert_eq!(
            col.opacity.top_block_y(6, 6),
            50_005,
            "ServerHeightMap must persist top block at Y = +50,005"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_normal_overworld_enforces_minus_1024_to_1024_with_bedrock_floor() {
        use crate::chunk::{ColumnLayout, EXTENDED_MAX_Y, EXTENDED_MIN_Y, LevelShape};
        use crate::world::World;
        use horizon_world::registry::BlockStateId;

        assert!(LevelShape::EXTENDED_OVERWORLD.is_cubic());
        assert_eq!(LevelShape::EXTENDED_OVERWORLD.min_y, EXTENDED_MIN_Y);
        assert_eq!(LevelShape::EXTENDED_OVERWORLD.max_y(), EXTENDED_MAX_Y);
        assert_eq!(
            LevelShape::EXTENDED_OVERWORLD.column(),
            ColumnLayout::EXTENDED_CUBIC
        );

        let pal = test_palette();
        let generator = CubicTerrainGenerator::new(99, pal, None).with_bounds(
            EXTENDED_MIN_Y,
            EXTENDED_MAX_Y,
            true,
            ColumnLayout::EXTENDED_CUBIC,
        );
        // Bottom cube (-64 => Y=-1024..-1009) has bedrock at Y=-1024.
        let floor_cube = generator.generate_cube(CubePos::new(0, -64, 0));
        assert_eq!(floor_cube.get(index(5, 0, 5)), pal.bedrock);
        // Out-of-bounds cubes outside -1024..1024 generate empty air.
        assert!(generator.generate_cube(CubePos::new(0, -65, 0)).is_uniform(0));
        assert!(generator.generate_cube(CubePos::new(0, 64, 0)).is_uniform(0));

        let mut world = World::new(BlockStateId(0), 99);
        world.shape = LevelShape::EXTENDED_OVERWORLD;
        assert_eq!(world.bottom_y(), -1024);
        assert_eq!(world.top_y(), 1024);
        world
            .chunks
            .insert((0, 0), Arc::new(generator.load(0, 0).unwrap()));
        // Editing inside -1024..1024 works; editing outside is refused.
        let chunk = world.chunks.get(&(0, 0)).unwrap();
        assert_eq!(chunk.section_key_for_y(-1024), Some(-64));
        assert_eq!(chunk.section_key_for_y(1023), Some(63));
        assert_eq!(chunk.section_key_for_y(-1025), None);
        assert_eq!(chunk.section_key_for_y(1024), None);
    }

    #[test]
    fn floating_island_casts_bounded_cone_of_darkness_not_infinite_shadow() {
        use crate::chunk::{Chunk, LevelShape};
        use crate::light::{LightTables, light_cubic_cube};

        // 0: air (damp 0), 1: solid stone (damp 15).
        let tables = LightTables::from_dampening_and_emission(&[(0, 0), (15, 0)]);

        // Build a 3×3 chunk grid with a solid floating island at Y=1024..=1030 recorded
        // in every column's opacity heightmap, plus a solid enclosed cave cube at Y=-208..-193.
        let mut chunks: [[Chunk; 3]; 3] = core::array::from_fn(|dz| {
            core::array::from_fn(|dx| {
                let mut c = Chunk::empty_cubic(dx as i32 - 1, dz as i32 - 1);
                c.lit = true;
                if let Some(col) = &mut c.cubic {
                    for lz in 0..16 {
                        for lx in 0..16 {
                            for y in 1024..=1030 {
                                col.opacity.on_opacity_change(lx, y, lz, 1);
                            }
                            for y in -192..=-160 {
                                col.opacity.on_opacity_change(lx, y, lz, 1);
                            }
                        }
                    }
                }
                // Enclosed cave cube at cy = -13 (Y = -208..-193): solid stone everywhere
                // except a small hollow pocket at (8, -200, 8) inside center chunk.
                let mut cave = Section {
                    blocks: PalettedContainer::new(block_strategy(), 1),
                    biomes: PalettedContainer::new(BIOME_STRATEGY, 0),
                    light: Light::Uniform(0),
                };
                if dx == 1 && dz == 1 {
                    cave.set(index(8, 8, 8), 0); // Y = -200
                }
                c.insert_cubic_section(-13, Arc::new(cave), false);
                c
            })
        });
        let _ = LevelShape::CUBIC_OVERWORLD;
        let region: [[Option<&Chunk>; 3]; 3] =
            core::array::from_fn(|dz| core::array::from_fn(|dx| Some(&chunks[dz][dx])));

        // 1. Directly below island (Y = 1015, cube_y = 63 => 9 blocks below Y=1024): dark umbra!
        let umbra = light_cubic_cube(&region, 63, &tables, true);
        let sky_umbra = umbra.get(index(8, 7, 8)) >> 4;
        assert_eq!(sky_umbra, 0, "right under island must be in dark umbra");

        // 2. Midway below island (Y = 960, cube_y = 60 => 64 blocks below Y=1024): conical penumbra!
        let penumbra = light_cubic_cube(&region, 60, &tables, true);
        let sky_penumbra = penumbra.get(index(8, 0, 8)) >> 4;
        assert!(
            (1..15).contains(&sky_penumbra),
            "64 blocks below island should be in partial penumbra, got {sky_penumbra}"
        );

        // 3. Far below island (Y = 100, cube_y = 6 => 924 blocks below Y=1024): full daylight!
        let surface = light_cubic_cube(&region, 6, &tables, true);
        let sky_surface = surface.get(index(8, 4, 8)) >> 4;
        assert_eq!(
            sky_surface, 15,
            "island at Y=1024 must NOT cast shadow down at Y=100"
        );

        // 4. Enclosed underground cave (Y = -200, cube_y = -13): pitch black!
        let cave_lit = light_cubic_cube(&region, -13, &tables, true);
        let sky_cave = cave_lit.get(index(8, 8, 8)) >> 4;
        assert_eq!(sky_cave, 0, "underground cave must remain pitch black");
        let _ = &mut chunks;
    }
}
