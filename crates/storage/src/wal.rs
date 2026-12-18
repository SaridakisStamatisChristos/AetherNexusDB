use crate::{checksum,Error,Result};
use std::{fs::File,io::{Read,Write,Seek,SeekFrom}};
const HEADER:usize=20;
pub const MAX_BATCH:usize=16*1024*1024;
pub struct Wal{file:File,next:u64,failed:bool}
impl Wal{
 pub fn open(file:File,replay:impl FnMut(u64,&[u8])->Result<()>)->Result<Self>{Self::open_at(file,0,replay)}
 /// Open a log whose first frame carries sequence `base + 1` (used after checkpoint rotation).
 pub fn open_at(mut file:File,base:u64,mut replay:impl FnMut(u64,&[u8])->Result<()>)->Result<Self>{
  file.seek(SeekFrom::Start(0))?;
  let len=file.metadata()?.len();let mut pos=0u64;let mut next=base.checked_add(1).ok_or(Error::Bounds)?;
  while pos<len{
   if len-pos<HEADER as u64{break;}
   let mut h=[0u8;HEADER];file.read_exact(&mut h)?;
   if &h[..4]!=b"NW01"{return Err(Error::Corrupt);}
   let seq=u64::from_le_bytes(h[4..12].try_into().unwrap());
   let n=u32::from_le_bytes(h[12..16].try_into().unwrap()) as usize;
   let crc=u32::from_le_bytes(h[16..20].try_into().unwrap());
   if seq!=next||n>MAX_BATCH{return Err(Error::Corrupt);}
   if len-pos-(HEADER as u64)<n as u64{break;}
   let mut data=vec![0;n];file.read_exact(&mut data)?;
   let mut checked=h[..16].to_vec();checked.extend_from_slice(&data);
   if checksum(&checked)!=crc{return Err(Error::Corrupt);}
   replay(seq,&data)?;pos+=HEADER as u64+n as u64;next=next.checked_add(1).ok_or(Error::Bounds)?;
  }
  if pos!=len{file.set_len(pos)?;file.sync_all()?;}
  file.seek(SeekFrom::Start(pos))?;Ok(Self{file,next,failed:false})
 }
 // Each complete checksummed frame represents one committed batch.
 // An I/O error leaves the commit outcome uncertain; reopen before retrying.
 pub fn append(&mut self,data:&[u8])->Result<u64>{
  if self.failed{return Err(Error::Corrupt);}
  if data.len()>MAX_BATCH{return Err(Error::Bounds);}
  let seq=self.next;let next=seq.checked_add(1).ok_or(Error::Bounds)?;
  let mut h=Vec::with_capacity(HEADER+data.len());h.extend_from_slice(b"NW01");h.extend_from_slice(&seq.to_le_bytes());h.extend_from_slice(&(data.len() as u32).to_le_bytes());
  let mut checked=h.clone();checked.extend_from_slice(data);h.extend_from_slice(&checksum(&checked).to_le_bytes());h.extend_from_slice(data);
  if let Err(e)=self.file.write_all(&h).and_then(|_|self.file.sync_all()){self.failed=true;return Err(e.into());}
  self.next=next;Ok(seq)
 }
 pub fn last_sequence(&self)->u64{self.next-1}
}
