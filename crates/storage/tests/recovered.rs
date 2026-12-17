use nexus_storage::{recovered::Recovered,durable::Mutation,heap::RecordId,transaction::Record};
#[test]
fn durable_index_and_snapshot(){
 let dir=std::env::temp_dir().join(format!("nexus-recovered-{}",std::process::id()));let _=std::fs::remove_dir_all(&dir);
 let db=Recovered::open(&dir).unwrap();assert!(Recovered::open(&dir).is_err());
 let id=RecordId(1);let a=Record{key:vec![1],value:vec![2]};let b=Record{key:vec![3],value:vec![4]};
 let empty=db.snapshot().unwrap();assert!(db.commit(&empty,vec![Mutation::Put(id,a.clone())]).unwrap());
 let old=db.snapshot().unwrap();assert!(db.commit(&old,vec![Mutation::Put(id,b.clone())]).unwrap());
 assert!(!db.commit(&old,vec![Mutation::Delete(id)]).unwrap());assert_eq!(old.lookup(&[1]),vec![id]);
 assert_eq!(db.collect().unwrap(),0);drop(empty);assert_eq!(db.collect().unwrap(),0);db.compact().unwrap();drop(db);let db=Recovered::open(&dir).unwrap();let now=db.snapshot().unwrap();
 assert_eq!(now.get(id),Some(b.clone()));assert!(now.lookup(&[1]).is_empty());assert_eq!(now.lookup(&[3]),vec![id]);assert_eq!(old.get(id),Some(a.clone()));
 drop(db);std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn version_gc_and_index_visibility(){
 let dir=std::env::temp_dir().join(format!("nexus-recovered-gc-{}",std::process::id()));let _=std::fs::remove_dir_all(&dir);
 let db=Recovered::open(&dir).unwrap();let id=RecordId(9);
 let a=db.snapshot().unwrap();assert!(db.commit(&a,vec![Mutation::Put(id,Record{key:vec![1],value:vec![]})]).unwrap());drop(a);
 let old=db.snapshot().unwrap();assert!(db.commit(&old,vec![Mutation::Put(id,Record{key:vec![2],value:vec![]})]).unwrap());
 assert_eq!(db.collect().unwrap(),0);assert_eq!(old.lookup(&[1]),vec![id]);drop(old);
 assert_eq!(db.collect().unwrap(),1);let now=db.snapshot().unwrap();assert!(now.lookup(&[1]).is_empty());assert_eq!(now.lookup(&[2]),vec![id]);
 drop(db);std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn historical_reopen_after_checkpoint(){
 let dir=std::env::temp_dir().join(format!("nexus-history-{}",std::process::id()));let _=std::fs::remove_dir_all(&dir);
 let db=Recovered::open(&dir).unwrap();let id=RecordId(3);
 let a=db.snapshot().unwrap();let r=Record{key:vec![7],value:vec![8]};
 assert!(db.commit(&a,vec![Mutation::Put(id,r.clone())]).unwrap());
 let b=db.snapshot().unwrap();let epoch=b.epoch();assert!(db.commit(&b,vec![Mutation::Delete(id)]).unwrap());
 db.compact().unwrap();drop(db);let db=Recovered::open(&dir).unwrap();
 assert_eq!(db.snapshot_at(epoch).unwrap().get(id),Some(r));assert_eq!(db.snapshot().unwrap().get(id),None);
 drop(db);std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retained_floor_survives_reopen(){
 let dir=std::env::temp_dir().join(format!("nexus-retain-{}",std::process::id()));let _=std::fs::remove_dir_all(&dir);
 let db=Recovered::open(&dir).unwrap();let id=RecordId(4);
 let a=db.snapshot().unwrap();assert!(db.commit(&a,vec![Mutation::Put(id,Record{key:vec![1],value:vec![]})]).unwrap());drop(a);
 let b=db.snapshot().unwrap();assert!(db.commit(&b,vec![Mutation::Delete(id)]).unwrap());
 assert_eq!(db.compact_retained(2).unwrap(),1);assert!(b.get(id).is_some());drop(b);drop(db);
 let db=Recovered::open(&dir).unwrap();assert!(db.snapshot_at(0).is_err());assert!(db.snapshot_at(1).unwrap().get(id).is_some());assert_eq!(db.snapshot().unwrap().epoch(),2);assert!(db.snapshot().unwrap().get(id).is_none());
 drop(db);std::fs::remove_dir_all(dir).unwrap();
}
