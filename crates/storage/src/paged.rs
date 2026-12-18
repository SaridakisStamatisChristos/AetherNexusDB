//! Page-backed durable store.
//!
//! Committed rows live on checksummed pages reached through the bounded buffer pool.
//! Invariants:
//! - WAL-before-data: a dirty page reaches disk only after the WAL frame that produced it is
//!   synced (`Backend::before_flush` rejects any page whose LSN exceeds the durable LSN).
//! - Every WAL entry carries the complete payload of the slot it writes, so redo is a plain,
//!   idempotent page overwrite and repairs any page torn after the last checkpoint.
//! - A checkpoint syncs all pages before rotating the WAL; pages untouched since then are never
//!   rewritten without a newer WAL entry, so a damaged page with no covering entry is reported
//!   as corruption, never silently dropped.
//! - The manifest names the authoritative WAL file and its base sequence; it is replaced only by
//!   synced temporary file + rename + directory sync. Unreferenced WAL files are disposable.
//!
//! Memory: page contents are bounded by the pool capacity. The record-id -> slot map and free
//! set are still held in memory (16 bytes per live record) and rebuilt by a page scan at open.
use crate::buffer::{self, Pool};
use crate::heap::RecordId;
use crate::transaction::Record;
use crate::wal::Wal;
use crate::{checksum, decode, encode, Error, PageId, Result, MAX_PAYLOAD, PAGE_SIZE};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub use crate::durable::Mutation;

/// Upper bound on page slots; bounds file growth and decoded slot numbers.
pub const MAX_PAGES: u64 = 1 << 32;
pub const MAX_KEY: usize = 512;
const LIVE: u8 = 1;
const RECORD_HEADER: usize = 1 + 8 + 4 + 4;
const GENERATION: u32 = 1;

/// True when `r` can be stored: key within `MAX_KEY` and header + key + value within one page.
pub fn record_fits(r: &Record) -> bool {
    r.key.len() <= MAX_KEY && RECORD_HEADER + r.key.len() + r.value.len() <= MAX_PAYLOAD
}

fn page(slot: u64) -> PageId {
    PageId {
        slot,
        generation: GENERATION,
    }
}

// ---------- record payloads ----------

fn encode_record(id: RecordId, r: &Record) -> Result<Vec<u8>> {
    if r.key.len() > MAX_KEY || RECORD_HEADER + r.key.len() + r.value.len() > MAX_PAYLOAD {
        return Err(Error::Bounds);
    }
    let mut p = Vec::with_capacity(RECORD_HEADER + r.key.len() + r.value.len());
    p.push(LIVE);
    p.extend_from_slice(&id.0.to_le_bytes());
    p.extend_from_slice(&(r.key.len() as u32).to_le_bytes());
    p.extend_from_slice(&(r.value.len() as u32).to_le_bytes());
    p.extend_from_slice(&r.key);
    p.extend_from_slice(&r.value);
    Ok(p)
}

/// `None` for a free slot (empty payload); errors on anything malformed.
fn decode_record(p: &[u8]) -> Result<Option<(RecordId, Record)>> {
    if p.is_empty() {
        return Ok(None);
    }
    if p.len() < RECORD_HEADER || p[0] != LIVE {
        return Err(Error::Corrupt);
    }
    let id = RecordId(u64::from_le_bytes(p[1..9].try_into().unwrap()));
    let k = u32::from_le_bytes(p[9..13].try_into().unwrap()) as usize;
    let v = u32::from_le_bytes(p[13..17].try_into().unwrap()) as usize;
    if k > MAX_KEY || p.len() != RECORD_HEADER + k + v {
        return Err(Error::Corrupt);
    }
    let key = p[RECORD_HEADER..RECORD_HEADER + k].to_vec();
    let value = p[RECORD_HEADER + k..].to_vec();
    Ok(Some((id, Record { key, value })))
}

// ---------- WAL batch: sequence of (slot u64, len u32, payload) ----------

fn encode_batch(entries: &[(u64, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    for (slot, payload) in entries {
        b.extend_from_slice(&slot.to_le_bytes());
        b.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        b.extend_from_slice(payload);
        if b.len() > crate::wal::MAX_BATCH {
            return Err(Error::Bounds);
        }
    }
    Ok(b)
}

fn decode_batch(mut b: &[u8]) -> Result<Vec<(u64, Vec<u8>)>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        if b.len() < 12 {
            return Err(Error::Corrupt);
        }
        let slot = u64::from_le_bytes(b[..8].try_into().unwrap());
        let n = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        b = &b[12..];
        if slot >= MAX_PAGES || n > MAX_PAYLOAD || b.len() < n {
            return Err(Error::Corrupt);
        }
        // Validate payload shape before it can reach a page.
        decode_record(&b[..n])?;
        out.push((slot, b[..n].to_vec()));
        b = &b[n..];
    }
    Ok(out)
}

