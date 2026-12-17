use nexus_storage::{generation::Generations,durable::Mutation,heap::RecordId,transaction::Record};
#[test]
fn generation_switch_and_orphan(){
 let dir=std::env::temp_dir().join(format!("nexus-gen-{}",std::process::id()));
 let _=std::fs::remove_dir_all(&dir);
 let mut db=Generations::open(&dir).unwrap();
 let r=Record{key:vec![1],value:vec![2]};
 db.commit(vec![Mutation::Put(RecordId(7),r.clone())]).unwrap();
 std::fs::write(dir.join("wal-00000000000000000001"),b"orphan").unwrap();
 drop(db);let mut db=Generations::open(&dir).unwrap();
 assert_eq!(db.generation(),0);assert_eq!(db.get(RecordId(7)).unwrap(),Some(r.clone()));
 db.compact().unwrap();assert_eq!(db.generation(),1);assert!(dir.join("index-00000000000000000001").exists());
 db.commit(vec![Mutation::Put(RecordId(8),r.clone())]).unwrap();
 #[cfg(unix)] assert_eq!(db.recycle().unwrap(),1);
 drop(db);let db=Generations::open(&dir).unwrap();
 assert_eq!(db.generation(),1);assert_eq!(db.get(RecordId(7)).unwrap(),Some(r.clone()));assert_eq!(db.get(RecordId(8)).unwrap(),Some(r));
 drop(db);std::fs::remove_dir_all(dir).unwrap();
}
