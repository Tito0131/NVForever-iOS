//! Checked immutable snapshot range submission to persistent CPU workers.
//! Trusted kernels use SceneJob::records, never raw backing-capacity reads.
use super::{Snapshot,Record};
use super::super::{Runtime,memory::typed::ReadLease,scheduler::{Pool,Lane,BatchHandle,Error,Context,JobError,MAX_BATCH}};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Range{pub start:u32,pub count:u32}
#[derive(Clone,Copy)]
pub struct SceneJob{start:u32,count:u32,limit:u32}
impl SceneJob{
    pub fn records(self,ctx:Option<&Context>)->Result<&[Record],JobError>{
        let data=ReadLease::<Record>::read_context(ctx.ok_or(JobError::Failed)?).ok_or(JobError::Failed)?;
        let prefix=data.get(..self.limit as usize).ok_or(JobError::Failed)?;
        let end=(self.start as usize).checked_add(self.count as usize).ok_or(JobError::Failed)?;
        if self.count==0{return Err(JobError::Failed);}
        prefix.get(self.start as usize..end).ok_or(JobError::Failed)
    }
}
impl Snapshot{
    /// No per-job heap allocation, no record copies. Validate the whole batch
    /// before admission. Overlapping ranges are allowed for read-only kernels.
    pub fn submit_ranges<O:Copy+Send+'static>(&self,pool:&mut Pool<SceneJob,O>,rt:&Runtime,lane:Lane,ranges:&[Range])->Result<BatchHandle,Error>{
        if !self.is_current(rt){return Err(Error::Stale);}
        if ranges.is_empty()||ranges.len()>MAX_BATCH{return Err(Error::InvalidConfig);}
        let limit=u32::try_from(self.records().len()).map_err(|_|Error::Overflow)?;
        let mut jobs=[SceneJob{start:0,count:0,limit};MAX_BATCH];
        for (dst,r)in jobs.iter_mut().zip(ranges){
            if r.count==0||r.start.checked_add(r.count).is_none_or(|end|end>limit){return Err(Error::InvalidConfig);}
            *dst=SceneJob{start:r.start,count:r.count,limit};
        }
        self.data.submit_checked(pool,rt,lane,&jobs[..ranges.len()])
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{Extractor,tests::{budget,active,header,record}};
    use std::{sync::atomic::{AtomicBool,Ordering},time::{Instant,Duration},thread};
    fn retry<T>(mut f:impl FnMut()->Result<T,Error>)->Result<T,Error>{
        let end=Instant::now()+Duration::from_secs(3);
        loop{match f(){Err(Error::Busy|Error::Pending) if Instant::now()<end=>thread::yield_now(),r=>return r}}
    }
    #[test] fn worker_ranges_pin_prefix_and_reject_stale(){
        let b=budget();let mut rt=active();let mut x=Extractor::new(&b,2,8).unwrap();
        let a=x.extract(&rt,header(1),3,[record(1,0),record(2,0),record(3,0)]).unwrap();
        let mut p=Pool::configured_with_context_workers(2,8,8,2,false,|_|Ok(|job:SceneJob,flag:&AtomicBool,ctx:Option<&Context>|{
            if flag.load(Ordering::Acquire){return Err(JobError::Cancelled);}
            Ok(job.records(ctx)?.iter().map(|r|r.id.reference as u64).sum::<u64>())
        })).unwrap();
        assert_eq!(a.submit_ranges(&mut p,&rt,Lane::Frame,&[Range{start:2,count:2}]),Err(Error::InvalidConfig));
        assert_eq!(a.submit_ranges(&mut p,&rt,Lane::Frame,&[Range{start:u32::MAX,count:2}]),Err(Error::InvalidConfig));
        let h=retry(||a.submit_ranges(&mut p,&rt,Lane::Frame,&[Range{start:0,count:2},Range{start:2,count:1}])).unwrap();drop(a);
        let c=x.extract(&rt,header(2),1,[record(9,0)]).unwrap();assert_eq!(x.available(),0);
        let mut out=[0;2];retry(||p.try_take(&rt,h,&mut out)).unwrap();assert_eq!(out,[3,3]);assert_eq!(x.available(),1);
        assert_eq!(c.submit_ranges(&mut p,&rt,Lane::Frame,&[Range{start:1,count:1}]),Err(Error::InvalidConfig));
        let h=retry(||c.submit_ranges(&mut p,&rt,Lane::Frame,&[Range{start:0,count:1}])).unwrap();
        let tx=rt.begin_world_transition().unwrap();rt.finish_world_transition(&tx).unwrap();
        assert_eq!(c.submit_ranges(&mut p,&rt,Lane::Streaming,&[Range{start:0,count:1}]),Err(Error::Stale));
        let mut out=[99];assert_eq!(retry(||p.try_take(&rt,h,&mut out)),Err(Error::Stale));assert_eq!(out,[99]);
        drop(c);retry(||p.try_shutdown()).unwrap();retry(||p.try_join()).unwrap();drop(p);
        assert_eq!(x.available(),2);drop(x);assert_eq!(b.snapshot().current,0);
    }
}