// ---------- page file ----------

enum Slot {
    Free,
    Data(Vec<u8>),
    Damaged,
}

struct Disk {
    file: File,
    pages: u64,
}

impl Disk {
    fn open(file: File) -> Result<Self> {
        let len = file.metadata()?.len();
        let pages = len.div_ceil(PAGE_SIZE as u64);
        if pages > MAX_PAGES {
            return Err(Error::Corrupt);
        }
        // A torn extension leaves a partial final page; zero-fill it so it reads as damaged
        // (or free) and can be repaired by redo.
        if len % PAGE_SIZE as u64 != 0 {
            file.set_len(pages * PAGE_SIZE as u64)?;
        }
        Ok(Self { file, pages })
    }
    fn read(&mut self, slot: u64) -> Result<Slot> {
        if slot >= MAX_PAGES {
            return Err(Error::Bounds);
        }
        if slot >= self.pages {
            return Ok(Slot::Free);
        }
        let mut p = [0u8; PAGE_SIZE];
        self.file.seek(SeekFrom::Start(slot * PAGE_SIZE as u64))?;
        self.file.read_exact(&mut p)?;
        if p.iter().all(|&b| b == 0) {
            return Ok(Slot::Free);
        }
        match decode(&p) {
            Ok((id, data)) if id == page(slot) => Ok(Slot::Data(data.to_vec())),
            _ => Ok(Slot::Damaged),
        }
    }
    fn write(&mut self, slot: u64, payload: &[u8]) -> Result<()> {
        if slot >= MAX_PAGES {
            return Err(Error::Bounds);
        }
        let image = encode(page(slot), payload)?;
        if slot >= self.pages {
            self.file.set_len((slot + 1) * PAGE_SIZE as u64)?;
            self.pages = slot + 1;
        }
        self.file.seek(SeekFrom::Start(slot * PAGE_SIZE as u64))?;
        self.file.write_all(&image)?;
        Ok(())
    }
    fn sync(&self) -> Result<()> {
        self.file.sync_all()?;
        Ok(())
    }
}

struct Backend {
    disk: Arc<Mutex<Disk>>,
    durable: Arc<AtomicU64>,
}

impl buffer::Backend for Backend {
    fn load(&mut self, id: PageId) -> Result<Vec<u8>> {
        if id.generation != GENERATION {
            return Err(Error::Bounds);
        }
        match self
            .disk
            .lock()
            .map_err(|_| Error::Corrupt)?
            .read(id.slot)?
        {
            Slot::Free => Ok(Vec::new()),
            Slot::Data(d) => Ok(d),
            Slot::Damaged => Err(Error::Corrupt),
        }
    }
    fn before_flush(&mut self, lsn: u64) -> Result<()> {
        // WAL-before-data.
        if lsn > self.durable.load(Ordering::Acquire) {
            return Err(Error::Corrupt);
        }
        Ok(())
    }
    fn store(&mut self, id: PageId, data: &[u8]) -> Result<()> {
        self.disk
            .lock()
            .map_err(|_| Error::Corrupt)?
            .write(id.slot, data)
    }
}

// ---------- manifest and directory ----------

const MANIFEST: &str = "MANIFEST";
const MANIFEST_TMP: &str = "MANIFEST.pending";
const PAGES: &str = "pages";

fn wal_path(dir: &Path, n: u64) -> PathBuf {
    dir.join(format!("wal-{n:020}"))
}

use crate::platform::{replace_durably, sync_dir};

fn read_manifest(dir: &Path) -> Result<Option<(u64, u64)>> {
    let p = dir.join(MANIFEST);
    if !p.exists() {
        return Ok(None);
    }
    let b = fs::read(p)?;
    if b.len() != 24
        || &b[..4] != b"NXM1"
        || checksum(&b[..20]) != u32::from_le_bytes(b[20..].try_into().unwrap())
    {
        return Err(Error::Corrupt);
    }
    let wal = u64::from_le_bytes(b[4..12].try_into().unwrap());
    let base = u64::from_le_bytes(b[12..20].try_into().unwrap());
    Ok(Some((wal, base)))
}

