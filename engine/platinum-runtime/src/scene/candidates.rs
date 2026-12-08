//! Bounded reference-level candidate collection for producer coverage audits.
//! Exact nonzero FormID, not a visual identity or authoritative presence.
//! Coalescing is safe only for final-state discovery, not lifetime events.
use super::MAX_RECORDS;
use super::super::memory::{Budget,Class,Error as MemError,typed::Scratch};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Invalid,Capacity,Incomplete}
pub struct Candidates{slots:Scratch<u32>,occupied:Scratch<usize>,limit:usize,len:usize,incomplete:bool}
fn bucket(id:u32,mask:usize)->usize{
    let x=u64::from(id).wrapping_add(0x9e3779b97f4a7c15);
    let x=(x^(x>>30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let x=(x^(x>>27)).wrapping_mul(0x94d049bb133111eb);
    (x^(x>>31))as usize&mask
}
impl Candidates{
    pub fn new(b:&Budget,limit:usize)->Result<Self,MemError>{
        if !(1..=MAX_RECORDS).contains(&limit){return Err(MemError::InvalidConfig);}
        Ok(Self{slots:Scratch::new(b,Class::Frame,(limit*2).next_power_of_two(),0)?,occupied:Scratch::new(b,Class::Frame,limit,0)?,limit,len:0,incomplete:false})
    }
    pub fn len(&self)->usize{self.len}
    pub fn is_empty(&self)->bool{self.len==0}
    pub fn incomplete(&self)->bool{self.incomplete}
    pub fn invalidate(&mut self){self.incomplete=true;}
    fn locate(&self,id:u32)->Result<usize,usize>{
        let rows=self.slots.read();let mask=rows.len()-1;let start=bucket(id,mask);
        for n in 0..rows.len(){let p=(start+n)&mask;
            if rows[p]==0{return Err(p);}
            if rows[p]==id{return Ok(p);}
        }unreachable!("at most half occupied")
    }
    pub fn note(&mut self,id:u32)->Result<bool,Error>{
        if self.incomplete{return Err(Error::Incomplete);}
        if id==0{self.invalidate();return Err(Error::Invalid);}
        match self.locate(id){
            Ok(_)=>Ok(false),
            Err(p)=>{if self.len==self.limit{self.invalidate();return Err(Error::Capacity);}
                self.slots.write()[p]=id;self.occupied.write()[self.len]=p;self.len+=1;Ok(true)}
        }
    }
    /// Even a known positive entry must not be used as proof of a complete
    /// set after overflow or a producer gap.
    pub fn contains(&self,id:u32)->bool{id!=0&&!self.incomplete&&self.locate(id).is_ok()}
    /// Iterate only occupied slots, in first-notice order. No full-capacity
    /// scan. Incomplete input never exposes a usable partial candidate set.
    pub fn iter(&self)->Result<impl Iterator<Item=u32>+'_ ,Error>{
        if self.incomplete{return Err(Error::Incomplete);}
        let slots=self.slots.read();
        Ok(self.occupied.read()[..self.len].iter().map(move |&p|slots[p]))
    }
    /// Reset only at fresh baseline or after full committed observation.
    /// All occupied slots are cleared together, so no backshift is needed.
    pub fn clear(&mut self){
        let slots=self.slots.write();
        for &p in &self.occupied.read()[..self.len]{slots[p]=0;}
        self.len=0;self.incomplete=false;
    }
}
#[cfg(test)]
mod tests{
    use super::*;use super::super::tests::budget;
    #[test] fn duplicates_do_not_consume_capacity(){
        let b=budget();let mut c=Candidates::new(&b,2).unwrap();let bytes=b.snapshot().current;
        for _ in 0..4096{c.note(7).unwrap();}assert_eq!(c.len(),1);
        assert_eq!(c.note(0xff000007),Ok(true));assert!(c.contains(7));assert!(c.contains(0xff000007));
        assert_eq!(c.note(7),Ok(false));assert_eq!(c.note(8),Err(Error::Capacity));
        assert!(c.incomplete());assert!(!c.contains(7));assert_eq!(c.note(7),Err(Error::Incomplete));
        c.clear();assert!(c.is_empty());assert!(c.note(8).unwrap());assert_eq!(b.snapshot().current,bytes);
        drop(c);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn collision_wrap_and_reset(){
        let b=budget();let mut c=Candidates::new(&b,8).unwrap();
        let ids:Vec<_>=(1..10000).filter(|&id|bucket(id,15)==15).take(8).collect();
        for &id in &ids{assert!(c.note(id).unwrap());}for &id in &ids{assert!(c.contains(id));}
        assert!(!c.contains(0));assert_eq!(c.iter().unwrap().collect::<Vec<_>>(),ids);c.invalidate();assert!(!c.contains(ids[0]));assert!(matches!(c.iter(),Err(Error::Incomplete)));c.clear();assert_eq!(c.iter().unwrap().count(),0);
        assert_eq!(c.note(0),Err(Error::Invalid));c.clear();assert!(c.note(u32::MAX).unwrap());assert!(c.contains(u32::MAX));
    }
    #[test] fn mixed_source_notices_match_exact_reference_oracle(){
        let b=budget();let mut c=Candidates::new(&b,256).unwrap();
        let mut expected=std::collections::BTreeSet::new();let mut rng=9u64;
        for i in 0..8192{
            rng=rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let id=((rng>>32)%256+1)as u32;
            assert_eq!(c.note(id).unwrap(),expected.insert(id));
            if i%127==0{for k in 1..=256{assert_eq!(c.contains(k),expected.contains(&k));}assert_eq!(c.len(),expected.len());}
        }
    }
}
