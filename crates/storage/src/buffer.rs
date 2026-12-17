use crate::{Error, PageId, Result, MAX_PAYLOAD};
use std::collections::{HashMap, BTreeSet};
use std::sync::{Arc, Mutex};
pub trait Backend: Send {
    fn load(&mut self, id: PageId) -> Result<Vec<u8>>;
    fn before_flush(&mut self, lsn: u64) -> Result<()>;
    fn store(&mut self, id: PageId, data: &[u8]) -> Result<()>;
}
struct Frame { data: Vec<u8>, pins: usize, dirty: Option<u64>, age: u64 }
struct State<B> { backend: B, frames: HashMap<PageId, Frame>, capacity: usize, clock: u64, hits: u64, misses: u64 }
pub struct Pool<B>(Arc<Mutex<State<B>>>);
impl<B> Clone for Pool<B> { fn clone(&self) -> Self { Self(self.0.clone()) } }
pub struct Guard<B> { pool: Pool<B>, id: PageId }
impl<B: Backend> Pool<B> {
    pub fn new(backend: B, capacity: usize) -> Result<Self> {
        if capacity == 0 { return Err(Error::Bounds); }
        Ok(Self(Arc::new(Mutex::new(State { backend, frames: HashMap::new(), capacity, clock: 0, hits: 0, misses: 0 }))))
    }
    pub fn pin(&self, id: PageId) -> Result<Guard<B>> {
        let mut s = self.0.lock().map_err(|_| Error::Corrupt)?;
        s.clock = s.clock.checked_add(1).ok_or(Error::Bounds)?;
        let age = s.clock;
        if let Some(f) = s.frames.get_mut(&id) {
            f.pins = f.pins.checked_add(1).ok_or(Error::Bounds)?;
            f.age = age;
            s.hits = s.hits.saturating_add(1);
        } else {
            s.misses = s.misses.saturating_add(1);
            if s.frames.len() == s.capacity {
                let victim = s.frames.iter().filter(|(_, f)| f.pins == 0).min_by_key(|(_, f)| f.age).map(|(id, _)| *id).ok_or(Error::Bounds)?;
                Self::flush_locked(&mut s, victim)?;
                s.frames.remove(&victim);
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
            if let Some(f) = s.frames.get_mut(&self.id) { f.pins -= 1; }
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
