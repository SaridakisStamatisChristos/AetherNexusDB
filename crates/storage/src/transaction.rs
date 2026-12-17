use crate::{Error,Result,MAX_PAYLOAD};
use crate::heap::RecordId;
use std::collections::{BTreeMap,BTreeSet};
use std::sync::{Arc,Mutex};
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Record {pub key:Vec<u8>,pub value:Vec<u8>}
#[derive(Default)]
struct State {epoch:u64,next:u64,records:BTreeMap<RecordId,Record>,index:BTreeSet<(Vec<u8>,RecordId)>}
#[derive(Clone,Default)]
pub struct Database(Arc<Mutex<State>>);
#[derive(Debug)]
pub enum CommitError {Conflict,Storage(Error)}
impl From<Error> for CommitError{fn from(e:Error)->Self{Self::Storage(e)}}
pub struct Transaction {db:Database,epoch:u64,snapshot:BTreeMap<RecordId,Record>,writes:BTreeMap<RecordId,Option<Record>>}
impl Database{
 pub fn begin(&self)->Result<Transaction>{
  let s=self.0.lock().map_err(|_|Error::Corrupt)?;
  Ok(Transaction{db:self.clone(),epoch:s.epoch,snapshot:s.records.clone(),writes:BTreeMap::new()})
 }
 pub fn verify(&self)->Result<()>{
  let s=self.0.lock().map_err(|_|Error::Corrupt)?;
  let expected:BTreeSet<_>=s.records.iter().map(|(id,r)|(r.key.clone(),*id)).collect();
  if expected!=s.index{return Err(Error::Corrupt);}Ok(())
 }
 pub fn lookup(&self,key:&[u8])->Result<Vec<RecordId>>{
  let s=self.0.lock().map_err(|_|Error::Corrupt)?;
  Ok(s.index.range((key.to_vec(),RecordId(0))..=(key.to_vec(),RecordId(u64::MAX))).map(|e|e.1).collect())
 }
}
impl Transaction{
 fn validate(r:&Record)->Result<()>{
  if r.key.len()>512 || r.value.len()>MAX_PAYLOAD-1{return Err(Error::Bounds);}Ok(())
 }
 pub fn get(&self,id:RecordId)->Option<&Record>{
  match self.writes.get(&id){Some(r)=>r.as_ref(),None=>self.snapshot.get(&id)}
 }
 pub fn insert(&mut self,r:Record)->Result<RecordId>{
  Self::validate(&r)?;
  let mut s=self.db.0.lock().map_err(|_|Error::Corrupt)?;
  let id=RecordId(s.next);s.next=s.next.checked_add(1).ok_or(Error::Bounds)?;
  self.writes.insert(id,Some(r));Ok(id)
 }
 pub fn update(&mut self,id:RecordId,r:Record)->Result<bool>{
  Self::validate(&r)?;if self.get(id).is_none(){return Ok(false);}
  self.writes.insert(id,Some(r));Ok(true)
 }
 pub fn delete(&mut self,id:RecordId)->bool{
  if self.get(id).is_none(){return false;}self.writes.insert(id,None);true
 }
 pub fn range(&self,lo:&[u8],hi:&[u8])->Vec<(RecordId,Record)>{
  let mut merged=self.snapshot.clone();
  for(id,r)in &self.writes{match r{Some(r)=>{merged.insert(*id,r.clone());},None=>{merged.remove(id);}}}
  let mut out:Vec<_>=merged.into_iter().filter(|(_,r)|r.key.as_slice()>=lo&&r.key.as_slice()<hi).collect();
  out.sort_by(|a,b|a.1.key.cmp(&b.1.key).then(a.0.cmp(&b.0)));out
 }
 pub fn rollback(self){}
 pub fn commit(self)->std::result::Result<u64,CommitError>{
  let mut s=self.db.0.lock().map_err(|_|Error::Corrupt)?;
  if self.writes.is_empty(){return Ok(self.epoch);}
  // Conservative global epoch validation prevents write skew and phantoms.
  if s.epoch!=self.epoch{return Err(CommitError::Conflict);}
  let epoch=s.epoch.checked_add(1).ok_or(Error::Bounds)?;
  for(id,r)in self.writes{
   if let Some(old)=s.records.remove(&id){s.index.remove(&(old.key,id));}
   if let Some(r)=r{s.index.insert((r.key.clone(),id));s.records.insert(id,r);}
  }
  s.epoch=epoch;Ok(epoch)
 }
}
