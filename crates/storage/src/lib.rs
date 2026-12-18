pub mod paged;
pub mod paged_txn;
pub mod platform;
pub mod recovered;
pub mod generation;
pub mod wal;
pub mod durable;
pub mod mvcc;
pub mod transaction;
pub mod packed;
pub mod index;
pub mod buffer;
pub mod heap;
use std::io::{self, Read, Write, Seek, SeekFrom};
use std::fs::File;
pub const PAGE_SIZE: usize = 4096;
pub const MAX_PAYLOAD: usize = PAGE_SIZE - 24;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageId { pub slot: u64, pub generation: u32 }
#[derive(Debug)]
pub enum Error { Io(io::Error), Corrupt, Bounds }
impl From<io::Error> for Error { fn from(e: io::Error) -> Self { Self::Io(e) } }
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;
fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes { crc ^= u32::from(b); for _ in 0..8 { crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1)); } }
    !crc
}
pub fn encode(id: PageId, payload: &[u8]) -> Result<[u8; PAGE_SIZE]> {
    if payload.len() > MAX_PAYLOAD || id.generation == 0 { return Err(Error::Bounds); }
    let mut p = [0; PAGE_SIZE];
    p[..4].copy_from_slice(b"NX01");
    p[4..12].copy_from_slice(&id.slot.to_le_bytes());
    p[12..16].copy_from_slice(&id.generation.to_le_bytes());
    p[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    p[20..20+payload.len()].copy_from_slice(payload);
    let crc = checksum(&p[..PAGE_SIZE-4]);
    p[PAGE_SIZE-4..].copy_from_slice(&crc.to_le_bytes());
    Ok(p)
}
pub fn decode(p: &[u8]) -> Result<(PageId, &[u8])> {
    if p.len() != PAGE_SIZE || &p[..4] != b"NX01" { return Err(Error::Corrupt); }
    let u32at = |i| u32::from_le_bytes(p[i..i+4].try_into().unwrap());
    let id = PageId { slot: u64::from_le_bytes(p[4..12].try_into().unwrap()), generation: u32at(12) };
    let n = u32at(16) as usize;
    if n > MAX_PAYLOAD || id.generation == 0 || checksum(&p[..PAGE_SIZE-4]) != u32at(PAGE_SIZE-4) || p[20+n..PAGE_SIZE-4].iter().any(|&b| b != 0) { return Err(Error::Corrupt); }
    Ok((id, &p[20..20+n]))
}
pub struct PageFile { file: File, max_pages: u64 }
impl PageFile {
    pub fn new(file: File, max_pages: u64) -> Result<Self> {
        let len = file.metadata()?.len();
        if len % PAGE_SIZE as u64 != 0 || len / PAGE_SIZE as u64 > max_pages { return Err(Error::Corrupt); }
        Ok(Self { file, max_pages })
    }
    fn offset(&self, slot: u64) -> Result<u64> {
        if slot >= self.max_pages { return Err(Error::Bounds); }
        slot.checked_mul(PAGE_SIZE as u64).ok_or(Error::Bounds)
    }
    pub fn read(&mut self, slot: u64) -> Result<[u8; PAGE_SIZE]> {
        let offset = self.offset(slot)?;
        self.file.seek(SeekFrom::Start(offset))?;
        let mut p = [0; PAGE_SIZE];
        self.file.read_exact(&mut p)?;
        if decode(&p)?.0.slot != slot { return Err(Error::Corrupt); }
        Ok(p)
    }
    pub fn write(&mut self, id: PageId, payload: &[u8]) -> Result<()> {
        let offset = self.offset(id.slot)?;
        if offset > self.file.metadata()?.len() { return Err(Error::Bounds); }
        let p = encode(id, payload)?;
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(&p)?;
        Ok(())
    }
    pub fn sync(&self) -> Result<()> { self.file.sync_all()?; Ok(()) }
    pub fn scan(&mut self) -> Result<u64> {
        let len = self.file.metadata()?.len();
        if len % PAGE_SIZE as u64 != 0 { return Err(Error::Corrupt); }
        let n = len / PAGE_SIZE as u64;
        for slot in 0..n { self.read(slot)?; }
        Ok(n)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn roundtrip() {
        let id = PageId { slot: 42, generation: 1 };
        let mut p = encode(id, b"hello").unwrap();
        assert_eq!(decode(&p).unwrap(), (id, &b"hello"[..]));
        assert!(decode(&p[..100]).is_err());
        p[21] ^= 1;
        assert!(decode(&p).is_err());
    }
    #[test] fn bounds() {
        assert!(encode(PageId { slot: 0, generation: 1 }, &vec![0; MAX_PAYLOAD+1]).is_err());
        assert_eq!(checksum(b"123456789"), 0xcbf43926);
    }
}
