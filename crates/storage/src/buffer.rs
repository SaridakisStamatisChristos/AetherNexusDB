use crate::{Error, PageId, Result, MAX_PAYLOAD};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
pub trait Backend: Send {
    fn load(&mut self, id: PageId) -> Result<Vec<u8>>;
    fn before_flush(&mut self, lsn: u64) -> Result<()>;
    fn store(&mut self, id: PageId, data: &[u8]) -> Result<()>;
}
struct Frame { data: Vec<u8>, pins: usize, dirty: Option<u64>, age: u64 }
/// `evictable` holds exactly the unpinned frames, keyed by last-use tick (unique, because every
/// pin takes a new tick), so the least recently used victim is its first entry: O(log n), not a
/// scan of every frame.
struct State<B> { backend: B, frames: HashMap<PageId, Frame>, evictable: BTreeMap<u64, PageId>, capacity: usize, clock: u64, hits: u64, misses: u64, evictions: u64 }
/// Measured pool state. `resident_bytes` is the sum of resident page payload lengths; it
/// excludes map overhead and allocator slack and is not process RSS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStats { pub hits: u64, pub misses: u64, pub evictions: u64, pub capacity: usize, pub resident_pages: usize, pub pinned_pages: usize, pub resident_bytes: usize }
impl PoolStats {
    /// hits / (hits + misses); `None` before the first access.
    pub fn hit_rate(&self) -> Option<f64> {
        let total = self.hits + self.misses;
        if total == 0 { None } else { Some(self.hits as f64 / total as f64) }
    }
}
pub struct Pool<B>(Arc<Mutex<State<B>>>);
impl<B> Clone for Pool<B> { fn clone(&self) -> Self { Self(self.0.clone()) } }
pub struct Guard<B> { pool: Pool<B>, id: PageId }
impl<B: Backend> Pool<B> {
    pub fn new(backend: B, capacity: usize) -> Result<Self> {
        if capacity == 0 { return Err(Error::Bounds); }
        Ok(Self(Arc::new(Mutex::new(State { backend, frames: HashMap::new(), evictable: BTreeMap::new(), capacity, clock: 0, hits: 0, misses: 0, evictions: 0 }))))
    }
    pub fn pin(&self, id: PageId) -> Result<Guard<B>> {
        let mut s = self.0.lock().map_err(|_| Error::Corrupt)?;
        s.clock = s.clock.checked_add(1).ok_or(Error::Bounds)?;
        let age = s.clock;
        if let Some(f) = s.frames.get_mut(&id) {
            let was_unpinned = f.pins == 0;
            let old_age = f.age;
            f.pins = f.pins.checked_add(1).ok_or(Error::Bounds)?;
            f.age = age;
            if was_unpinned { s.evictable.remove(&old_age); }
            s.hits = s.hits.saturating_add(1);
        } else {
            s.misses = s.misses.saturating_add(1);
            if s.frames.len() == s.capacity {
                let (victim_age, victim) = match s.evictable.iter().next() { Some((a, v)) => (*a, *v), None => return Err(Error::Bounds) };
                Self::flush_locked(&mut s, victim)?;
                s.evictable.remove(&victim_age);
                s.frames.remove(&victim);
                s.evictions = s.evictions.saturating_add(1);
            }
            let data = s.backend.load(id)?;
            if data.len() > MAX_PAYLOAD { return Err(Error::Corrupt); }
            s.frames.insert(id, Frame { data, pins: 1, dirty: None, age });
        }
        Ok(Guard { pool: self.clone(), id })
    }
    fn flush_locked(s: &mut State<B>, id: PageId) -> Result<()> {
        let f = s.frames.get(&id).ok_or(Error::Bounds)?;
        if let Some(lsn) = f.dirty {
            let data = f.data.clone();
            s.backend.before_flush(lsn)?;
            s.backend.store(id, &data)?;
            s.frames.get_mut(&id).unwrap().dirty = None;
        }
        Ok(())
    }
    pub fn flush(&self) -> Result<()> {
        let mut s = self.0.lock().map_err(|_| Error::Corrupt)?;
        let ids: Vec<_> = s.frames.keys().copied().collect();
        for id in ids { Self::flush_locked(&mut s, id)?; }
        Ok(())
    }
    pub fn stats(&self) -> Result<(u64,u64,usize)> {
        let s = self.0.lock().map_err(|_| Error::Corrupt)?;
        Ok((s.hits,s.misses,s.frames.len()))
    }
    /// Full measurement snapshot, taken under one lock so the numbers are mutually consistent.
    pub fn measure(&self) -> Result<PoolStats> {
        let s = self.0.lock().map_err(|_| Error::Corrupt)?;
        Ok(PoolStats {
            hits: s.hits, misses: s.misses, evictions: s.evictions, capacity: s.capacity,
            resident_pages: s.frames.len(),
            pinned_pages: s.frames.values().filter(|f| f.pins > 0).count(),
            resident_bytes: s.frames.values().map(|f| f.data.len()).sum(),
        })
    }
    pub fn is_resident(&self, id: PageId) -> Result<bool> {
        Ok(self.0.lock().map_err(|_| Error::Corrupt)?.frames.contains_key(&id))
    }
}
impl<B> Guard<B> {
    pub fn read(&self) -> Result<Vec<u8>> {
        let s = self.pool.0.lock().map_err(|_| Error::Corrupt)?;
        Ok(s.frames.get(&self.id).ok_or(Error::Corrupt)?.data.clone())
    }
    pub fn modify(&self, lsn: u64, edit: impl FnOnce(&mut Vec<u8>)) -> Result<()> {
        let mut s = self.pool.0.lock().map_err(|_| Error::Corrupt)?;
        let f = s.frames.get_mut(&self.id).ok_or(Error::Corrupt)?;
        let mut data = f.data.clone();
        edit(&mut data);
        if data.len() > MAX_PAYLOAD { return Err(Error::Bounds); }
        f.data = data;
        f.dirty = Some(f.dirty.unwrap_or(0).max(lsn));
        Ok(())
    }
}
impl<B> Drop for Guard<B> {
    fn drop(&mut self) {
        if let Ok(mut s) = self.pool.0.lock() {
            let mut now_evictable = None;
            if let Some(f) = s.frames.get_mut(&self.id) {
                f.pins -= 1;
                if f.pins == 0 { now_evictable = Some(f.age); }
            }
            if let Some(age) = now_evictable { s.evictable.insert(age, self.id); }
        }
    }
}
pub struct Allocator { generations: Vec<u32>, free: BTreeSet<u64>, limit: u64 }
impl Allocator {
    pub fn new(limit: u64) -> Self { Self { generations: Vec::new(), free: BTreeSet::new(), limit } }
    pub fn allocate(&mut self) -> Result<PageId> {
        if let Some(slot) = self.free.pop_first() {
            return Ok(PageId { slot, generation: self.generations[slot as usize] });
        }
        let slot = self.generations.len() as u64;
        if slot >= self.limit { return Err(Error::Bounds); }
        self.generations.push(1);
        Ok(PageId { slot, generation: 1 })
    }
    pub fn release(&mut self, id: PageId) -> Result<()> {
        let i = usize::try_from(id.slot).map_err(|_| Error::Bounds)?;
        let g = self.generations.get_mut(i).ok_or(Error::Bounds)?;
        if *g != id.generation || self.free.contains(&id.slot) { return Err(Error::Bounds); }
        *g = g.checked_add(1).ok_or(Error::Bounds)?;
        self.free.insert(id.slot);
        Ok(())
    }
}
