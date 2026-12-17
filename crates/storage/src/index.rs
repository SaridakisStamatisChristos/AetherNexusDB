use crate::heap::RecordId;
use std::collections::{BTreeMap, BTreeSet, HashMap};
pub type Key = Vec<u8>;
type Entry = (Key, RecordId);
const FANOUT: usize = 32;
#[derive(Clone, Debug)]
enum Node { Leaf(Vec<Entry>), Branch { children: Vec<Node>, maxima: Vec<Entry> } }
impl Node {
    fn max(&self) -> Option<&Entry> {
        match self { Self::Leaf(v) => v.last(), Self::Branch { maxima, .. } => maxima.last() }
    }
    fn refresh(&mut self) {
        if let Self::Branch { children, maxima } = self {
            *maxima = children.iter().map(|n| n.max().expect("nonempty child").clone()).collect();
        }
    }
    fn insert(&mut self, e: Entry) -> Option<Node> {
        match self {
            Self::Leaf(v) => {
                match v.binary_search(&e) { Ok(_) => return None, Err(i) => v.insert(i,e) }
                if v.len()>FANOUT { return Some(Self::Leaf(v.split_off(v.len()/2))); }
            }
            Self::Branch { children, maxima } => {
                let i=maxima.partition_point(|m| m<&e).min(children.len()-1);
                if let Some(right)=children[i].insert(e) { children.insert(i+1,right); }
                *maxima=children.iter().map(|n| n.max().unwrap().clone()).collect();
                if children.len()>FANOUT {
                    let right=children.split_off(children.len()/2);
                    let right_max=maxima.split_off(children.len());
                    return Some(Self::Branch { children:right,maxima:right_max });
                }
            }
        }
        None
    }
    fn size(&self)->usize { match self { Self::Leaf(v)=>v.len(),Self::Branch{children,..}=>children.len() } }
    fn merge(&mut self, other:Node) {
        match (self,other) {
            (Self::Leaf(a),Self::Leaf(b))=>a.extend(b),
            (Self::Branch{children:a,maxima:am},Self::Branch{children:b,maxima:bm})=>{a.extend(b);am.extend(bm);}
            _=>unreachable!("equal depth siblings"),
        }
    }
    fn remove(&mut self,e:&Entry)->bool {
        match self {
            Self::Leaf(v)=>match v.binary_search(e){Ok(i)=>{v.remove(i);true},Err(_)=>false},
            Self::Branch{children,maxima}=>{
                let i=maxima.partition_point(|m|m<e);
                if i==children.len() || !children[i].remove(e) {return false;}
                if children[i].size()==0 {children.remove(i);}
                else if children.len()>1 {
                    let left=if i>0{i-1}else{i};
                    if children[left].size()+children[left+1].size()<=FANOUT {
                        let right=children.remove(left+1);children[left].merge(right);
                    }
                }
                *maxima=children.iter().map(|n|n.max().unwrap().clone()).collect();
                true
            }
        }
    }
    fn range(&self,lo:&[u8],hi:&[u8],out:&mut Vec<Entry>){
        match self {
            Self::Leaf(v)=>{let i=v.partition_point(|e|e.0.as_slice()<lo);out.extend(v[i..].iter().take_while(|e|e.0.as_slice()<hi).cloned());}
            Self::Branch{children,maxima}=>{
                let i=maxima.partition_point(|e|e.0.as_slice()<lo);
                for (j,c) in children.iter().enumerate().skip(i){c.range(lo,hi,out);if maxima[j].0.as_slice()>=hi{break;}}
            }
        }
    }
}
pub struct OrderedIndex { root:Node }
impl Default for OrderedIndex { fn default()->Self{Self{root:Node::Leaf(Vec::new())}} }
impl OrderedIndex {
    pub fn insert(&mut self,key:Key,id:RecordId){
        if let Some(right)=self.root.insert((key,id)){
            let left=std::mem::replace(&mut self.root,Node::Leaf(Vec::new()));
            self.root=Node::Branch{children:vec![left,right],maxima:Vec::new()};self.root.refresh();
        }
    }
    pub fn remove(&mut self,key:&[u8],id:RecordId)->bool{
        let ok=self.root.remove(&(key.to_vec(),id));
        loop {
            match &mut self.root {
                Node::Branch{children,..} if children.is_empty()=>{self.root=Node::Leaf(Vec::new());break;}
                Node::Branch{children,..} if children.len()==1=>{self.root=children.pop().unwrap();}
                _=>break,
            }
        }
        ok
    }
    pub fn range(&self,lo:&[u8],hi:&[u8])->Vec<Entry>{
        let mut out=Vec::new();if lo<hi{self.root.range(lo,hi,&mut out);}out
    }
}
#[derive(Default)]
pub struct HashIndex(HashMap<Key,BTreeSet<RecordId>>);
impl HashIndex {
    pub fn insert(&mut self,k:Key,id:RecordId){self.0.entry(k).or_default().insert(id);}
    pub fn get(&self,k:&[u8])->Vec<RecordId>{self.0.get(k).into_iter().flatten().copied().collect()}
    pub fn remove(&mut self,k:&[u8],id:RecordId)->bool{
        let Some(v)=self.0.get_mut(k) else{return false;};let ok=v.remove(&id);if v.is_empty(){self.0.remove(k);}ok
    }
}
#[derive(Default)]
pub struct RadixIndex { children:BTreeMap<u8,RadixIndex>, ids:BTreeSet<RecordId> }
impl RadixIndex {
    pub fn insert(&mut self,k:&[u8],id:RecordId){let mut n=self;for b in k{n=n.children.entry(*b).or_default();}n.ids.insert(id);}
    pub fn get(&self,k:&[u8])->Vec<RecordId>{let mut n=self;for b in k{match n.children.get(b){Some(c)=>n=c,None=>return Vec::new()}}n.ids.iter().copied().collect()}
    pub fn remove(&mut self,k:&[u8],id:RecordId)->bool{let mut n=self;for b in k{match n.children.get_mut(b){Some(c)=>n=c,None=>return false}}n.ids.remove(&id)}
}
#[derive(Default,Clone,Debug,PartialEq,Eq)]
pub struct Bitmap(BTreeMap<u64,u64>);
impl Bitmap {
    pub fn insert(&mut self,id:RecordId){*self.0.entry(id.0/64).or_default()|=1<<(id.0%64);}
    pub fn remove(&mut self,id:RecordId){if let Some(w)=self.0.get_mut(&(id.0/64)){*w&=!(1<<(id.0%64));if *w==0{self.0.remove(&(id.0/64));}}}
    pub fn contains(&self,id:RecordId)->bool{self.0.get(&(id.0/64)).is_some_and(|w|w&(1<<(id.0%64))!=0)}
    pub fn union(&self,b:&Self)->Self{let mut r=self.clone();for(k,v)in &b.0{*r.0.entry(*k).or_default()|=*v;}r}
    pub fn intersection(&self,b:&Self)->Self{Self(self.0.iter().filter_map(|(k,v)|{let w=*v&b.0.get(k).copied().unwrap_or(0);(w!=0).then_some((*k,w))}).collect())}
    pub fn difference(&self,b:&Self)->Self{Self(self.0.iter().filter_map(|(k,v)|{let w=*v&!b.0.get(k).copied().unwrap_or(0);(w!=0).then_some((*k,w))}).collect())}
}