fn write_manifest(dir: &Path, wal: u64, base: u64) -> Result<()> {
    let mut b = b"NXM1".to_vec();
    b.extend_from_slice(&wal.to_le_bytes());
    b.extend_from_slice(&base.to_le_bytes());
    let c = checksum(&b);
    b.extend_from_slice(&c.to_le_bytes());
    let tmp = dir.join(MANIFEST_TMP);
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(&b)?;
    f.sync_all()?;
    drop(f);
    replace_durably(&tmp, &dir.join(MANIFEST))
}

fn open_rw(p: &Path) -> Result<File> {
    Ok(OpenOptions::new().read(true).write(true).open(p)?)
}

/// Remove WAL files other than the authoritative one. Only names this module creates are touched.
fn remove_unreferenced_wals(dir: &Path, keep: u64) -> Result<()> {
    let mut removed = false;
    for e in fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name();
        let name = name.to_string_lossy();
        if let Some(s) = name.strip_prefix("wal-") {
            if let Ok(n) = s.parse::<u64>() {
                if n != keep && s == format!("{n:020}") {
                    fs::remove_file(e.path())?;
                    removed = true;
                }
            }
        }
    }
    if removed {
        sync_dir(dir)?;
    }
    Ok(())
}

// ---------- store ----------

pub struct Options {
    /// Buffer-pool capacity in pages (bounds resident page memory).
    pub pool_pages: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self { pool_pages: 1024 }
    }
}

struct Inner {
    wal: Wal,
    wal_no: u64,
    pool: Pool<Backend>,
    disk: Arc<Mutex<Disk>>,
    durable: Arc<AtomicU64>,
    map: BTreeMap<RecordId, u64>,
    free: BTreeSet<u64>,
    next_slot: u64,
    failed: bool,
}

pub struct PagedStore {
    dir: PathBuf,
    inner: Mutex<Inner>,
    _owner: File,
}

/// What recovery did at open; returned so nothing is repaired silently.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecoveryReport {
    pub wal_frames_replayed: u64,
    pub pages_rewritten: u64,
    pub live_records: u64,
}

impl PagedStore {
    pub fn open(dir: &Path, opts: Options) -> Result<(Self, RecoveryReport)> {
        fs::create_dir_all(dir)?;
        let owner = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("owner.oslock"))?;
        owner
            .try_lock()
            .map_err(|e| Error::Io(std::io::Error::other(e)))?;

