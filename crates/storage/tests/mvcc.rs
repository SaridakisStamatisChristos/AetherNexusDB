use nexus_storage::{mvcc::{Mvcc,CommitError},transaction::Record};
fn r(n:u8)->Record{Record{key:vec![n],value:vec![n]}}
#[test]
fn visibility_gc(){
 let db=Mvcc::default();let mut t=db.begin().unwrap();let id=t.insert(r(1)).unwrap();t.commit().unwrap();
 let old=db.begin().unwrap();let mut t=db.begin().unwrap();t.update(id,r(2)).unwrap();t.commit().unwrap();
 let mid=db.begin().unwrap();let mut t=db.begin().unwrap();t.delete(id).unwrap();t.commit().unwrap();
 assert_eq!(old.get(id).unwrap(),Some(r(1)));assert_eq!(mid.get(id).unwrap(),Some(r(2)));assert_eq!(db.begin().unwrap().get(id).unwrap(),None);
 assert_eq!(db.collect().unwrap(),0);drop(old);assert_eq!(db.collect().unwrap(),1);drop(mid);assert_eq!(db.collect().unwrap(),2);assert_eq!(db.version_count().unwrap(),0);
}
#[test]
fn conflict_and_overlay(){
 let db=Mvcc::default();let mut a=db.begin().unwrap();let mut b=db.begin().unwrap();
 let id=a.insert(r(1)).unwrap();assert_eq!(a.range(&[0],&[2]).unwrap(),vec![(id,r(1))]);assert!(b.get(id).unwrap().is_none());
 b.insert(r(2)).unwrap();a.commit().unwrap();assert!(matches!(b.commit(),Err(CommitError::Conflict)));
 let mut t=db.begin().unwrap();t.delete(id).unwrap();assert!(t.get(id).unwrap().is_none());t.rollback();assert_eq!(db.begin().unwrap().get(id).unwrap(),Some(r(1)));
}
