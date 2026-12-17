use crate::{decode, Error, PageFile, PageId, Result, MAX_PAYLOAD};
use crate::heap::RecordId;
use std::collections::{BTreeMap,BTreeSet};
use std::fs::File;
pub type Entry=(Vec<u8>,RecordId);
const MAX_KEY:usize=512;
fn pack(kind:u8, entries:&[Entry])->Result<Vec<u8>> {
    let mut b=vec![kind,0,0];
    for (k,id) in entries {
        if k.len()>MAX_KEY || b.len()+10+k.len()>MAX_PAYLOAD{return Err(Error::Bounds);}
        b.extend_from_slice(&(k.len() as u16).to_le_bytes());b.extend_from_slice(k);b.extend_from_slice(&id.0.to_le_bytes());
    }
    b[1..3].copy_from_slice(&(entries.len() as u16).to_le_bytes());Ok(b)
}
fn unpack(b:&[u8])->Result<(u8,Vec<Entry>)>{
    if b.len()<3 || b[0]>1{return Err(Error::Corrupt);}
    let n=u16::from_le_bytes([b[1],b[2]]) as usize;
    if n>(b.len()-3)/10{return Err(Error::Corrupt);}
    let mut p=3;let mut v=Vec::with_capacity(n);
    for _ in 0..n{
        if p+2>b.len(){return Err(Error::Corrupt);}
        let k=u16::from_le_bytes([b[p],b[p+1]]) as usize;p+=2;
        if k>MAX_KEY || p+k+8>b.len(){return Err(Error::Corrupt);}
        let key=b[p..p+k].to_vec();p+=k;
        let id=RecordId(u64::from_le_bytes(b[p..p+8].try_into().unwrap()));p+=8;v.push((key,id));
    }
    if p!=b.len() || (b[0]==0 && v.windows(2).any(|w|w[0]>=w[1])) || (b[0]==1 && (v.is_empty() || v.windows(2).any(|w|w[0].0>w[1].0))){return Err(Error::Corrupt);}
    Ok((b[0],v))
}
fn groups(entries:Vec<Entry>)->Vec<Vec<Entry>>{
    let mut groups=vec![];let mut group=vec![];let mut size=3;
    for e in entries{let n=10+e.0.len();if size+n>MAX_PAYLOAD{groups.push(std::mem::take(&mut group));size=3;}size+=n;group.push(e);}
    if !group.is_empty() || groups.is_empty(){groups.push(group);}groups
}
pub struct PackedIndex { pages:PageFile, root:u64, count:u64 }
impl PackedIndex {
    // Builds a new immutable generation; caller owns publication and old generation retention.
    pub fn build(file:File,max_pages:u64,entries:impl IntoIterator<Item=Entry>)->Result<Self>{
        if file.metadata()?.len()!=0{return Err(Error::Bounds);}
        let set:BTreeSet<_>=entries.into_iter().collect();
        if set.iter().any(|e|e.0.len()>MAX_KEY){return Err(Error::Bounds);}
        let mut pages=PageFile::new(file,max_pages)?;let mut slot=0;
        let mut level=vec![];
        for g in groups(set.into_iter().collect()){
            pages.write(PageId{slot,generation:1},&pack(0,&g)?)?;
            level.push((g.last().map(|e|e.0.clone()).unwrap_or_default(),RecordId(slot)));slot+=1;
        }
        while level.len()>1{
            let mut next=vec![];
            for g in groups(level){
                pages.write(PageId{slot,generation:1},&pack(1,&g)?)?;
                next.push((g.last().unwrap().0.clone(),RecordId(slot)));slot+=1;
            }
            level=next;
        }
        pages.sync()?;Ok(Self{pages,root:slot-1,count:slot})
    }
    pub fn open(file:File,max_pages:u64)->Result<Self>{
        let mut pages=PageFile::new(file,max_pages)?;let count=pages.scan()?;
        if count==0{return Err(Error::Corrupt);}
        let mut s=Self{pages,root:count-1,count};s.validate()?;Ok(s)
    }
    fn node(&mut self,slot:u64)->Result<(u8,Vec<Entry>)>{
        if slot>=self.count{return Err(Error::Corrupt);}
        let p=self.pages.read(slot)?;let(id,b)=decode(&p)?;
        if id.generation!=1{return Err(Error::Corrupt);}unpack(b)
    }
    fn validate(&mut self)->Result<()>{
        let mut seen=BTreeSet::new();let mut stack=vec![(self.root,None::<Vec<u8>>,0usize)];
        let mut previous:Option<Entry>=None;let mut depth=None;
        while let Some((slot,max,d))=stack.pop(){
            if !seen.insert(slot){return Err(Error::Corrupt);}
            let(kind,v)=self.node(slot)?;
            if let Some(m)=max{if v.last().map(|e|&e.0)!=Some(&m){return Err(Error::Corrupt);}}
            if kind==0{
                if depth.is_some_and(|x|x!=d){return Err(Error::Corrupt);}depth=Some(d);
                for e in v{if previous.as_ref().is_some_and(|p|p>=&e){return Err(Error::Corrupt);}previous=Some(e);}
            }else{
                for(k,id)in v.into_iter().rev(){if id.0>=slot{return Err(Error::Corrupt);}stack.push((id.0,Some(k),d+1));}
            }
        }
        if seen.len() as u64!=self.count{return Err(Error::Corrupt);}Ok(())
    }
    pub fn cursor<'a>(&'a mut self,lo:&[u8],hi:&[u8])->Cursor<'a>{
        let root=self.root;Cursor{index:self,stack:if lo<hi{vec![root]}else{vec![]},leaf:Vec::new().into_iter(),lo:lo.to_vec(),hi:hi.to_vec(),done:false}
    }
    pub fn verify_records(&mut self,expected:impl IntoIterator<Item=Entry>)->Result<()>{
        let set:BTreeSet<_>=expected.into_iter().collect();
        let mut actual=self.cursor(&[],&vec![255;MAX_KEY+1]);
        for e in set{if actual.next().transpose()?!=Some(e){return Err(Error::Corrupt);}}
        if actual.next().transpose()?.is_some(){return Err(Error::Corrupt);}Ok(())
    }
}
pub struct Cursor<'a>{index:&'a mut PackedIndex,stack:Vec<u64>,leaf:std::vec::IntoIter<Entry>,lo:Vec<u8>,hi:Vec<u8>,done:bool}
impl Iterator for Cursor<'_>{
    type Item=Result<Entry>;
    fn next(&mut self)->Option<Self::Item>{
        if self.done{return None;}
        loop{
            for e in self.leaf.by_ref(){if e.0>=self.hi{self.done=true;return None;}if e.0>=self.lo{return Some(Ok(e));}}
            let slot=self.stack.pop()?;
            match self.index.node(slot){
                Ok((0,v))=>self.leaf=v.into_iter(),
                Ok((_,v))=>{for(k,id)in v.into_iter().rev(){if k>=self.lo{self.stack.push(id.0);}}},
                Err(e)=>{self.done=true;return Some(Err(e));}
            }
        }
    }
}
// In-memory atomic staging of base and derived index; durable commit belongs to WAL.
#[derive(Default)]
pub struct IndexedRecords { records:BTreeMap<RecordId,Vec<u8>>, index:BTreeSet<Entry> }
pub enum Change { Put(RecordId,Vec<u8>), Delete(RecordId) }
impl IndexedRecords{
    pub fn apply(&mut self,changes:Vec<Change>)->Result<()>{
        let mut records=self.records.clone();let mut index=self.index.clone();
        for change in changes{
            match change{
                Change::Put(id,k)=>{if k.len()>MAX_KEY{return Err(Error::Bounds);}if let Some(old)=records.insert(id,k.clone()){index.remove(&(old,id));}index.insert((k,id));}
                Change::Delete(id)=>{let old=records.remove(&id).ok_or(Error::Bounds)?;index.remove(&(old,id));}
            }
        }
        self.records=records;self.index=index;Ok(())
    }
    pub fn verify(&self)->Result<()>{
        let expected:BTreeSet<_>=self.records.iter().map(|(id,k)|(k.clone(),*id)).collect();
        if expected!=self.index{return Err(Error::Corrupt);}Ok(())
    }
    pub fn entries(&self)->impl Iterator<Item=Entry>+'_ {self.index.iter().cloned()}
}
