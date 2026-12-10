//! Crash-safe 2D/3D shadow-paging region storage with external overflow files.
//!
//! Ported from OpenCubicChunks `ShadowPagingRegion.java` and `RegionCubeStorage.java`:
//! - `EntryLocation2D`: `32×32` columns per `r2.<rx>.<rz>.2dr` region (`1024` slots).
//! - `EntryLocation3D`: `16×16×16` cubes per `r3.<rx>.<ry>.<rz>.3dr` region (`4096` slots).
//! - 3-pass shadow-paging batch writer:
//!   1. Reserve new free sector runs without releasing old sectors.
//!   2. Write length-prefixed payloads + zero padding to the new sectors and `sync_all`.
//!   3. Commit 4-byte packed header slots, release old sectors to `pending_erasure`, and `sync_all`.
//! - Oversized entries (`> MAX_INLINE_SECTORS * sector_size`) spill into
//!   `<region_name>.ext/<entry_id>` and are marked with `EXT_MARKER` in the region header.

use crate::coords::CubePos;
use horizon_core::position::ChunkPos;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::hash::Hash;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Default sector size in bytes used by OpenCubicChunks (`512` bytes).
pub const DEFAULT_SECTOR_SIZE: usize = 512;

/// Maximum inline sector count stored in the 8-bit header count field (`254`; `255` is reserved for `EXT_MARKER`).
pub const MAX_INLINE_SECTORS: usize = 254;

/// Packed header sentinel indicating an entry lives in `<region_name>.ext/<entry_id>`.
const EXT_MARKER: u32 = u32::MAX;

/// Maximum 24-bit sector offset stored in a packed header slot (`(1 << 24) - 2`).
const MAX_SECTOR_OFFSET: usize = (1 << 24) - 2;

/// Identifier of a single region file on disk.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RegionKey {
    pub name: String,
}

impl RegionKey {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

/// Key addressing a single entry inside a region file.
pub trait RegionEntryKey: Copy + Eq + Hash {
    /// Total number of slots in the region file holding this key.
    const KEY_COUNT: usize;

    /// Local slot id in `0..Self::KEY_COUNT`.
    fn entry_id(self) -> usize;

    /// The region file owning this entry.
    fn region_key(self) -> RegionKey;

    /// Reconstructs an entry key from its owning region coordinates and slot id.
    fn from_region_name_and_id(region_name: &str, id: usize) -> Option<Self>;
}

/// 2D column key (`32×32` = `1024` entries per `r2.<rx>.<rz>.2dr` region).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EntryLocation2D {
    pub x: i32,
    pub z: i32,
}

impl EntryLocation2D {
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    pub const fn from_chunk_pos(pos: ChunkPos) -> Self {
        Self { x: pos.x, z: pos.z }
    }

    pub const fn chunk_pos(self) -> ChunkPos {
        ChunkPos::new(self.x, self.z)
    }

    #[inline]
    pub const fn region_coords(self) -> (i32, i32) {
        (self.x >> 5, self.z >> 5)
    }
}

impl RegionEntryKey for EntryLocation2D {
    const KEY_COUNT: usize = 32 * 32;

    #[inline]
    fn entry_id(self) -> usize {
        (((self.x & 31) as usize) << 5) | ((self.z & 31) as usize)
    }

    fn region_key(self) -> RegionKey {
        let (rx, rz) = self.region_coords();
        RegionKey::new(format!("r2.{rx}.{rz}.2dr"))
    }

    fn from_region_name_and_id(region_name: &str, id: usize) -> Option<Self> {
        let rest = region_name.strip_prefix("r2.")?.strip_suffix(".2dr")?;
        let (rx_s, rz_s) = rest.split_once('.')?;
        let rx: i32 = rx_s.parse().ok()?;
        let rz: i32 = rz_s.parse().ok()?;
        let lx = ((id >> 5) & 31) as i32;
        let lz = (id & 31) as i32;
        Some(Self::new((rx << 5) | lx, (rz << 5) | lz))
    }
}

