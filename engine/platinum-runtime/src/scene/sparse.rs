//! C2c1: bounded candidate-driven reconciliation for rigid placed visuals.
//! Only the selected FormIDs are resolved. Previous rows must be a validated
//! committed snapshot sorted by full VisualId; other identity kinds untouched.
//! A complete candidate set and complete final per-reference observation are
//! source obligations, not something this algorithm can independently prove.
use super::{Record,IdentityKind,Space,MAX_RECORDS,candidates::Candidates,index::{Change,MAX_CHANGES}};
use super::super::memory::{Budget,Class,Error as MemError,typed::Scratch};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Incomplete,ReferenceCapacity,WorkLimit,ObservationUnavailable,InvalidObservation,ChangeCapacity}
#[derive(Clone,Copy,Debug,Default,Eq,PartialEq)]
pub struct Counts{pub references:usize,pub prior:usize,pub observed:usize,pub inserted:usize,pub updated:usize,pub removed:usize,pub unchanged:usize}
pub struct Plan<'a>{pub counts:Counts,pub changes:&'a[Change]}
pub struct Sparse{
    refs:Scratch<u32>,rows:Scratch<Record>,out:Scratch<Change>,max_work:usize,
}
impl Sparse{
    /// Bound both number of queried references and total old+new visual
    /// parts visited; a large fanout cannot monopolize the owner indefinitely.
    /// One preallocated per-reference row buffer, no heap growth on resolve.
    pub fn new(b:&Budget,max_refs:usize,max_parts:usize,max_changes:usize,max_work:usize)->Result<Self,MemError>{
        if !(1..=MAX_RECORDS).contains(&max_refs)||!(1..=MAX_RECORDS).contains(&max_parts)||
            !(1..=MAX_CHANGES).contains(&max_changes)||!(1..=MAX_RECORDS*2).contains(&max_work){return Err(MemError::InvalidConfig);}
        Ok(Self{refs:Scratch::new(b,Class::Frame,max_refs,0)?,
            rows:Scratch::new(b,Class::Frame,max_parts,Record::EMPTY)?,
            out:Scratch::new(b,Class::Frame,max_changes,Change::Remove(Record::EMPTY.id))?,max_work})
    }
    /// Callback must fill exactly the returned prefix with all currently
    /// eligible placed visual parts for this reference, sorted by VisualId.
    /// Ok(0) is authoritative absence, not a failed lookup or pending load.
    /// Err means unavailable or incomplete: abandon the whole sparse plan.
    /// Callback must honor the supplied bound and avoid mutating committed
    /// state; staging identity/assets requires an adapter transaction.
    /// The prior snapshot is trusted sorted validated input; no whole-scene
    /// verification here. Final change IDs ordered, unique, never partial.
    pub fn resolve(&mut self,candidates:&Candidates,prior:&[Record],space:Space,
        mut observe:impl FnMut(u32,&mut [Record])->Result<usize,()>) -> Result<Plan<'_>,Error>{
        if candidates.incomplete(){return Err(Error::Incomplete);}
        let n=candidates.len();
        if n>self.refs.read().len(){return Err(Error::ReferenceCapacity);}
        if !space.valid(){return Err(Error::InvalidObservation);}
        let refs=&mut self.refs.write()[..n];
        for (dst,id) in refs.iter_mut().zip(candidates.iter().map_err(|_|Error::Incomplete)?){*dst=id;}
        refs.sort_unstable();
        let rows=self.rows.write();let out=self.out.write();
        let mut counts=Counts::default();let mut used=0usize;
        for &reference in refs.iter(){
            // Kind precedes reference in the canonical sort. Do not alias a
            // created or scene-only record with an identical numeric ID.
            let group=(IdentityKind::Placed,reference);
            let first=prior.partition_point(|r|(r.id.kind,r.id.reference)<group);
            let last=prior.partition_point(|r|(r.id.kind,r.id.reference)<=group);
            let old=&prior[first..last];
            let remaining=self.max_work.checked_sub(counts.prior+counts.observed+old.len()).ok_or(Error::WorkLimit)?;
            let limit=remaining.min(rows.len());
            let observed=observe(reference,&mut rows[..limit]).map_err(|_|Error::ObservationUnavailable)?;
            if observed>limit{return Err(Error::WorkLimit);}
            let new=&rows[..observed];
            if new.iter().any(|r|r.id.kind!=IdentityKind::Placed||r.id.reference!=reference||!r.valid(space))||
                new.windows(2).any(|w|w[0].id>=w[1].id){return Err(Error::InvalidObservation);}
            counts.references+=1;counts.prior+=old.len();counts.observed+=new.len();
            let(mut i,mut j)=(0,0);
            while i<old.len()||j<new.len(){
                let change=match(old.get(i),new.get(j)){
                    (Some(a),Some(b)) if a.id==b.id=>{i+=1;j+=1;if a==b{counts.unchanged+=1;continue;}counts.updated+=1;Change::Upsert(*b)},
                    (Some(a),Some(b)) if a.id<b.id=>{i+=1;counts.removed+=1;Change::Remove(a.id)},
                    (Some(_),Some(b))=>{j+=1;counts.inserted+=1;Change::Upsert(*b)},
                    (Some(a),None)=>{i+=1;counts.removed+=1;Change::Remove(a.id)},
                    (None,Some(b))=>{j+=1;counts.inserted+=1;Change::Upsert(*b)},
                    (None,None)=>unreachable!(),
                };
                if used==out.len(){return Err(Error::ChangeCapacity);}
                out[used]=change;used+=1;
            }
        }
        Ok(Plan{counts,changes:&out[..used]})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{tests::{budget,active,header,record},integration::{Bridge,Mode},reconcile::Reconciler};
    fn fill(reference:u32,rows:&mut [Record],source:&[Record])->Result<usize,()>{
        let mut n=0;
        for r in source.iter().filter(|r|r.id.kind==IdentityKind::Placed&&r.id.reference==reference){
            *rows.get_mut(n).ok_or(())?=*r;n+=1;
        }Ok(n)
    }
    #[test] fn sparse_multipart_update_matches_full_and_leaves_other_kinds(){
        let b=budget();let rt=active();let mut c=Candidates::new(&b,8).unwrap();let mut s=Sparse::new(&b,8,8,8,32).unwrap();
        let mut other=record(2,0);other.id.kind=IdentityKind::Created;other.id.incarnation=1;
        let old=[record(1,0),record(2,0),record(2,1),record(3,0),other];
        let mut changed=record(2,1);changed.pose_revision=1;
        let new=[record(1,0),changed,record(2,2),record(3,0),record(5,0),other];
        c.note(5).unwrap();c.note(2).unwrap();c.note(2).unwrap();
        let mut visited=Vec::new();
        let plan=s.resolve(&c,&old,header(1).space,|id,rows|{visited.push(id);fill(id,rows,&new)}).unwrap();
        assert_eq!(visited,[2,5]);assert_eq!(plan.counts,Counts{references:2,prior:2,observed:3,inserted:2,updated:1,removed:1,unchanged:0});
        let mut full=Reconciler::new(&b,8).unwrap();assert_eq!(plan.changes,full.compare(&old,&new).unwrap().changes);
        let mut bridge=Bridge::new(&b,8,8,2).unwrap();let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();bridge.commit_full(&rt,cap,header(1),&old).unwrap();
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();bridge.commit_delta(&rt,cap,header(2),plan.changes).unwrap();
        assert_eq!(bridge.presentation(&rt).unwrap().records,new.as_slice());
    }
    #[test] fn empty_candidate_set_requires_no_source_calls(){
        let b=budget();let c=Candidates::new(&b,4).unwrap();let mut s=Sparse::new(&b,4,2,4,8).unwrap();
        let p=s.resolve(&c,&[record(1,0)],header(1).space,|_,_|panic!("empty candidate set")).unwrap();
        assert_eq!(p.counts,Counts::default());assert!(p.changes.is_empty());
    }
    #[test] fn fail_closed_for_unavailable_invalid_and_bounded_work(){
        let b=budget();let mut c=Candidates::new(&b,4).unwrap();let mut s=Sparse::new(&b,1,2,1,3).unwrap();
        c.note(1).unwrap();c.note(2).unwrap();assert!(matches!(s.resolve(&c,&[],header(1).space,|_,_|panic!()),Err(Error::ReferenceCapacity)));
        c.clear();c.note(1).unwrap();c.invalidate();assert!(matches!(s.resolve(&c,&[],header(1).space,|_,_|panic!()),Err(Error::Incomplete)));
        c.clear();c.note(1).unwrap();let space=header(1).space;
        assert!(matches!(s.resolve(&c,&[],space,|_,_|Err(())),Err(Error::ObservationUnavailable)));
        assert!(matches!(s.resolve(&c,&[],space,|_,r|{r[0]=record(2,0);Ok(1)}),Err(Error::InvalidObservation)));
        assert!(matches!(s.resolve(&c,&[],space,|_,r|{r[0]=record(1,0);r[1]=record(1,0);Ok(2)}),Err(Error::InvalidObservation)));
        assert!(matches!(s.resolve(&c,&[],space,|_,_|Ok(3)),Err(Error::WorkLimit)));
        assert!(matches!(s.resolve(&c,&[record(1,0),record(1,1),record(1,2),record(1,3)],space,|_,_|panic!()),Err(Error::WorkLimit)));
        assert!(matches!(s.resolve(&c,&[record(1,0),record(1,1)],space,|_,_|Ok(0)),Err(Error::ChangeCapacity)));
        assert_eq!(s.resolve(&c,&[record(1,0)],space,|_,_|Ok(0)).unwrap().changes,[Change::Remove(record(1,0).id)]);
    }
    #[test] fn deterministic_sparse_changes_match_full_oracle_and_fixed_memory(){
        let b=budget();let mut c=Candidates::new(&b,16).unwrap();let mut s=Sparse::new(&b,16,4,64,128).unwrap();let mut full=Reconciler::new(&b,64).unwrap();
        let charge=b.snapshot().current;let mut rng=31u64;let mut old:Vec<Record>=Vec::new();
        for reference in 1..=16{old.push(record(reference,0));old.push(record(reference,1));}
        for _ in 0..1024{
            c.clear();rng=rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let a=((rng>>32)%16+1)as u32;let z=((rng>>40)%16+1)as u32;c.note(a).unwrap();c.note(z).unwrap();
            let mut new:Vec<_>=old.iter().copied().filter(|r|!c.contains(r.id.reference)).collect();
            for reference in [a,z]{if reference==z&&a==z&&new.iter().any(|r|r.id.reference==z){continue;}
                for part in 0..3{if (rng>>(part+reference%16))&1!=0{let mut r=record(reference,part);r.pose_revision=rng;new.push(r);}}
            }
            new.sort_unstable_by_key(|r|r.id);new.dedup_by_key(|r|r.id);
            let p=s.resolve(&c,&old,header(1).space,|id,rows|fill(id,rows,&new)).unwrap();
            assert_eq!(p.changes,full.compare(&old,&new).unwrap().changes);
            assert_eq!(p.counts.unchanged+p.counts.updated+p.counts.removed,p.counts.prior);
            assert_eq!(p.counts.unchanged+p.counts.updated+p.counts.inserted,p.counts.observed);
            assert_eq!(b.snapshot().current,charge);old=new;
        }
        drop(full);drop(s);drop(c);assert_eq!(b.snapshot().current,0);
    }
}
