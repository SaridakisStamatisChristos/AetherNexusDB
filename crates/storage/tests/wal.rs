use nexus_storage::{wal::Wal,durable::{DurableDb,Mutation},heap::RecordId,transaction::Record};
use std::{fs::{File,OpenOptions},io::{Seek,SeekFrom,Write}};
struct Temp(std::path::PathBuf);
impl Temp{fn new()->Self{Self(std::env::temp_dir().join(format!("nexus-wal-{}-{:?}",std::process::id(),std::thread::current().id())))}fn open(&self)->File{OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&self.0).unwrap()}}
impl Drop for Temp{fn drop(&mut self){let _=std::fs::remove_file(&self.0);}}
#[test]
fn durable_reopen(){
 let t=Temp::new();let db=DurableDb::open(t.open()).unwrap();let r=Record{key:vec![1],value:vec![2]};
 db.commit(vec![Mutation::Put(RecordId(1),r.clone()),Mutation::Put(RecordId(2),r.clone())]).unwrap();
 db.commit(vec![Mutation::Delete(RecordId(1))]).unwrap();drop(db);
 let db=DurableDb::open(t.open()).unwrap();assert_eq!(db.get(RecordId(1)).unwrap(),None);assert_eq!(db.get(RecordId(2)).unwrap(),Some(r));
}
#[test]
fn every_torn_tail(){
 let t=Temp::new();let mut w=Wal::open(t.open(),|_,_|Ok(())).unwrap();w.append(b"first").unwrap();w.append(b"second").unwrap();drop(w);
 let bytes=std::fs::read(&t.0).unwrap();
 for cut in 25..51{
  std::fs::write(&t.0,&bytes[..cut]).unwrap();let mut seen=vec![];
  let mut w=Wal::open(t.open(),|_,b|{seen.push(b.to_vec());Ok(())}).unwrap();
  assert_eq!(seen,vec![b"first".to_vec()]);assert_eq!(w.append(b"retry").unwrap(),2);
 }
}
#[test]
fn checksum_rejects_corruption(){
 let t=Temp::new();let mut w=Wal::open(t.open(),|_,_|Ok(())).unwrap();w.append(b"first").unwrap();drop(w);
 let mut f=t.open();f.seek(SeekFrom::Start(20)).unwrap();f.write_all(b"X").unwrap();drop(f);
 assert!(Wal::open(t.open(),|_,_|Ok(())).is_err());
}

#[test]
fn compact_generation(){
 let t=Temp::new();let target=t.0.with_extension("checkpoint");
 let _=std::fs::remove_file(&target);
 let db=DurableDb::open(t.open()).unwrap();
 let r=Record{key:vec![3],value:vec![4]};
 db.commit(vec![Mutation::Put(RecordId(1),r.clone()),Mutation::Put(RecordId(2),r.clone())]).unwrap();
 db.commit(vec![Mutation::Delete(RecordId(1))]).unwrap();
 let f=OpenOptions::new().read(true).write(true).create_new(true).open(&target).unwrap();
 assert_eq!(db.checkpoint(f).unwrap(),2);
 let f=OpenOptions::new().read(true).write(true).open(&target).unwrap();
 let compact=DurableDb::open(f).unwrap();
 assert_eq!(compact.get(RecordId(1)).unwrap(),None);
 assert_eq!(compact.get(RecordId(2)).unwrap(),Some(r.clone()));
 assert_eq!(db.get(RecordId(2)).unwrap(),Some(r));
 drop(compact);std::fs::remove_file(target).unwrap();
}
