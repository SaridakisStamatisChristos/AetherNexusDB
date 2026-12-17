use nexus_storage::{packed::{PackedIndex,IndexedRecords,Change},heap::RecordId};
use std::fs::OpenOptions;
#[test]
fn packed_reopen_and_ranges(){
 let path=std::env::temp_dir().join(format!("nexus-packed-{}",std::process::id()));
 let file=OpenOptions::new().read(true).write(true).create_new(true).open(&path).unwrap();
 let mut entries:Vec<_>=(0..10000u64).map(|i|((i%73).to_be_bytes().to_vec(),RecordId(i))).collect();entries.sort();
 let mut p=PackedIndex::build(file,1000,entries.clone()).unwrap();p.verify_records(entries.clone()).unwrap();drop(p);
 let file=OpenOptions::new().read(true).write(true).open(&path).unwrap();let mut p=PackedIndex::open(file,1000).unwrap();
 let lo=12u64.to_be_bytes();let hi=23u64.to_be_bytes();
 let expected:Vec<_>=entries.iter().filter(|e|e.0.as_slice()>=lo.as_slice()&&e.0.as_slice()<hi.as_slice()).cloned().collect();
 assert_eq!(p.cursor(&lo,&hi).collect::<Result<Vec<_>,_>>().unwrap(),expected);
 assert!(p.verify_records(entries[..9999].to_vec()).is_err());drop(p);std::fs::remove_file(path).unwrap();
}
#[test]
fn atomic_index_changes(){
 let mut s=IndexedRecords::default();s.apply(vec![Change::Put(RecordId(1),vec![1])]).unwrap();
 assert!(s.apply(vec![Change::Put(RecordId(1),vec![2]),Change::Delete(RecordId(9))]).is_err());
 assert_eq!(s.entries().collect::<Vec<_>>(),vec![(vec![1],RecordId(1))]);s.verify().unwrap();
 s.apply(vec![Change::Put(RecordId(1),vec![3]),Change::Put(RecordId(2),vec![3])]).unwrap();s.verify().unwrap();
}
