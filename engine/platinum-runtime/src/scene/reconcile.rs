//! C2a: bounded sorted snapshot reconciliation. Diagnostic oracle path, not
//! the final event-driven producer. O(previous + current), no heap growth.
use super::{Record,index::{Change,MAX_CHANGES}};
use super::super::memory::{Budget,Class,Error as MemError,typed::Scratch};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Unsorted,Capacity}
#[derive(Clone,Copy,Debug,Default,Eq,PartialEq)]
pub struct Counts{pub inserted:usize,pub updated:usize,pub removed:usize,pub unchanged:usize}
pub struct Delta<'a>{pub counts:Counts,pub changes:&'a[Change]}
pub struct Reconciler{scratch:Scratch<Change>}
impl Reconciler{
    pub fn new(b:&Budget,capacity:usize)->Result<Self,MemError>{
        if !(1..=MAX_CHANGES).contains(&capacity){return Err(MemError::InvalidConfig);}
        Ok(Self{scratch:Scratch::new(b,Class::Frame,capacity,Change::Remove(Record::EMPTY.id))?})
    }
    /// Sorted unique records from the same observation stream. Overflow
    /// yields no usable prefix; caller uses a fresh full baseline instead.
    /// Validation of finite values and space is still the scene contract.
    pub fn compare(&mut self,old:&[Record],new:&[Record])->Result<Delta<'_>,Error>{
        if old.windows(2).any(|w|w[0].id>=w[1].id)||new.windows(2).any(|w|w[0].id>=w[1].id){return Err(Error::Unsorted);}
        let(mut i,mut j,mut n)=(0,0,0);let mut counts=Counts::default();
        let out=self.scratch.write();
        while i<old.len()||j<new.len(){
            let change=match(old.get(i),new.get(j)){
                (Some(a),Some(b)) if a.id==b.id=>{i+=1;j+=1;if a==b{counts.unchanged+=1;continue;}counts.updated+=1;Change::Upsert(*b)},
                (Some(a),Some(b)) if a.id<b.id=>{i+=1;counts.removed+=1;Change::Remove(a.id)},
                (Some(_),Some(b))=>{j+=1;counts.inserted+=1;Change::Upsert(*b)},
                (Some(a),None)=>{i+=1;counts.removed+=1;Change::Remove(a.id)},
                (None,Some(b))=>{j+=1;counts.inserted+=1;Change::Upsert(*b)},
                (None,None)=>unreachable!(),
            };
            if n==out.len(){return Err(Error::Capacity);}
            out[n]=change;n+=1;
        }
        Ok(Delta{counts,changes:&out[..n]})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{tests::{budget,active,header,record},integration::{Bridge,Mode}};
    #[test] fn sorted_mixed_updates_and_unchanged(){
        let b=budget();let mut d=Reconciler::new(&b,8).unwrap();let mut r=record(3,0);r.pose_revision=7;
        let x=d.compare(&[record(1,0),record(3,0),record(5,0)],&[record(2,0),r,record(5,0)]).unwrap();
        assert_eq!(x.counts,Counts{inserted:1,updated:1,removed:1,unchanged:1});
        assert_eq!(x.changes,[Change::Remove(record(1,0).id),Change::Upsert(record(2,0)),Change::Upsert(r)]);
    }
    #[test] fn overflow_and_invalid_order_then_reuse(){
        let b=budget();let mut d=Reconciler::new(&b,1).unwrap();
        assert!(matches!(d.compare(&[],&[record(1,0),record(2,0)]),Err(Error::Capacity)));
        assert!(matches!(d.compare(&[record(2,0),record(1,0)],&[]),Err(Error::Unsorted)));
        assert!(matches!(d.compare(&[],&[record(1,0),record(1,0)]),Err(Error::Unsorted)));
        assert_eq!(d.compare(&[],&[record(3,0)]).unwrap().changes,[Change::Upsert(record(3,0))]);
        assert!(d.compare(&[],&[]).unwrap().changes.is_empty());
    }
    #[test] fn exhaustive_membership_and_exact_consumer_parity(){
        let b=budget();let rt=active();let mut a=Bridge::new(&b,8,8,2).unwrap();let mut d=Reconciler::new(&b,8).unwrap();
        let charge=b.snapshot().current;let mut rev=0;
        for x in 0..16u32{for y in 0..16u32{
            let old:Vec<_>=(0..4).filter(|i|x&(1<<i)!=0).map(|i|record(i+1,0)).collect();
            let new:Vec<_>=(0..4).filter(|i|y&(1<<i)!=0).map(|i|{let mut r=record(i+1,0);r.pose_revision=u64::from((x+y+i)%2);r}).collect();
            rev+=1;let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(rev),&old).unwrap();
            a.withdraw_presentation();assert!(a.presentation(&rt).is_err());assert!(!a.needs_baseline(&rt));
            rev+=1;let cap=a.begin(&rt,Mode::Playing,true).unwrap();let delta=d.compare(&old,&new).unwrap();
            assert_eq!(delta.counts.unchanged+delta.counts.updated+delta.counts.removed,old.len());
            assert_eq!(delta.counts.unchanged+delta.counts.updated+delta.counts.inserted,new.len());
            a.commit_delta(&rt,cap,header(rev),delta.changes).unwrap();
            assert_eq!(a.presentation(&rt).unwrap().records,new.as_slice());
            assert_eq!(b.snapshot().current,charge);
        }}
        drop(d);drop(a);assert_eq!(b.snapshot().current,0);
    }
}
