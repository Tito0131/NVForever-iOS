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
/// Bounded nearest distinct keys; ties retain the earlier observation.
pub struct Nearest<K:Copy+Eq,const N:usize>{keys:[Option<K>;N],distances:[f64;N]}
impl<K:Copy+Eq,const N:usize> Nearest<K,N>{
    pub fn new()->Self{Self{keys:[None;N],distances:[f64::INFINITY;N]}}
    pub fn offer(&mut self,key:K,distance:f64){
        if !distance.is_finite()||distance<0.{return;}
        let slot=self.keys.iter().position(|v|*v==Some(key)).or_else(||self.distances.iter().enumerate().max_by(|a,b|a.1.total_cmp(b.1)).map(|(i,_)|i));
        if let Some(i)=slot{if distance<self.distances[i]{self.keys[i]=Some(key);self.distances[i]=distance;}}
    }
    pub fn contains(&self,key:K)->bool{self.keys.contains(&Some(key))}
    pub fn distance(&self,key:K)->Option<f64>{self.keys.iter().position(|v|*v==Some(key)).map(|i|self.distances[i])}
    pub fn ordered(&self)->[Option<K>;N]{
        let mut order:[usize;N]=std::array::from_fn(|i|i);
        order.sort_unstable_by(|&a,&b|self.distances[a].total_cmp(&self.distances[b]).then(a.cmp(&b)));
        order.map(|i|self.keys[i])
    }
}
/// A fixed-size handoff of publication identities, never of borrowed source
/// bytes. Exactly one Added in the owner's event drain authorizes recovery;
/// a conflicting notification or another event makes that identity ambiguous.
pub struct PublicationBatch<K:Copy+Eq,V:Copy+Eq,const N:usize>{items:[Option<(K,V,u8)>;N]}
impl<K:Copy+Eq,V:Copy+Eq,const N:usize> PublicationBatch<K,V,N>{
    pub const fn new()->Self{Self{items:[None;N]}}
    pub fn push(&mut self,key:K,value:V)->bool{
        if let Some((_,v,state))=self.items.iter_mut().flatten().find(|(k,_,_)|*k==key){
            if *v!=value{*state=2;}return true;
        }
        if let Some(slot)=self.items.iter_mut().find(|v|v.is_none()){*slot=Some((key,value,0));true}else{false}
    }
    pub fn event(&mut self,key:K,added:bool){
        if let Some((_,_,state))=self.items.iter_mut().flatten().find(|(k,_,_)|*k==key){*state=if added&&*state==0{1}else{2};}
    }
    pub fn is_empty(&self)->bool{self.items.iter().all(Option::is_none)}
    pub fn accepted(&self)->impl Iterator<Item=(K,V)>+'_{
        self.items.iter().flatten().filter(|(_,_,state)|*state==1).map(|&(k,v,_)|(k,v))
    }
}
#[cfg(test)]
mod tests{
    #[test]fn publication_requires_one_exact_added_and_fails_closed(){
        let mut b=PublicationBatch::<u32,u32,5>::new();assert!(b.is_empty());
        assert!(b.push(1,11));assert!(b.push(2,22));assert!(b.push(3,33));assert!(b.push(4,44));assert!(b.push(5,55));assert!(!b.push(6,66));
        b.event(1,true);b.event(2,true);b.event(2,false);b.event(3,false);b.event(3,true);b.event(4,true);b.event(4,true);
        assert_eq!(b.accepted().collect::<Vec<_>>(),vec![(1,11)]);
        b.push(1,99);assert_eq!(b.accepted().count(),0);
        let mut c=PublicationBatch::<u32,u32,1>::new();c.push(1,11);c.push(1,11);c.event(1,true);assert_eq!(c.accepted().next(),Some((1,11)));
    }
    #[test]fn nearest_distinct_keys_are_bounded_and_ranked(){
        let mut n=Nearest::<u32,2>::new();
        n.offer(1,9.);n.offer(2,5.);n.offer(3,10.);n.offer(1,2.);
        assert_eq!(n.ordered(),[Some(1),Some(2)]);
        n.offer(3,1.);n.offer(4,f64::NAN);n.offer(4,-1.);
        assert_eq!(n.ordered(),[Some(3),Some(1)]);
        assert!(n.contains(3));assert_eq!(n.distance(1),Some(2.));
        let mut zero=Nearest::<u32,0>::new();zero.offer(1,1.);assert_eq!(zero.ordered(),[]);
    }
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