/// 3D cube key (`16×16×16` = `4096` entries per `r3.<rx>.<ry>.<rz>.3dr` region).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EntryLocation3D {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl EntryLocation3D {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    pub const fn from_cube_pos(pos: CubePos) -> Self {
        Self {
            x: pos.x,
            y: pos.y,
            z: pos.z,
        }
    }

    pub const fn cube_pos(self) -> CubePos {
        CubePos::new(self.x, self.y, self.z)
    }

    #[inline]
    pub const fn region_coords(self) -> (i32, i32, i32) {
        (self.x >> 4, self.y >> 4, self.z >> 4)
    }
}

impl RegionEntryKey for EntryLocation3D {
    const KEY_COUNT: usize = 16 * 16 * 16;

    #[inline]
    fn entry_id(self) -> usize {
        (((self.x & 15) as usize) << 8)
            | (((self.y & 15) as usize) << 4)
            | ((self.z & 15) as usize)
    }

    fn region_key(self) -> RegionKey {
        let (rx, ry, rz) = self.region_coords();
        RegionKey::new(format!("r3.{rx}.{ry}.{rz}.3dr"))
    }

    fn from_region_name_and_id(region_name: &str, id: usize) -> Option<Self> {
        let rest = region_name.strip_prefix("r3.")?.strip_suffix(".3dr")?;
        let mut parts = rest.split('.');
        let rx: i32 = parts.next()?.parse().ok()?;
        let ry: i32 = parts.next()?.parse().ok()?;
        let rz: i32 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        let lx = ((id >> 8) & 15) as i32;
        let ly = ((id >> 4) & 15) as i32;
        let lz = (id & 15) as i32;
        Some(Self::new((rx << 4) | lx, (ry << 4) | ly, (rz << 4) | lz))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SectorSpan {
    offset: usize,
    count: usize,
}

#[inline]
fn pack_slot(span: SectorSpan) -> u32 {
    debug_assert!(span.offset <= MAX_SECTOR_OFFSET);
    debug_assert!((1..=MAX_INLINE_SECTORS).contains(&span.count));
    ((span.offset as u32) << 8) | (span.count as u32)
}

#[inline]
fn unpack_slot(raw: u32) -> Option<SectorSpan> {
    if raw == 0 || raw == EXT_MARKER {
        return None;
    }
    let count = (raw & 0xff) as usize;
    let offset = (raw >> 8) as usize;
    if count == 0 {
        None
    } else {
        Some(SectorSpan { offset, count })
    }
}

/// Compact growable bitset for sector allocation and pending-erasure tracking.
#[derive(Clone, Debug, Default)]
struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    fn with_bits(bits: usize) -> Self {
        Self {
            words: vec![0; bits.div_ceil(64)],
        }
    }

    fn ensure_bit(&mut self, bit: usize) {
        let word = bit >> 6;
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
    }

    fn set(&mut self, bit: usize) {
        self.ensure_bit(bit);
        self.words[bit >> 6] |= 1u64 << (bit & 63);
    }

    fn set_range(&mut self, start: usize, len: usize) {
        for bit in start..start + len {
            self.set(bit);
        }
    }

    fn clear_range(&mut self, start: usize, len: usize) {
        for bit in start..start + len {
            let word = bit >> 6;
            if word < self.words.len() {
                self.words[word] &= !(1u64 << (bit & 63));
            }
        }
    }

    fn next_clear_bit(&self, from: usize) -> usize {
        let mut word_idx = from >> 6;
        let mut bit_off = from & 63;
        while word_idx < self.words.len() {
            let inverted = (!self.words[word_idx]) >> bit_off;
            if inverted != 0 {
                return (word_idx << 6) + bit_off + inverted.trailing_zeros() as usize;
            }
            word_idx += 1;
            bit_off = 0;
        }
        from.max(self.words.len() << 6)
    }

    fn next_set_bit(&self, from: usize) -> Option<usize> {
        let mut word_idx = from >> 6;
        let mut bit_off = from & 63;
        while word_idx < self.words.len() {
            let shifted = self.words[word_idx] >> bit_off;
            if shifted != 0 {
                return Some((word_idx << 6) + bit_off + shifted.trailing_zeros() as usize);
            }
            word_idx += 1;
            bit_off = 0;
        }
        None
    }

    /// Index one past the highest set bit (`0` if empty).
    fn length(&self) -> usize {
        for (i, &w) in self.words.iter().enumerate().rev() {
            if w != 0 {
                return (i << 6) + (64 - w.leading_zeros() as usize);
            }
        }
        0
    }

    fn set_runs(&self) -> Vec<SectorSpan> {
        let mut out = Vec::new();
        let mut cur = 0;
        while let Some(start) = self.next_set_bit(cur) {
            let end = self.next_clear_bit(start);
            out.push(SectorSpan {
                offset: start,
                count: end - start,
            });
            cur = end;
        }
        out
    }
}

/// Result of attempting to write a payload into a [`ShadowPagingRegion`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegionWriteOutcome {
    /// Entry was written inline inside the region file.
    Inline,
    /// Entry was deleted from the region file.
    Deleted,
    /// Entry exceeded [`ShadowPagingRegion::max_inline_payload_bytes`] and must be stored externally.
    TooLarge,
}

