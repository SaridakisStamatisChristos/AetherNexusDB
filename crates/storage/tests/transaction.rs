use nexus_storage::transaction::{Database,Record,CommitError};
fn r(k:u8,v:u8)->Record{Record{key:vec![k],value:vec![v]}}
#[test]
fn atomic_and_snapshot(){
 let db=Database::default();let mut a=db.begin().unwrap();let id=a.insert(r(1,2)).unwrap();
 assert!(db.lookup(&[1]).unwrap().is_empty());a.commit().unwrap();
 let old=db.begin().unwrap();let mut b=db.begin().unwrap();b.update(id,r(2,3)).unwrap();b.commit().unwrap();
 assert_eq!(old.get(id),Some(&r(1,2)));assert!(db.lookup(&[1]).unwrap().is_empty());assert_eq!(db.lookup(&[2]).unwrap(),vec![id]);db.verify().unwrap();
}
#[test]
fn conflicts_and_rollback(){
 let db=Database::default();let mut a=db.begin().unwrap();let mut b=db.begin().unwrap();
 let id=a.insert(r(1,1)).unwrap();b.insert(r(2,2)).unwrap();a.commit().unwrap();assert!(matches!(b.commit(),Err(CommitError::Conflict)));
 let mut c=db.begin().unwrap();c.delete(id);c.rollback();assert_eq!(db.lookup(&[1]).unwrap(),vec![id]);assert!(db.lookup(&[2]).unwrap().is_empty());db.verify().unwrap();
}
#[test]
fn phantom_conflict(){
 let db=Database::default();let mut a=db.begin().unwrap();assert!(a.range(&[0],&[9]).is_empty());
 let mut b=db.begin().unwrap();b.insert(r(1,1)).unwrap();b.commit().unwrap();
 a.insert(r(2,2)).unwrap();assert!(matches!(a.commit(),Err(CommitError::Conflict)));
}
#[test]
fn concurrent_retry(){
 let db=Database::default();let mut ts=vec![];
 for _ in 0..4{let db=db.clone();ts.push(std::thread::spawn(move||{for _ in 0..50{loop{let mut t=db.begin().unwrap();t.insert(r(1,1)).unwrap();match t.commit(){Ok(_)=>break,Err(CommitError::Conflict)=>continue,Err(e)=>panic!("{e:?}")}}}}));}
 for t in ts{t.join().unwrap();}assert_eq!(db.lookup(&[1]).unwrap().len(),200);db.verify().unwrap();
}
