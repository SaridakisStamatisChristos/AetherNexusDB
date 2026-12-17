use crate::{Error,Result,wal::Wal,heap::RecordId,transaction::Record};
use std::{collections::BTreeMap,fs::File,sync::Mutex};
#[derive(Clone)]
pub enum Mutation{Put(RecordId,Record),Delete(RecordId)}
fn encode(changes:&[Mutation])->Result<Vec<u8>>{
 let mut b=Vec::new();
 for c in changes{
  match c{
   Mutation::Put(id,r)=>{if r.key.len()>512||r.value.len()>4071{return Err(Error::Bounds);}b.push(1);b.extend_from_slice(&id.0.to_le_bytes());b.extend_from_slice(&(r.key.len() as u32).to_le_bytes());b.extend_from_slice(&(r.value.len() as u32).to_le_bytes());b.extend_from_slice(&r.key);b.extend_from_slice(&r.value);}
   Mutation::Delete(id)=>{b.push(0);b.extend_from_slice(&id.0.to_le_bytes());}
  }
  if b.len()>crate::wal::MAX_BATCH{return Err(Error::Bounds);}
 }Ok(b)
}
fn decode(mut b:&[u8])->Result<Vec<Mutation>>{
 let mut out=Vec::new();
 while !b.is_empty(){
  if b.len()<9{return Err(Error::Corrupt);}
  let kind=b[0];let id=RecordId(u64::from_le_bytes(b[1..9].try_into().unwrap()));b=&b[9..];
  match kind{
   0=>out.push(Mutation::Delete(id)),
   1=>{if b.len()<8{return Err(Error::Corrupt);}let k=u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;let v=u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;b=&b[8..];if k>512||v>4071||b.len()<k+v{return Err(Error::Corrupt);}out.push(Mutation::Put(id,Record{key:b[..k].to_vec(),value:b[k..k+v].to_vec()}));b=&b[k+v..];}
   _=>return Err(Error::Corrupt)
  }
 }Ok(out)
}
fn apply(rows:&mut BTreeMap<RecordId,Record>,changes:Vec<Mutation>){
 for c in changes{match c{Mutation::Put(id,r)=>{rows.insert(id,r);},Mutation::Delete(id)=>{rows.remove(&id);}}}
}
struct State{wal:Wal,rows:BTreeMap<RecordId,Record>,history:Vec<Vec<Mutation>>,floor:u64,baseline:BTreeMap<RecordId,Record>}
pub struct DurableDb(Mutex<State>);
impl DurableDb{
 pub fn open(file:File)->Result<Self>{
  let mut rows=BTreeMap::new();let mut history=Vec::new();let mut floor=0;let mut baseline=BTreeMap::new();let mut prefix=true;let wal=Wal::open(file,|seq,b|{if b.first()==Some(&2){if seq!=1||b.len()!=9{return Err(Error::Corrupt);}floor=u64::from_le_bytes(b[1..].try_into().unwrap());return Ok(());}if b.first()==Some(&3){if !prefix||floor==0{return Err(Error::Corrupt);}let changes=decode(&b[1..])?;apply(&mut baseline,changes.clone());apply(&mut rows,changes);return Ok(());}prefix=false;let changes=decode(b)?;apply(&mut rows,changes.clone());history.push(changes);Ok(())})?;
  Ok(Self(Mutex::new(State{wal,rows,history,floor,baseline})))
 }
 pub fn commit(&self,changes:Vec<Mutation>)->Result<u64>{
  let data=encode(&changes)?;let mut s=self.0.lock().map_err(|_|Error::Corrupt)?;
  let seq=s.wal.append(&data)?;apply(&mut s.rows,changes.clone());s.history.push(changes);Ok(seq)
 }
 // Write a self-contained compacted generation to a caller-owned empty file.
 // The original remains authoritative until the caller publishes the new generation.
 pub fn checkpoint(&self,file:File)->Result<u64>{
  let s=self.0.lock().map_err(|_|Error::Corrupt)?;
  if file.metadata()?.len()!=0{return Err(Error::Bounds);}
  let mut w=Wal::open(file,|_,_|Ok(()))?;
  let mut batch=Vec::new();
  for(id,r)in &s.rows{
   let entry=encode(&[Mutation::Put(*id,r.clone())])?;
   if batch.len()+entry.len()>crate::wal::MAX_BATCH{w.append(&batch)?;batch.clear();}
   batch.extend_from_slice(&entry);
  }
  w.append(&batch)?;
  Ok(s.wal.last_sequence())
 }
 pub fn history(&self)->Result<Vec<Vec<Mutation>>>{Ok(self.0.lock().map_err(|_|Error::Corrupt)?.history.clone())}
 pub fn baseline(&self)->Result<(u64,Vec<(RecordId,Record)>)>{let s=self.0.lock().map_err(|_|Error::Corrupt)?;Ok((s.floor,s.baseline.iter().map(|(id,r)|(*id,r.clone())).collect()))}
 pub fn checkpoint_history(&self,file:File)->Result<()> {let floor=self.0.lock().map_err(|_|Error::Corrupt)?.floor;self.checkpoint_retained(file,floor)}
 pub fn checkpoint_retained(&self,file:File,floor:u64)->Result<()> {
 let s=self.0.lock().map_err(|_|Error::Corrupt)?;if file.metadata()?.len()!=0{return Err(Error::Bounds);}
 let cut=usize::try_from(floor.checked_sub(s.floor).ok_or(Error::Bounds)?).map_err(|_|Error::Bounds)?;if cut>s.history.len(){return Err(Error::Bounds);}
 let mut rows=s.baseline.clone();for batch in &s.history[..cut]{apply(&mut rows,batch.clone());}
 let mut w=Wal::open(file,|_,_|Ok(()))?;
 if floor>0{let mut header=vec![2];header.extend_from_slice(&floor.to_le_bytes());w.append(&header)?;let mut batch=vec![3];for(id,r)in rows{let e=encode(&[Mutation::Put(id,r)])?;if batch.len()+e.len()>crate::wal::MAX_BATCH{w.append(&batch)?;batch=vec![3];}batch.extend(e);}w.append(&batch)?;}
 for batch in &s.history[cut..]{w.append(&encode(batch)?)?;}Ok(())
 }
 pub fn records(&self)->Result<Vec<(RecordId,Record)>>{
  Ok(self.0.lock().map_err(|_|Error::Corrupt)?.rows.iter().map(|(id,r)|(*id,r.clone())).collect())
 }
 pub fn get(&self,id:RecordId)->Result<Option<Record>>{Ok(self.0.lock().map_err(|_|Error::Corrupt)?.rows.get(&id).cloned())}
}
