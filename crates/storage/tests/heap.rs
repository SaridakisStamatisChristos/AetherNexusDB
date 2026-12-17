use nexus_storage::heap::{Heap, RecordId};
use std::{collections::BTreeMap, fs::{File, OpenOptions}, io::{Seek, SeekFrom, Write}};
struct Temp(std::path::PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("nexus-{}-{:?}", std::process::id(), std::thread::current().id()));
        Self(p)
    }
    fn open(&self) -> File { OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&self.0).unwrap() }
}
impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); } }
#[test]
fn differential_reopen() {
    let t = Temp::new();
    let mut h = Heap::open(t.open(), 1024).unwrap();
    let mut model = BTreeMap::new();
    for i in 0u64..128 {
        let v = i.to_le_bytes().to_vec();
        let id = h.insert(&v).unwrap();
        model.insert(id, v);
    }
    for i in 0..128 {
        let id = RecordId(i);
        if i % 3 == 0 { assert!(h.delete(id).unwrap()); model.remove(&id); }
        else { assert!(h.update(id, b"updated").unwrap()); model.insert(id, b"updated".to_vec()); }
    }
    h.sync().unwrap(); drop(h);
    let mut h = Heap::open(t.open(), 1024).unwrap();
    for i in 0..129 { let id = RecordId(i); assert_eq!(h.get(id).unwrap(), model.get(&id).cloned()); }
    assert_eq!(h.insert(b"new").unwrap(), RecordId(128));
    assert!(!h.update(RecordId(0), b"resurrect").unwrap());
}
#[test]
fn corruption_rejected() {
    let t = Temp::new();
    let mut h = Heap::open(t.open(), 10).unwrap();
    h.insert(b"abc").unwrap(); h.sync().unwrap(); drop(h);
    let mut f = t.open(); f.seek(SeekFrom::Start(21)).unwrap(); f.write_all(b"X").unwrap(); drop(f);
    assert!(Heap::open(t.open(), 10).is_err());
}
