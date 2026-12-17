use nexus_storage::{buffer::{Allocator, Backend, Pool}, PageId, Result, Error};
use std::collections::HashMap;
#[derive(Default)]
struct Mem { data: HashMap<PageId, Vec<u8>>, barrier: bool }
impl Backend for Mem {
    fn load(&mut self, id: PageId) -> Result<Vec<u8>> { Ok(self.data.get(&id).cloned().unwrap_or(vec![0;8])) }
    fn before_flush(&mut self, _: u64) -> Result<()> { self.barrier = true; Ok(()) }
    fn store(&mut self, id: PageId, data: &[u8]) -> Result<()> {
        if !self.barrier { return Err(Error::Corrupt); }
        self.barrier = false; self.data.insert(id,data.to_vec()); Ok(())
    }
}
fn id(slot:u64)->PageId { PageId { slot, generation:1 } }
#[test]
fn pin_eviction_and_flush() {
    let p=Pool::new(Mem::default(),1).unwrap();
    let a=p.pin(id(0)).unwrap();
    a.modify(1,|v| v[0]=42).unwrap();
    assert!(p.pin(id(1)).is_err());
    drop(a); drop(p.pin(id(1)).unwrap());
    assert_eq!(p.pin(id(0)).unwrap().read().unwrap()[0],42);
    assert_eq!(p.stats().unwrap().2,1);
}
#[test]
fn concurrent_updates() {
    let p=Pool::new(Mem::default(),2).unwrap();
    let threads:Vec<_>=(0..8).map(|_| { let p=p.clone(); std::thread::spawn(move || {
        for _ in 0..100 { p.pin(id(0)).unwrap().modify(1,|v| {
            let n=u64::from_le_bytes(v.as_slice().try_into().unwrap()); *v=(n+1).to_le_bytes().to_vec();
        }).unwrap(); }
    }) }).collect();
    for t in threads { t.join().unwrap(); }
    assert_eq!(p.pin(id(0)).unwrap().read().unwrap(),800u64.to_le_bytes());
    p.flush().unwrap();
}
#[test]
fn generation_reuse() {
    let mut a=Allocator::new(2);
    let x=a.allocate().unwrap(); let y=a.allocate().unwrap();
    assert!(a.allocate().is_err()); a.release(x).unwrap();
    assert!(a.release(x).is_err());
    let z=a.allocate().unwrap(); assert_eq!(z.slot,x.slot); assert_ne!(z.generation,x.generation);
    assert_ne!(z.slot,y.slot); assert!(a.release(x).is_err());
}
