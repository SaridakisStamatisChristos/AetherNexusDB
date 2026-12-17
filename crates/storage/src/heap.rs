use crate::{decode, Error, PageFile, PageId, Result, MAX_PAYLOAD};
use std::fs::File;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct RecordId(pub u64);
pub struct Heap { pages: PageFile, next: u64, failed: bool }
impl Heap {
    pub fn open(file: File, max_pages: u64) -> Result<Self> {
        let mut pages = PageFile::new(file, max_pages)?;
        let next = pages.scan()?;
        for slot in 0..next {
            let p = pages.read(slot)?;
            let (id, data) = decode(&p)?;
            if id.generation != 1 || !matches!(data, [1, ..] | [0]) { return Err(Error::Corrupt); }
        }
        Ok(Self { pages, next, failed: false })
    }
    fn check(&self) -> Result<()> { if self.failed { Err(Error::Corrupt) } else { Ok(()) } }
    fn put(&mut self, id: RecordId, data: &[u8]) -> Result<()> {
        self.check()?;
        if let Err(e) = self.pages.write(PageId { slot: id.0, generation: 1 }, data) {
            self.failed = true;
            return Err(e);
        }
        Ok(())
    }
    fn live(data: &[u8]) -> Result<Vec<u8>> {
        if data.len() >= MAX_PAYLOAD { return Err(Error::Bounds); }
        let mut p = Vec::with_capacity(data.len()+1);
        p.push(1); p.extend_from_slice(data); Ok(p)
    }
    pub fn insert(&mut self, data: &[u8]) -> Result<RecordId> {
        let p = Self::live(data)?;
        let id = RecordId(self.next);
        let next = self.next.checked_add(1).ok_or(Error::Bounds)?;
        self.put(id, &p)?;
        self.next = next;
        Ok(id)
    }
    pub fn get(&mut self, id: RecordId) -> Result<Option<Vec<u8>>> {
        self.check()?;
        if id.0 >= self.next { return Ok(None); }
        let p = self.pages.read(id.0)?;
        let (page, data) = decode(&p)?;
        if page.generation != 1 { return Err(Error::Corrupt); }
        match data { [0] => Ok(None), [1, rest @ ..] => Ok(Some(rest.to_vec())), _ => Err(Error::Corrupt) }
    }
    pub fn update(&mut self, id: RecordId, data: &[u8]) -> Result<bool> {
        let p = Self::live(data)?;
        if self.get(id)?.is_none() { return Ok(false); }
        self.put(id, &p)?; Ok(true)
    }
    pub fn delete(&mut self, id: RecordId) -> Result<bool> {
        if self.get(id)?.is_none() { return Ok(false); }
        self.put(id, &[0])?; Ok(true)
    }
    pub fn sync(&mut self) -> Result<()> {
        self.check()?;
        if let Err(e) = self.pages.sync() { self.failed = true; return Err(e); }
        Ok(())
    }
}
