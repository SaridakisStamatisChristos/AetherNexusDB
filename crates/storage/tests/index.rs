use nexus_storage::{heap::RecordId,index::{OrderedIndex,HashIndex,RadixIndex,Bitmap}};
use std::collections::BTreeSet;
#[test]
fn ordered_differential(){
 let mut idx=OrderedIndex::default();let mut oracle=BTreeSet::new();
 for i in 0..5000u64{let k=((i*7919)%257).to_be_bytes().to_vec();idx.insert(k.clone(),RecordId(i));oracle.insert((k,RecordId(i)));}
 for i in (0..5000u64).step_by(3){let k=((i*7919)%257).to_be_bytes().to_vec();assert_eq!(idx.remove(&k,RecordId(i)),oracle.remove(&(k,RecordId(i))));}
 for lo in (0..257u64).step_by(7){let hi=lo+19;let a=lo.to_be_bytes();let b=hi.to_be_bytes();assert_eq!(idx.range(&a,&b),oracle.iter().filter(|e|e.0.as_slice()>=a.as_slice()&&e.0.as_slice()<b.as_slice()).cloned().collect::<Vec<_>>());}
 for (k,id) in oracle{assert!(idx.remove(&k,id));}assert!(idx.range(&[],&[255]).is_empty());
}
#[test]
fn lookup_and_bitmap(){
 let mut h=HashIndex::default();let mut r=RadixIndex::default();let mut a=Bitmap::default();let mut b=Bitmap::default();
 for i in 0..1000{let k=vec![(i%7)as u8];h.insert(k.clone(),RecordId(i));r.insert(&k,RecordId(i));if i%2==0{a.insert(RecordId(i));}if i%3==0{b.insert(RecordId(i));}}
 for k in 0..7{assert_eq!(h.get(&[k]),r.get(&[k]));}
 assert!(h.remove(&[0],RecordId(0)));assert!(r.remove(&[0],RecordId(0)));assert_eq!(h.get(&[0]),r.get(&[0]));
 let u=a.union(&b);let n=a.intersection(&b);let d=a.difference(&b);
 for i in 0..1000{assert_eq!(u.contains(RecordId(i)),i%2==0||i%3==0);assert_eq!(n.contains(RecordId(i)),i%6==0);assert_eq!(d.contains(RecordId(i)),i%2==0&&i%3!=0);}
}
