//! Single-owner generation manager. Publication uses immutable numbered markers.
use crate::{Error,Result,checksum,durable::{DurableDb,Mutation},heap::RecordId,transaction::Record};
use std::{fs::{self,File,OpenOptions},io::Write,path::{Path,PathBuf}};
pub struct Generations{dir:PathBuf,generation:u64,db:DurableDb,failed:bool,_owner:Owner}
struct Owner{_file:File}
impl Owner{
 fn acquire(dir:&Path)->Result<Self>{
  let file=OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("owner.oslock"))?;
  file.try_lock().map_err(|e|Error::Io(std::io::Error::other(e)))?;
  Ok(Self{_file:file})
 }
}
fn log(dir:&Path,n:u64)->PathBuf{dir.join(format!("wal-{n:020}"))}
fn index_path(dir:&Path,n:u64)->PathBuf{dir.join(format!("index-{n:020}"))}
const INDEX_PAGES:u64=1<<32;
fn marker(dir:&Path,n:u64)->PathBuf{dir.join(format!("commit-{n:020}"))}
fn open_log(p:&Path)->Result<File>{Ok(OpenOptions::new().read(true).write(true).open(p)?)}
fn create(p:&Path)->Result<File>{Ok(OpenOptions::new().read(true).write(true).create_new(true).open(p)?)}
#[cfg(unix)]
fn sync_dir(p:&Path)->Result<()>{File::open(p)?.sync_all()?;Ok(())}
#[cfg(not(unix))]
fn sync_dir(_: &Path)->Result<()>{Ok(())}
#[cfg(not(windows))]
fn durable_rename(from:&Path,to:&Path)->Result<()>{fs::rename(from,to)?;Ok(())}
#[cfg(windows)]
fn durable_rename(from:&Path,to:&Path)->Result<()>{
 use std::os::windows::ffi::OsStrExt;
 #[link(name="kernel32")]
 extern "system"{fn MoveFileExW(existing:*const u16,new:*const u16,flags:u32)->i32;}
 let a:Vec<u16>=from.as_os_str().encode_wide().chain(Some(0)).collect();
 let b:Vec<u16>=to.as_os_str().encode_wide().chain(Some(0)).collect();
 if a[..a.len()-1].contains(&0)||b[..b.len()-1].contains(&0){return Err(Error::Bounds);}
 // MOVEFILE_WRITE_THROUGH; never replace an existing committed marker.
 if unsafe{MoveFileExW(a.as_ptr(),b.as_ptr(),8)}==0{return Err(std::io::Error::last_os_error().into());}Ok(())
}
fn publish_observed(dir:&Path,n:u64,mut observe:impl FnMut(&str))->Result<()>{
 let mut b=n.to_le_bytes().to_vec();b.extend_from_slice(&checksum(&b).to_le_bytes());
 let tmp=dir.join(format!("pending-{n:020}"));
 let mut f=create(&tmp)?;f.write_all(&b)?;f.sync_all()?;drop(f);observe("marker-synced");
 durable_rename(&tmp,&marker(dir,n))?;observe("marker-renamed");sync_dir(dir)
}
fn publish(dir:&Path,n:u64)->Result<()>{publish_observed(dir,n, |_| {})}
impl Generations{
 pub fn open(dir:&Path)->Result<Self>{
  fs::create_dir_all(dir)?;
  let owner=Owner::acquire(dir)?;
  let mut latest=None;
  for e in fs::read_dir(dir)?{
   let e=e?;let name=e.file_name();let name=name.to_string_lossy();
   if let Some(s)=name.strip_prefix("commit-"){
    let n=s.parse::<u64>().map_err(|_|Error::Corrupt)?;
    if s!=format!("{n:020}"){return Err(Error::Corrupt);}
    let b=fs::read(e.path())?;
    if b.len()!=12||b[..8]!=n.to_le_bytes()||checksum(&b[..8])!=u32::from_le_bytes(b[8..].try_into().unwrap()){return Err(Error::Corrupt);}
    latest=Some(latest.map_or(n,|x:u64|x.max(n)));
   }
  }
  let n=match latest{Some(n)=>n,None=>{
   // Only an empty or interrupted initial generation can be initialized.
   let p=log(dir,0);if p.exists(){if fs::metadata(&p)?.len()!=0{return Err(Error::Corrupt);}}else{let tmp=dir.join("initial-wal-pending");if tmp.exists(){fs::remove_file(&tmp)?;}create(&tmp)?.sync_all()?;durable_rename(&tmp,&p)?;}
   let pending=dir.join(format!("pending-{:020}",0));if pending.exists(){fs::remove_file(pending)?;}
   sync_dir(dir)?;publish(dir,0)?;0
  }};
  let db=DurableDb::open(open_log(&log(dir,n))?)?;
  let ip=index_path(dir,n);
  if ip.exists(){crate::packed::PackedIndex::open(open_log(&ip)?,INDEX_PAGES)?;}
  Ok(Self{dir:dir.to_owned(),generation:n,db,failed:false,_owner:owner})
 }
 pub fn get(&self,id:RecordId)->Result<Option<Record>>{self.db.get(id)}
 pub fn commit(&mut self,changes:Vec<Mutation>)->Result<u64>{if self.failed{return Err(Error::Corrupt);}self.db.commit(changes)}
 pub fn baseline(&self)->Result<(u64,Vec<(RecordId,Record)>)>{self.db.baseline()}
 pub fn history(&self)->Result<Vec<Vec<Mutation>>>{self.db.history()}
 pub fn records(&self)->Result<Vec<(RecordId,Record)>>{self.db.records()}
 pub fn generation(&self)->u64{self.generation}
 pub fn compact(&mut self)->Result<()>{let floor=self.db.baseline()?.0;self.compact_retained(floor)}
 pub fn compact_retained(&mut self,floor:u64)->Result<()>{self.compact_observed(floor, |_| {})}
 /// Observer runs at publication boundaries; must not reenter the database.
 pub fn compact_observed(&mut self,floor:u64,mut observe:impl FnMut(&str))->Result<()>{
  if self.failed{return Err(Error::Corrupt);}
  self.failed=true;
  let n=self.generation.checked_add(1).ok_or(Error::Bounds)?;
  let p=log(&self.dir,n);
  // An unpublished next generation is disposable under exclusive ownership.
  if marker(&self.dir,n).exists(){return Err(Error::Corrupt);}
  if p.exists(){fs::remove_file(&p)?;}
  let pending=self.dir.join(format!("pending-{n:020}"));if pending.exists(){fs::remove_file(pending)?;}
  let wp=self.dir.join(format!("wal-pending-{n:020}"));if wp.exists(){fs::remove_file(&wp)?;}
  self.db.checkpoint_retained(create(&wp)?,floor)?;durable_rename(&wp,&p)?;observe("wal-synced");sync_dir(&self.dir)?;
  let db=DurableDb::open(open_log(&p)?)?;
  let ip=index_path(&self.dir,n);if ip.exists(){fs::remove_file(&ip)?;}
  let entries:Vec<_>=db.records()?.into_iter().map(|(id,r)|(r.key,id)).collect();
  let it=self.dir.join(format!("index-pending-{n:020}"));if it.exists(){fs::remove_file(&it)?;}
  let mut index=crate::packed::PackedIndex::build(create(&it)?,INDEX_PAGES,entries.clone())?;
  index.verify_records(entries)?;drop(index);durable_rename(&it,&ip)?;observe("index-synced");sync_dir(&self.dir)?;observe("before-publish");
  publish_observed(&self.dir,n,&mut observe)?;observe("after-publish");
  self.db=db;self.generation=n;self.failed=false;
  Ok(())
 }
 // Remove obsolete logs only after the new marker is durable. Keep markers.
 pub fn recycle(&self)->Result<usize>{
  if self.failed{return Err(Error::Corrupt);}
  #[cfg(not(unix))]
  {return Err(Error::Bounds);}
  #[cfg(unix)]
  {
   let mut count=0;
   for e in fs::read_dir(&self.dir)?{
    let e=e?;let name=e.file_name();let name=name.to_string_lossy();
    if let Some(s)=name.strip_prefix("wal-").or_else(||name.strip_prefix("index-")){
     if let Ok(n)=s.parse::<u64>(){if n<self.generation&&s==format!("{n:020}"){fs::remove_file(e.path())?;count+=1;}}
    }
   }
   sync_dir(&self.dir)?;Ok(count)
  }
 }
}
