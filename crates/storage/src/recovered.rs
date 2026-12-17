//! Durable version chains and version-aware secondary index.
use crate::{Error,Result,generation::Generations,durable::Mutation,heap::RecordId,transaction::Record};
use std::{collections::{BTreeMap,BTreeSet},path::Path,sync::{Arc,Mutex}};
struct Version{epoch:u64,value:Option<Record>}
#[derive(Default)]
struct View{chains:BTreeMap<RecordId,Vec<Version>>,index:BTreeMap<Vec<u8>,BTreeSet<RecordId>>,active:BTreeMap<u64,usize>,epoch:u64,floor:u64}
impl View{
 fn visible(&self,id:RecordId,epoch:u64)->Option<&Record>{
  let c=self.chains.get(&id)?;let n=c.partition_point(|v|v.epoch<=epoch);
  if n==0{None}else{c[n-1].value.as_ref()}
 }
 fn apply(&mut self,c:Mutation,epoch:u64){
  let (id,value)=match c{Mutation::Put(id,r)=>(id,Some(r)),Mutation::Delete(id)=>(id,None)};
  if let Some(r)=&value{self.index.entry(r.key.clone()).or_default().insert(id);}
  self.chains.entry(id).or_default().push(Version{epoch,value});
 }
}
struct State{disk:Generations,failed:bool}
pub struct Recovered{state:Mutex<State>,view:Arc<Mutex<View>>}
pub struct Snapshot{view:Arc<Mutex<View>>,epoch:u64}
impl Snapshot{
 pub fn epoch(&self)->u64{self.epoch}
 pub fn get(&self,id:RecordId)->Option<Record>{self.view.lock().ok()?.visible(id,self.epoch).cloned()}
 pub fn lookup(&self,key:&[u8])->Vec<RecordId>{
  let Ok(v)=self.view.lock()else{return vec![];};
  v.index.get(key).into_iter().flatten().filter(|id|v.visible(**id,self.epoch).is_some_and(|r|r.key==key)).copied().collect()
 }
}
impl Drop for Snapshot{
 fn drop(&mut self){if let Ok(mut v)=self.view.lock(){if let Some(n)=v.active.get_mut(&self.epoch){*n-=1;if *n==0{v.active.remove(&self.epoch);}}}}
}
impl Recovered{
 pub fn open(path:&Path)->Result<Self>{
  let disk=Generations::open(path)?;let mut view=View::default();
  let (floor,rows)=disk.baseline()?;view.floor=floor;view.epoch=floor;for(id,r)in rows{view.apply(Mutation::Put(id,r),floor);}
  for batch in disk.history()?{let epoch=view.epoch.checked_add(1).ok_or(Error::Bounds)?;for c in batch{view.apply(c,epoch);}view.epoch=epoch;}
  Ok(Self{state:Mutex::new(State{disk,failed:false}),view:Arc::new(Mutex::new(view))})
 }
 pub fn snapshot_at(&self,epoch:u64)->Result<Snapshot>{
 let s=self.state.lock().map_err(|_|Error::Corrupt)?;if s.failed{return Err(Error::Corrupt);}
 let mut v=self.view.lock().map_err(|_|Error::Corrupt)?;if epoch>v.epoch||epoch<v.floor{return Err(Error::Bounds);}
 let n=v.active.entry(epoch).or_default();*n=n.checked_add(1).ok_or(Error::Bounds)?;Ok(Snapshot{view:self.view.clone(),epoch})
 }
 pub fn snapshot(&self)->Result<Snapshot>{
  let s=self.state.lock().map_err(|_|Error::Corrupt)?;if s.failed{return Err(Error::Corrupt);}
  let mut v=self.view.lock().map_err(|_|Error::Corrupt)?;let epoch=v.epoch;
  let n=v.active.entry(epoch).or_default();*n=n.checked_add(1).ok_or(Error::Bounds)?;
  Ok(Snapshot{view:self.view.clone(),epoch})
 }
 pub fn commit(&self,base:&Snapshot,changes:Vec<Mutation>)->Result<bool>{
  let mut s=self.state.lock().map_err(|_|Error::Corrupt)?;if s.failed{return Err(Error::Corrupt);}
  let mut v=self.view.lock().map_err(|_|Error::Corrupt)?;
  if !Arc::ptr_eq(&base.view,&self.view)||base.epoch!=v.epoch{return Ok(false);}
  let epoch=v.epoch.checked_add(1).ok_or(Error::Bounds)?;
  let persisted=changes.iter().map(|c|match c{Mutation::Put(id,r)=>Mutation::Put(*id,r.clone()),Mutation::Delete(id)=>Mutation::Delete(*id)}).collect();
  if let Err(e)=s.disk.commit(persisted){s.failed=true;return Err(e);}
  for c in changes{v.apply(c,epoch);}v.epoch=epoch;Ok(true)
 }
 pub fn collect(&self)->Result<usize>{
  let mut v=self.view.lock().map_err(|_|Error::Corrupt)?;
  let floor=v.active.keys().next().copied().unwrap_or(v.epoch);v.floor=floor;let mut removed=0;
  v.chains.retain(|_,c|{
   let cut=c.partition_point(|x|x.epoch<=floor).saturating_sub(1);
   c.drain(..cut);removed+=cut;
   if c.len()==1&&c[0].epoch<=floor&&c[0].value.is_none(){removed+=1;false}else{true}
  });
  let mut index:BTreeMap<Vec<u8>,BTreeSet<RecordId>>=BTreeMap::new();
  for(id,c)in &v.chains{for x in c{if let Some(r)=&x.value{index.entry(r.key.clone()).or_default().insert(*id);}}}
  v.index=index;Ok(removed)
 }
 pub fn compact_retained(&self,requested:u64)->Result<u64>{
 let mut s=self.state.lock().map_err(|_|Error::Corrupt)?;if s.failed{return Err(Error::Corrupt);}
 let mut v=self.view.lock().map_err(|_|Error::Corrupt)?;if requested>v.epoch{return Err(Error::Bounds);}
 let floor=requested.min(v.active.keys().next().copied().unwrap_or(v.epoch)).max(v.floor);
 if let Err(e)=s.disk.compact_retained(floor){s.failed=true;return Err(e);}v.floor=floor;Ok(floor)
 }
 pub fn compact(&self)->Result<()>{
  let mut s=self.state.lock().map_err(|_|Error::Corrupt)?;if s.failed{return Err(Error::Corrupt);}
  if let Err(e)=s.disk.compact(){s.failed=true;return Err(e);}Ok(())
 }
}
