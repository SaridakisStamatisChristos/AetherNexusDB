//! Durable current-state and snapshot index integration.
use crate::{Error,Result,generation::Generations,durable::Mutation,heap::RecordId,transaction::Record};
use std::{collections::{BTreeMap,BTreeSet},path::Path,sync::{Arc,Mutex}};
#[derive(Clone,Default)]
struct View{rows:BTreeMap<RecordId,Record>,index:BTreeSet<(Vec<u8>,RecordId)>}
impl View{
 fn apply(&mut self,c:&Mutation){let id=match c{Mutation::Put(id,_)|Mutation::Delete(id)=>*id};
 if let Some(old)=self.rows.remove(&id){self.index.remove(&(old.key,id));}
 if let Mutation::Put(_,r)=c{self.index.insert((r.key.clone(),id));self.rows.insert(id,r.clone());}}
}
struct State{disk:Generations,view:Arc<View>,epoch:u64,failed:bool}
pub struct Recovered(Mutex<State>);
pub struct Snapshot{view:Arc<View>,epoch:u64}
impl Snapshot{
 pub fn get(&self,id:RecordId)->Option<&Record>{self.view.rows.get(&id)}
 pub fn lookup(&self,key:&[u8])->Vec<RecordId>{self.view.index.range((key.to_vec(),RecordId(0))..=(key.to_vec(),RecordId(u64::MAX))).map(|x|x.1).collect()}
}
impl Recovered{
 pub fn open(path:&Path)->Result<Self>{
 let disk=Generations::open(path)?;let mut view=View::default();
 for(id,r)in disk.records()?{view.apply(&Mutation::Put(id,r));}
 Ok(Self(Mutex::new(State{disk,view:Arc::new(view),epoch:0,failed:false})))
 }
 pub fn snapshot(&self)->Result<Snapshot>{let s=self.0.lock().map_err(|_|Error::Corrupt)?;if s.failed{return Err(Error::Corrupt);}Ok(Snapshot{view:s.view.clone(),epoch:s.epoch})}
 // Snapshot identity prevents accepting a snapshot from another database or a stale writer.
 pub fn commit(&self,base:&Snapshot,changes:Vec<Mutation>)->Result<bool>{
 let mut s=self.0.lock().map_err(|_|Error::Corrupt)?;if s.failed{return Err(Error::Corrupt);}
 if base.epoch!=s.epoch||!Arc::ptr_eq(&base.view,&s.view){return Ok(false);}
 let epoch=s.epoch.checked_add(1).ok_or(Error::Bounds)?;
 let mut view=(*s.view).clone();for c in &changes{view.apply(c);}
 if let Err(e)=s.disk.commit(changes){s.failed=true;return Err(e);}
 s.view=Arc::new(view);s.epoch=epoch;Ok(true)
 }
 pub fn compact(&self)->Result<()>{
 let mut s=self.0.lock().map_err(|_|Error::Corrupt)?;if s.failed{return Err(Error::Corrupt);}
 if let Err(e)=s.disk.compact(){s.failed=true;return Err(e);}Ok(())
 }
}
