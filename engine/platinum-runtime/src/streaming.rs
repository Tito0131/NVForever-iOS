//! Fixed-memory sample credit and retry policy. No wall clock or ECS dependency.
#[derive(Clone,Copy,Debug)]
pub struct Credits{remaining:u8}
impl Credits{
    pub const fn new(n:u8)->Self{Self{remaining:n}}
    pub fn refill(&mut self,n:u8){self.remaining=n;}
    pub fn take(&mut self)->bool{if self.remaining==0{return false;}self.remaining-=1;true}
}
/// Failed or recently attempted exact keys back off for a bounded number of
/// successful scene samples. Old slots are overwritten; no heap growth.
pub struct RetryWindow<K:Copy+Eq,const N:usize>{items:[Option<(K,u64)>;N],next:usize}
impl<K:Copy+Eq,const N:usize> RetryWindow<K,N>{
    pub fn new()->Self{Self{items:[None;N],next:0}}
    pub fn allows(&self,key:K,sample:u64)->bool{!self.items.iter().flatten().any(|&(k,until)|k==key&&sample<until)}
    pub fn record(&mut self,key:K,sample:u64,delay:u64){
        if N==0{return;}
        let until=sample.saturating_add(delay);
        if let Some(e)=self.items.iter_mut().find(|e|e.is_some_and(|(k,_)|k==key)){*e=Some((key,until));return;}
        self.items[self.next]=Some((key,until));self.next=(self.next+1)%N;
    }
    pub fn clear(&mut self){self.items.fill(None);self.next=0;}
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn credits_replenish_without_accumulating(){
        let mut c=Credits::new(2);assert!(c.take());assert!(c.take());assert!(!c.take());
        for _ in 0..300{c.refill(1);assert!(c.take());assert!(!c.take());}
        c.refill(3);c.refill(1);assert!(c.take());assert!(!c.take());
    }
    #[test]fn exact_keys_back_off_and_storage_remains_bounded(){
        let mut w=RetryWindow::<(u64,u32),2>::new();
        w.record((1,1),10,8);assert!(!w.allows((1,1),17));assert!(w.allows((1,1),18));assert!(w.allows((1,2),11));
        w.record((2,1),11,8);w.record((3,1),12,8);assert!(w.allows((1,1),13));assert!(!w.allows((3,1),13));
        w.record((3,1),14,8);assert!(!w.allows((3,1),21));w.clear();assert!(w.allows((3,1),15));
    }
}