/// Crash-safe shadow-paging region file.
pub struct ShadowPagingRegion<K: RegionEntryKey> {
    file: File,
    region_key: RegionKey,
    sector_size: usize,
    header_sectors: usize,
    headers: Vec<u32>,
    used_sectors: BitSet,
    pending_erasure: BitSet,
    _marker: core::marker::PhantomData<K>,
}

impl<K: RegionEntryKey> ShadowPagingRegion<K> {
    /// Opens an existing shadow-paging region file or creates a new one in `directory`.
    pub fn open(directory: &Path, region_key: RegionKey, sector_size: usize) -> io::Result<Self> {
        assert!(sector_size >= 64 && sector_size.is_power_of_two());
        fs::create_dir_all(directory)?;
        let path = directory.join(&region_key.name);
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;

        let header_bytes = K::KEY_COUNT * 4;
        let header_sectors = header_bytes.div_ceil(sector_size);
        let reserved_bytes = (header_sectors * sector_size) as u64;

        let file_len = file.metadata()?.len();
        let mut headers = vec![0u32; K::KEY_COUNT];

        if file_len == 0 {
            let zeroes = vec![0u8; header_sectors * sector_size];
            file.write_all(&zeroes)?;
            file.sync_all()?;
        } else {
            let read_len = (file_len as usize).min(header_bytes);
            let mut raw = vec![0u8; read_len];
            file.seek(SeekFrom::Start(0))?;
            file.read_exact(&mut raw)?;
            for (slot, chunk) in raw.as_chunks::<4>().0.iter().enumerate() {
                headers[slot] = u32::from_be_bytes(*chunk);
            }
            if file_len < reserved_bytes {
                file.set_len(reserved_bytes)?;
            }
        }

        let initial_sectors = ((file.metadata()?.len() as usize) / sector_size).max(header_sectors);
        let mut used_sectors = BitSet::with_bits(initial_sectors);
        used_sectors.set_range(0, header_sectors);
        for &raw in &headers {
            if let Some(span) = unpack_slot(raw) {
                used_sectors.set_range(span.offset, span.count);
            }
        }

        Ok(Self {
            file,
            region_key,
            sector_size,
            header_sectors,
            headers,
            used_sectors,
            pending_erasure: BitSet::default(),
            _marker: core::marker::PhantomData,
        })
    }

    #[inline]
    pub fn region_key(&self) -> &RegionKey {
        &self.region_key
    }

    /// Maximum payload byte length that fits inline inside this region file.
    #[inline]
    pub fn max_inline_payload_bytes(&self) -> usize {
        MAX_INLINE_SECTORS * self.sector_size - 4
    }

    /// Returns `true` if `key` is stored inline or marked as an external overflow entry.
    #[inline]
    pub fn has_entry(&self, key: K) -> bool {
        self.headers[key.entry_id()] != 0
    }

    /// Returns `true` if `key` is marked as stored in the `.ext` overflow directory.
    #[inline]
    pub fn is_external(&self, key: K) -> bool {
        self.headers[key.entry_id()] == EXT_MARKER
    }

