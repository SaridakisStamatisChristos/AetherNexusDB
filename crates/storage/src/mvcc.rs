use crate::{Error,Result,MAX_PAYLOAD};
use crate::heap::RecordId;
use crate::transaction::Record;
use std::collections::BTreeMap;
use std::sync::{Arc,Mutex};
#[derive(Clone)]
struct Version {epoch:u64,value:Option<Record>}
#[derive(Default)]
struct State {epoch:u64,next:u64,chains:BTreeMap<RecordId,Vec<Version>>,active:BTreeMap<u64,usize>}
#[derive(Clone,Default)]
pub struct Mvcc(Arc<Mutex<State>>);
#[derive(Debug)]
pub enum CommitError{Conflict,Storage(Error)}
impl From<Error> for CommitError{fn from(e:Error)->Self{Self::Storage(e)}}
pub struct Snapshot{db:Mvcc,epoch:u64,writes:BTreeMap<RecordId,Option<Record>>}
fn visible(chain:&[Version],epoch:u64)->Option<&Record>{
 let i=chain.partition_point(|v|v.epoch<=epoch);
 if i==0{None}else{chain[i-1].value.as_ref()}
}
impl Mvcc{
 pub fn begin(&self)->Result<Snapshot>{
  let mut s=self.0.lock().map_err(|_|Error::Corrupt)?;let epoch=s.epoch;
  let n=s.active.entry(epoch).or_default();*n=n.checked_add(1).ok_or(Error::Bounds)?;
  Ok(Snapshot{db:self.clone(),epoch,writes:BTreeMap::new()})
 }
 pub fn collect(&self)->Result<usize>{
  let mut s=self.0.lock().map_err(|_|Error::Corrupt)?;
  let floor=s.active.keys().next().copied().unwrap_or(s.epoch);let mut removed=0;
  s.chains.retain(|_,c|{
   let n=c.partition_point(|v|v.epoch<=floor);
   let cut=n.saturating_sub(1);c.drain(..cut);removed+=cut;
   if c.len()==1 && c[0].epoch<=floor && c[0].value.is_none(){removed+=1;false}else{true}
  });Ok(removed)
 }
 pub fn version_count(&self)->Result<usize>{let s=self.0.lock().map_err(|_|Error::Corrupt)?;Ok(s.chains.values().map(Vec::len).sum())}
}
impl Snapshot{
 pub fn epoch(&self)->u64{self.epoch}
 pub fn get(&self,id:RecordId)->Result<Option<Record>>{
  if let Some(v)=self.writes.get(&id){return Ok(v.clone());}
  let s=self.db.0.lock().map_err(|_|Error::Corrupt)?;
  Ok(s.chains.get(&id).and_then(|c|visible(c,self.epoch)).cloned())
 }
 fn validate(r:&Record)->Result<()>{if r.key.len()>512||r.value.len()>=MAX_PAYLOAD{Err(Error::Bounds)}else{Ok(())}}
 pub fn insert(&mut self,r:Record)->Result<RecordId>{
  Self::validate(&r)?;let mut s=self.db.0.lock().map_err(|_|Error::Corrupt)?;
  let id=RecordId(s.next);s.next=s.next.checked_add(1).ok_or(Error::Bounds)?;
  self.writes.insert(id,Some(r));Ok(id)
 }
 pub fn update(&mut self,id:RecordId,r:Record)->Result<bool>{
  Self::validate(&r)?;if self.get(id)?.is_none(){return Ok(false);}self.writes.insert(id,Some(r));Ok(true)
 }
 pub fn delete(&mut self,id:RecordId)->Result<bool>{
  if self.get(id)?.is_none(){return Ok(false);}self.writes.insert(id,None);Ok(true)
 }
 pub fn range(&self,lo:&[u8],hi:&[u8])->Result<Vec<(RecordId,Record)>>{
  let s=self.db.0.lock().map_err(|_|Error::Corrupt)?;
  let mut rows:BTreeMap<_,_>=s.chains.iter().filter_map(|(id,c)|visible(c,self.epoch).map(|r|(*id,r.clone()))).collect();
  for(id,v)in &self.writes{match v{Some(r)=>{rows.insert(*id,r.clone());},None=>{rows.remove(id);}}}
  let mut out:Vec<_>=rows.into_iter().filter(|(_,r)|r.key.as_slice()>=lo&&r.key.as_slice()<hi).collect();
  out.sort_by(|a,b|a.1.key.cmp(&b.1.key).then(a.0.cmp(&b.0)));Ok(out)
 }
 pub fn rollback(self){}
 pub fn commit(mut self)->std::result::Result<u64,CommitError>{
  let mut s=self.db.0.lock().map_err(|_|Error::Corrupt)?;
  if self.writes.is_empty(){return Ok(self.epoch);}
  if s.epoch!=self.epoch{return Err(CommitError::Conflict);}
  let epoch=s.epoch.checked_add(1).ok_or(Error::Bounds)?;
  for(id,value)in std::mem::take(&mut self.writes){s.chains.entry(id).or_default().push(Version{epoch,value});}
  s.epoch=epoch;Ok(epoch)
 }
}
impl Drop for Snapshot{
 fn drop(&mut self){if let Ok(mut s)=self.db.0.lock(){if let Some(n)=s.active.get_mut(&self.epoch){*n-=1;if *n==0{s.active.remove(&self.epoch);}}}}
}