        let tmp = dir.join(MANIFEST_TMP);
        if tmp.exists() {
            fs::remove_file(&tmp)?;
        }
        let (wal_no, base) = match read_manifest(dir)? {
            Some(m) => m,
            None => {
                // Initialization is only allowed over an empty or interrupted-empty directory.
                let pages = dir.join(PAGES);
                if pages.exists() && fs::metadata(&pages)?.len() != 0 {
                    return Err(Error::Corrupt);
                }
                let w = wal_path(dir, 0);
                if w.exists() && fs::metadata(&w)?.len() != 0 {
                    return Err(Error::Corrupt);
                }
                OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&pages)?
                    .sync_all()?;
                OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&w)?
                    .sync_all()?;
                sync_dir(dir)?;
                write_manifest(dir, 0, 0)?;
                (0, 0)
            }
        };
        remove_unreferenced_wals(dir, wal_no)?;

        let mut disk = Disk::open(open_rw(&dir.join(PAGES))?)?;
        let mut report = RecoveryReport::default();
        // Redo: overwrite every slot named since the checkpoint, in log order.
        let mut redo_err = None;
        let wal = Wal::open_at(open_rw(&wal_path(dir, wal_no))?, base, |_, b| {
            report.wal_frames_replayed += 1;
            for (slot, payload) in decode_batch(b)? {
                if let Err(e) = disk.write(slot, &payload) {
                    redo_err = Some(e);
                    return Err(Error::Corrupt);
                }
                report.pages_rewritten += 1;
            }
            Ok(())
        });
        if let Some(e) = redo_err {
            return Err(e);
        }
        let wal = wal?;
        disk.sync()?;

        // Scan: rebuild id -> slot map and free set; any damaged page here was not covered by redo.
        let mut map = BTreeMap::new();
        let mut free = BTreeSet::new();
        for slot in 0..disk.pages {
            match disk.read(slot)? {
                Slot::Free => {
                    free.insert(slot);
                }
                Slot::Damaged => return Err(Error::Corrupt),
                Slot::Data(d) => match decode_record(&d)? {
                    None => {
                        free.insert(slot);
                    }
                    Some((id, _)) => {
                        if map.insert(id, slot).is_some() {
                            return Err(Error::Corrupt);
                        }
                    }
                },
            }
        }
        report.live_records = map.len() as u64;
        let next_slot = disk.pages;
        let durable = Arc::new(AtomicU64::new(wal.last_sequence()));
        let disk = Arc::new(Mutex::new(disk));
        let pool = Pool::new(
            Backend {
                disk: disk.clone(),
                durable: durable.clone(),
            },
            opts.pool_pages,
        )?;
        let inner = Inner {
            wal,
            wal_no,
            pool,
            disk,
            durable,
            map,
            free,
            next_slot,
            failed: false,
        };
        Ok((
            Self {
                dir: dir.to_owned(),
                inner: Mutex::new(inner),
                _owner: owner,
            },
            report,
        ))
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>> {
        let s = self.inner.lock().map_err(|_| Error::Corrupt)?;
        if s.failed {
            return Err(Error::Corrupt);
        }
        Ok(s)
    }

    /// Atomically and durably apply a batch. Returns the WAL sequence that made it durable.
    /// An error after the WAL sync leaves the store failed; reopening recovers the batch.
    pub fn commit(&self, changes: Vec<Mutation>) -> Result<u64> {
        let mut s = self.lock()?;
        // Plan slot assignments against a local overlay; nothing is mutated until the WAL sync.
        let mut overlay: BTreeMap<RecordId, Option<u64>> = BTreeMap::new();
        let mut taken: Vec<u64> = Vec::new();
        let mut released: Vec<u64> = Vec::new();
        let mut next_slot = s.next_slot;
        let mut free_iter = s.free.iter().copied();
        let mut entries: Vec<(u64, Vec<u8>)> = Vec::new();
        for c in &changes {
            match c {
                Mutation::Put(id, r) => {
                    let current = match overlay.get(id) {
                        Some(x) => *x,
                        None => s.map.get(id).copied(),
                    };
                    let slot = match current {
                        Some(slot) => slot,
                        None => {
                            let slot = match free_iter.next() {
                                Some(slot) => slot,
                                None => {
                                    let slot = next_slot;
                                    if slot >= MAX_PAGES {
                                        return Err(Error::Bounds);
                                    }
                                    next_slot += 1;
                                    slot
                                }
                            };
                            taken.push(slot);
                            slot
                        }
                    };
                    overlay.insert(*id, Some(slot));
                    entries.push((slot, encode_record(*id, r)?));
                }
                Mutation::Delete(id) => {
                    let current = match overlay.get(id) {
                        Some(x) => *x,
                        None => s.map.get(id).copied(),
                    };
                    if let Some(slot) = current {
                        overlay.insert(*id, None);
                        released.push(slot);
                        entries.push((slot, Vec::new()));
                    }
                }
            }
        }
        if entries.is_empty() {
            return Ok(s.wal.last_sequence());
        }
        let batch = encode_batch(&entries)?;
        let lsn = match s.wal.append(&batch) {
            Ok(lsn) => lsn,
            Err(e) => {
                s.failed = true;
                return Err(e);
            }
        };
        s.durable.store(lsn, Ordering::Release);
        // Publish to pages (through the pool) only after the WAL frame is durable.
        for (slot, payload) in entries {
            let r = s
                .pool
                .pin(page(slot))
                .and_then(|g| g.modify(lsn, |d| *d = payload));
            if let Err(e) = r {
                s.failed = true;
                return Err(e);
            }
        }
        for slot in &taken {
            s.free.remove(slot);
        }
        for slot in released {
            s.free.insert(slot);
        }
        s.next_slot = next_slot;
        for (id, slot) in overlay {
            match slot {
                Some(slot) => s.map.insert(id, slot),
                None => s.map.remove(&id),
            };
        }
        Ok(lsn)
    }

    pub fn get(&self, id: RecordId) -> Result<Option<Record>> {
        let s = self.lock()?;
        let Some(&slot) = s.map.get(&id) else {
            return Ok(None);
        };
        let data = s.pool.pin(page(slot))?.read()?;
        match decode_record(&data)? {
            Some((found, r)) if found == id => Ok(Some(r)),
            _ => Err(Error::Corrupt),
        }
    }

    /// All live records in id order (reads through the pool).
    pub fn records(&self) -> Result<Vec<(RecordId, Record)>> {
        let ids: Vec<RecordId> = self.lock()?.map.keys().copied().collect();
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(r) = self.get(id)? {
                out.push((id, r));
            }
        }
        Ok(out)
    }

    pub fn last_sequence(&self) -> Result<u64> {
        Ok(self.lock()?.wal.last_sequence())
    }

    /// Write back dirty pages and sync the page file without rotating the WAL.
    pub fn flush_pages(&self) -> Result<()> {
        let s = self.lock()?;
        s.pool.flush()?;
        let r = s.disk.lock().map_err(|_| Error::Corrupt)?.sync();
        r
    }

    pub fn checkpoint(&self) -> Result<()> {
        self.checkpoint_observed(|_| {})
    }

    /// Flush and sync pages, then rotate to a fresh WAL named by a durably published manifest.
    /// Observer stages: pages-synced, wal-created, manifest-published, old-wal-removed.
    /// The observer must not reenter the store.
    pub fn checkpoint_observed(&self, mut observe: impl FnMut(&str)) -> Result<()> {
        let mut s = self.lock()?;
        s.failed = true;
        s.pool.flush()?;
        s.disk.lock().map_err(|_| Error::Corrupt)?.sync()?;
        observe("pages-synced");
        let n = s.wal_no.checked_add(1).ok_or(Error::Bounds)?;
        let base = s.wal.last_sequence();
        let p = wal_path(&self.dir, n);
        if p.exists() {
            fs::remove_file(&p)?;
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&p)?
            .sync_all()?;
        sync_dir(&self.dir)?;
        observe("wal-created");
        write_manifest(&self.dir, n, base)?;
        observe("manifest-published");
        let wal = Wal::open_at(open_rw(&p)?, base, |_, _| Err(Error::Corrupt))?;
        let old = wal_path(&self.dir, s.wal_no);
        s.wal = wal;
        s.wal_no = n;
        fs::remove_file(old)?;
        sync_dir(&self.dir)?;
        observe("old-wal-removed");
        s.failed = false;
        Ok(())
    }

    /// (hits, misses, resident pages) of the buffer pool.
    pub fn pool_stats(&self) -> Result<(u64, u64, usize)> {
        self.lock()?.pool.stats()
    }

    /// Full buffer-pool measurement (hits, misses, evictions, resident pages and payload bytes).
    pub fn pool_measure(&self) -> Result<buffer::PoolStats> {
        self.lock()?.pool.measure()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Backend as _;

    #[test]
    fn wal_before_data_is_enforced() {
        let path = std::env::temp_dir().join(format!("nexus-paged-wbd-{}", std::process::id()));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        let mut b = Backend {
            disk: Arc::new(Mutex::new(Disk::open(file).unwrap())),
            durable: Arc::new(AtomicU64::new(5)),
        };
        assert!(b.before_flush(5).is_ok());
        assert!(b.before_flush(6).is_err());
        drop(b);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn record_and_batch_codecs_reject_malformed_input() {
        let r = Record {
            key: vec![1; MAX_KEY],
            value: vec![2; MAX_PAYLOAD - RECORD_HEADER - MAX_KEY],
        };
        let p = encode_record(RecordId(7), &r).unwrap();
        assert_eq!(decode_record(&p).unwrap(), Some((RecordId(7), r.clone())));
        let too_big = Record {
            key: vec![],
            value: vec![0; MAX_PAYLOAD],
        };
        assert!(encode_record(RecordId(1), &too_big).is_err());
        assert!(encode_record(
            RecordId(1),
            &Record {
                key: vec![0; MAX_KEY + 1],
                value: vec![]
            }
        )
        .is_err());
        for cut in 1..p.len() {
            assert!(decode_record(&p[..cut]).is_err());
        }
        let b = encode_batch(&[(3, p.clone()), (4, Vec::new())]).unwrap();
        assert_eq!(decode_batch(&b).unwrap().len(), 2);
        for cut in 1..b.len() {
            if cut == 12 + p.len() {
                continue; // a whole-entry prefix is itself a valid batch
            }
            assert!(decode_batch(&b[..cut]).is_err(), "cut {cut}");
        }
        let mut bad = b.clone();
        bad[..8].copy_from_slice(&MAX_PAGES.to_le_bytes());
        assert!(decode_batch(&bad).is_err());
    }
}