    /// Marks `key` as externally stored (freeing any previous inline sectors).
    pub fn mark_external(&mut self, key: K) -> io::Result<()> {
        let id = key.entry_id();
        if let Some(prev) = unpack_slot(self.headers[id]) {
            self.release_sectors(prev);
        }
        self.headers[id] = EXT_MARKER;
        self.write_header_slot(id)?;
        self.file.sync_all()
    }

    /// Reads an inline entry payload. Returns `Ok(None)` if absent or marked external.
    pub fn read_inline(&mut self, key: K) -> io::Result<Option<Vec<u8>>> {
        let Some(span) = unpack_slot(self.headers[key.entry_id()]) else {
            return Ok(None);
        };
        let byte_offset = (span.offset as u64) * (self.sector_size as u64);
        self.file.seek(SeekFrom::Start(byte_offset))?;

        let mut len_buf = [0u8; 4];
        self.file.read_exact(&mut len_buf)?;
        let data_len = u32::from_be_bytes(len_buf) as usize;
        let max_len = span.count * self.sector_size - 4;
        if data_len > max_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "corrupted region {}: entry {} length {} exceeds allocated {} bytes",
                    self.region_key.name,
                    key.entry_id(),
                    data_len,
                    max_len
                ),
            ));
        }

        let mut payload = vec![0u8; data_len];
        self.file.read_exact(&mut payload)?;
        Ok(Some(payload))
    }

    /// Writes a batch of inline entries (`Some(bytes)`) and deletions (`None`) using
    /// crash-safe 3-pass shadow paging.
    ///
    /// Returns per-key outcomes; entries that exceed [`Self::max_inline_payload_bytes`]
    /// are reported as [`RegionWriteOutcome::TooLarge`] without aborting the rest of the batch.
    pub fn write_batch<'a>(
        &mut self,
        entries: impl IntoIterator<Item = (K, Option<&'a [u8]>)>,
    ) -> io::Result<Vec<(K, RegionWriteOutcome)>> {
        let items: Vec<(K, Option<&'a [u8]>)> = entries.into_iter().collect();
        if items.is_empty() {
            return Ok(Vec::new());
        }

        let mut outcomes = Vec::with_capacity(items.len());
        let mut reserved: Vec<(usize, Option<SectorSpan>, Option<SectorSpan>)> = Vec::new();
        let mut to_write: Vec<(SectorSpan, &'a [u8])> = Vec::new();

        // Pass 1: Reserve new sector runs without releasing previous sectors.
        for &(key, value) in &items {
            let id = key.entry_id();
            match value {
                None => {
                    let prev = unpack_slot(self.headers[id]);
                    reserved.push((id, prev, None));
                    outcomes.push((key, RegionWriteOutcome::Deleted));
                }
                Some(bytes) => {
                    let total = bytes.len() + 4;
                    let num_sectors = total.div_ceil(self.sector_size);
                    if num_sectors > MAX_INLINE_SECTORS {
                        outcomes.push((key, RegionWriteOutcome::TooLarge));
                        continue;
                    }
                    let new_span = self.find_free(num_sectors)?;
                    let prev = unpack_slot(self.headers[id]);
                    self.allocate_sectors(new_span);
                    reserved.push((id, prev, Some(new_span)));
                    to_write.push((new_span, bytes));
                    outcomes.push((key, RegionWriteOutcome::Inline));
                }
            }
        }

        // Pass 2: Write all new payloads + sector padding, then fsync data.
        let mut zero_pad = vec![0u8; self.sector_size];
        if !to_write.is_empty() {
            for (span, bytes) in to_write {
                let byte_offset = (span.offset as u64) * (self.sector_size as u64);
                self.file.seek(SeekFrom::Start(byte_offset))?;
                let len_bytes = (bytes.len() as u32).to_be_bytes();
                self.file.write_all(&len_bytes)?;
                self.file.write_all(bytes)?;
                let rem = (4 + bytes.len()) % self.sector_size;
                if rem != 0 {
                    let pad = self.sector_size - rem;
                    zero_pad.resize(pad, 0);
                    self.file.write_all(&zero_pad[..pad])?;
                }
            }
            self.file.sync_all()?;
        }

        // Pass 3: Commit header slots, mark old sectors pending erasure, then fsync headers.
        if !reserved.is_empty() {
            for (id, prev, next) in reserved {
                if let Some(prev_span) = prev {
                    self.release_sectors(prev_span);
                }
                self.headers[id] = match next {
                    Some(span) => pack_slot(span),
                    None => 0,
                };
                self.write_header_slot(id)?;
            }
            self.file.sync_all()?;
        }

        Ok(outcomes)
    }

    /// Zeroes all sectors pending erasure, aligns file size, truncates trailing free
    /// sectors from EOF, and syncs to disk.
    pub fn flush(&mut self) -> io::Result<()> {
        let len = self.file.metadata()?.len() as usize;
        if !len.is_multiple_of(self.sector_size) {
            let pad = self.sector_size - (len % self.sector_size);
            self.file.seek(SeekFrom::End(0))?;
            self.file.write_all(&vec![0u8; pad])?;
        }

        let runs = self.pending_erasure.set_runs();
        for run in runs {
            let byte_offset = (run.offset as u64) * (self.sector_size as u64);
            let byte_len = run.count * self.sector_size;
            self.file.seek(SeekFrom::Start(byte_offset))?;
            self.write_zeroes(byte_len)?;
            self.pending_erasure.clear_range(run.offset, run.count);
        }

        let expected_sectors = self.used_sectors.length().max(self.header_sectors);
        let expected_bytes = (expected_sectors as u64) * (self.sector_size as u64);
        let actual_bytes = self.file.metadata()?.len();
        if actual_bytes > expected_bytes {
            self.file.set_len(expected_bytes)?;
        }

        self.file.sync_all()
    }

    /// Invokes `f` for every present entry key in this region.
    pub fn for_each_key(&self, mut f: impl FnMut(K)) {
        for (id, &raw) in self.headers.iter().enumerate() {
            if raw != 0
                && let Some(key) = K::from_region_name_and_id(&self.region_key.name, id)
            {
                f(key);
            }
        }
    }

    fn find_free(&self, requested: usize) -> io::Result<SectorSpan> {
        let mut next = self.header_sectors;
        loop {
            let clear = self.used_sectors.next_clear_bit(next);
            let run_end = self.used_sectors.next_set_bit(clear);
            let run_len = match run_end {
                Some(used) => used - clear,
                None => usize::MAX,
            };
            if run_len >= requested {
                if clear > MAX_SECTOR_OFFSET {
                    return Err(io::Error::other(
                        "region file exceeded 24-bit sector offset limit",
                    ));
                }
                return Ok(SectorSpan {
                    offset: clear,
                    count: requested,
                });
            }
            next = run_end.unwrap();
        }
    }

    fn allocate_sectors(&mut self, span: SectorSpan) {
        self.used_sectors.set_range(span.offset, span.count);
        self.pending_erasure.clear_range(span.offset, span.count);
    }

    fn release_sectors(&mut self, span: SectorSpan) {
        self.used_sectors.clear_range(span.offset, span.count);
        self.pending_erasure.set_range(span.offset, span.count);
    }

    fn write_header_slot(&mut self, id: usize) -> io::Result<()> {
        self.file.seek(SeekFrom::Start((id * 4) as u64))?;
        self.file.write_all(&self.headers[id].to_be_bytes())
    }

    fn write_zeroes(&mut self, mut remaining: usize) -> io::Result<()> {
        const ZERO_BUF: [u8; 4096] = [0u8; 4096];
        while remaining > 0 {
            let chunk = remaining.min(ZERO_BUF.len());
            self.file.write_all(&ZERO_BUF[..chunk])?;
            remaining -= chunk;
        }
        Ok(())
    }
}

/// Manages a directory of [`ShadowPagingRegion`] files and `.ext` overflow directories
/// for either 2D columns (`region2d/`) or 3D cubes (`region3d/`).
pub struct SaveSection<K: RegionEntryKey> {
    directory: PathBuf,
    sector_size: usize,
    regions: HashMap<RegionKey, ShadowPagingRegion<K>>,
}

impl<K: RegionEntryKey> SaveSection<K> {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self::with_sector_size(directory, DEFAULT_SECTOR_SIZE)
    }

    pub fn with_sector_size(directory: impl Into<PathBuf>, sector_size: usize) -> Self {
        Self {
            directory: directory.into(),
            sector_size,
            regions: HashMap::new(),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn ext_dir(&self, region_key: &RegionKey) -> PathBuf {
        self.directory.join(format!("{}.ext", region_key.name))
    }

    fn ext_entry_path(&self, region_key: &RegionKey, id: usize) -> PathBuf {
        self.ext_dir(region_key).join(id.to_string())
    }

    fn get_or_open_region(
        &mut self,
        region_key: &RegionKey,
        create: bool,
    ) -> io::Result<Option<&mut ShadowPagingRegion<K>>> {
        if !self.regions.contains_key(region_key) {
            let path = self.directory.join(&region_key.name);
            if !create && !path.exists() {
                return Ok(None);
            }
            let region =
                ShadowPagingRegion::open(&self.directory, region_key.clone(), self.sector_size)?;
            self.regions.insert(region_key.clone(), region);
        }
        Ok(self.regions.get_mut(region_key))
    }

    /// Saves a batch of entries (`Some(bytes)` to write, `None` to delete), automatically
    /// spilling oversized entries to `<region_name>.ext/<entry_id>` and cleaning up old `.ext`
    /// files when an entry shrinks back inline or is deleted.
    pub fn save_batch<'a>(
        &mut self,
        entries: impl IntoIterator<Item = (K, Option<&'a [u8]>)>,
    ) -> io::Result<()> {
        let mut by_region: HashMap<RegionKey, Vec<(K, Option<&'a [u8]>)>> = HashMap::new();
        for (key, value) in entries {
            by_region.entry(key.region_key()).or_default().push((key, value));
        }

        for (region_key, batch) in by_region {
            let value_map: HashMap<K, Option<&'a [u8]>> = batch.iter().copied().collect();
            let outcomes = {
                let region = self
                    .get_or_open_region(&region_key, true)?
                    .expect("create=true always opens region");
                region.write_batch(batch)?
            };

            for (key, outcome) in outcomes {
                let id = key.entry_id();
                match outcome {
                    RegionWriteOutcome::Inline | RegionWriteOutcome::Deleted => {
                        let ext_path = self.ext_entry_path(&region_key, id);
                        if ext_path.exists() {
                            let _ = fs::remove_file(ext_path);
                        }
                    }
                    RegionWriteOutcome::TooLarge => {
                        let bytes = value_map[&key].expect("TooLarge always has Some payload");
                        let ext_dir = self.ext_dir(&region_key);
                        fs::create_dir_all(&ext_dir)?;
                        let ext_path = self.ext_entry_path(&region_key, id);
                        let mut ext_file = File::create(&ext_path)?;
                        ext_file.write_all(bytes)?;
                        ext_file.sync_all()?;

                        let region = self
                            .get_or_open_region(&region_key, true)?
                            .expect("region already open");
                        region.mark_external(key)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Loads an entry payload if present (checking `.ext` automatically for overflowed entries).
    pub fn load(&mut self, key: K) -> io::Result<Option<Vec<u8>>> {
        let region_key = key.region_key();
        let is_ext = {
            let Some(region) = self.get_or_open_region(&region_key, false)? else {
                return Ok(None);
            };
            if region.is_external(key) {
                true
            } else {
                return region.read_inline(key);
            }
        };
        if is_ext {
            let ext_path = self.ext_entry_path(&region_key, key.entry_id());
            if !ext_path.exists() {
                return Ok(None);
            }
            return Ok(Some(fs::read(ext_path)?));
        }
        Ok(None)
    }

    /// Flushes all open regions (zeroing erased sectors and truncating trailing free space).
    pub fn flush(&mut self) -> io::Result<()> {
        for region in self.regions.values_mut() {
            region.flush()?;
        }
        Ok(())
    }

    /// Flushes and closes all cached region file handles.
    pub fn close_all(&mut self) -> io::Result<()> {
        self.flush()?;
        self.regions.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_test_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "horizon-cubic-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_too_large_overflows_to_ext_region_and_recovers() {
        // Direct port of TestShadowPagingRegion.testWriteTooLargeOverflowsToExtRegion.
        let dir = temp_test_dir("shadow-2d");
        let mut save = SaveSection::<EntryLocation2D>::new(&dir);

        let loc0 = EntryLocation2D::new(0, 0);
        let loc1 = EntryLocation2D::new(0, 1);
        let loc2 = EntryLocation2D::new(0, 2);
        let region_key = loc0.region_key();
        assert_eq!(region_key, loc1.region_key());
        assert_eq!(region_key, loc2.region_key());

        let v10 = vec![0x11u8; 10];
        let v4096 = vec![0x22u8; 4096];
        save.save_batch([(loc0, Some(v10.as_slice())), (loc1, Some(v4096.as_slice()))])
            .unwrap();
        save.flush().unwrap();

        assert_eq!(save.load(loc0).unwrap(), Some(v10));
        assert_eq!(save.load(loc1).unwrap(), Some(v4096));
        assert!(dir.join(&region_key.name).is_file());
        assert!(!dir.join(format!("{}.ext", region_key.name)).exists());

        // Overflow loc1 to .ext (1 MiB) while keeping loc0 & loc2 inline.
        let v8193 = vec![0x33u8; 8193];
        let v1mib = vec![0x44u8; 1 << 20];
        let v1337 = vec![0x55u8; 1337];
        save.save_batch([
            (loc0, Some(v8193.as_slice())),
            (loc1, Some(v1mib.as_slice())),
            (loc2, Some(v1337.as_slice())),
        ])
        .unwrap();
        save.flush().unwrap();

        assert_eq!(save.load(loc0).unwrap(), Some(v8193));
        assert_eq!(save.load(loc1).unwrap(), Some(v1mib));
        assert_eq!(save.load(loc2).unwrap(), Some(v1337));
        let ext_dir = dir.join(format!("{}.ext", region_key.name));
        assert!(ext_dir.is_dir());
        assert!(!ext_dir.join(loc0.entry_id().to_string()).exists());
        assert!(ext_dir.join(loc1.entry_id().to_string()).is_file());
        assert!(!ext_dir.join(loc2.entry_id().to_string()).exists());

        // Delete loc0, shrink loc1 back inline, update loc2 -> .ext file for loc1 removed.
        let v69 = vec![0x66u8; 69];
        let v9001 = vec![0x77u8; 9001];
        save.save_batch([
            (loc0, None),
            (loc1, Some(v69.as_slice())),
            (loc2, Some(v9001.as_slice())),
        ])
        .unwrap();
        save.close_all().unwrap();

        // Reopen from disk to verify persistence and header integrity.
        let mut reopened = SaveSection::<EntryLocation2D>::new(&dir);
        assert_eq!(reopened.load(loc0).unwrap(), None);
        assert_eq!(reopened.load(loc1).unwrap(), Some(v69));
        assert_eq!(reopened.load(loc2).unwrap(), Some(v9001));
        assert!(!ext_dir.join(loc1.entry_id().to_string()).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn region3d_round_trip_at_negative_and_extreme_y() {
        let dir = temp_test_dir("shadow-3d");
        let c_neg = EntryLocation3D::new(-17, -62_500, -1);
        let c_pos = EntryLocation3D::new(3, 62_500, 15);
        assert_eq!(
            EntryLocation3D::from_region_name_and_id(&c_neg.region_key().name, c_neg.entry_id()),
            Some(c_neg)
        );
        assert_eq!(
            EntryLocation3D::from_region_name_and_id(&c_pos.region_key().name, c_pos.entry_id()),
            Some(c_pos)
        );

        {
            let mut save = SaveSection::<EntryLocation3D>::new(&dir);
            save.save_batch([
                (c_neg, Some(&b"deep-cube"[..])),
                (c_pos, Some(&b"sky-cube"[..])),
            ])
            .unwrap();
            save.close_all().unwrap();
        }

        let mut save = SaveSection::<EntryLocation3D>::new(&dir);
        assert_eq!(save.load(c_neg).unwrap().as_deref(), Some(&b"deep-cube"[..]));
        assert_eq!(save.load(c_pos).unwrap().as_deref(), Some(&b"sky-cube"[..]));
        let _ = fs::remove_dir_all(&dir);
    }
}
