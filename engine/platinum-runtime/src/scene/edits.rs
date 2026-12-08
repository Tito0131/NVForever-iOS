//! Shared internal edit plan for validated, unique sorted change batches.
//! No allocation, per-record full-scene scan or second record array.
//! Plan positions refer to the original sorted prefix. Insertion positions
//! refer to survivors after earlier removals, before any insertions.
use super::{Record,index::Change};
#[derive(Clone,Copy)]
pub(super) struct Edit{pub(super) pos:usize,pub(super) insert_at:usize,pub(super) exists:bool}
impl Edit{
    pub(super) const EMPTY:Self=Self{pos:0,insert_at:0,exists:false};
    pub(super) fn from_lookup(found:Result<usize,usize>,removed_before:usize)->Self{
        match found{Ok(pos)=>Self{pos,insert_at:0,exists:true},Err(pos)=>Self{pos,insert_at:pos-removed_before,exists:false}}
    }
}
/// Preconditions checked by owner before committing: exact plan length,
/// ascending unique IDs, removals exist, capacity covers final length.
/// No user code or fallible operations during mutation. Compact/update existing
/// ranges forward, then insert missing records backward. Each survivor can
/// move at most twice; unchanged ranges need no move. Bulk memmove permits
/// overlap. Tail is private and intentionally not cleared.
pub(super) fn apply(rows:&mut[Record],old_len:usize,new_len:usize,removed:usize,changes:&[Change],plan:&[Edit]){
    apply_fields(rows,old_len,new_len,removed,changes,plan,|r,_,_|r);
}
/// Reuse exactly the same validated positions for parallel plain-data columns.
/// Callback is internal, infallible, and called only for upserts. Old value is
/// copied before any overlapping write; original index addresses source rows.
pub(super) fn apply_fields<T:Copy>(rows:&mut[T],old_len:usize,new_len:usize,removed:usize,changes:&[Change],plan:&[Edit],mut value:impl FnMut(Record,Option<usize>,Option<T>)->T){
    debug_assert_eq!(changes.len(),plan.len());
    let survivors=old_len-removed;
    if removed==0&&new_len==old_len{
        for(c,e)in changes.iter().zip(plan){if let Change::Upsert(r)=c{let v=value(*r,Some(e.pos),Some(rows[e.pos]));rows[e.pos]=v;}}
        return;
    }
    let(mut read,mut write)=(0usize,0usize);
    for(c,e)in changes.iter().zip(plan){
        if !e.exists{continue;}
        let count=e.pos-read;
        if count!=0&&read!=write{rows.copy_within(read..e.pos,write);}
        write+=count;
        if let Change::Upsert(r)=c{let v=value(*r,Some(e.pos),Some(rows[e.pos]));rows[write]=v;write+=1;}
        read=e.pos+1;
    }
    let tail=old_len-read;
    if tail!=0&&read!=write{rows.copy_within(read..old_len,write);}
    debug_assert_eq!(write+tail,survivors);
    let(mut read_end,mut write_end)=(survivors,new_len);
    for(c,e)in changes.iter().zip(plan).rev(){
        if e.exists{continue;}
        let count=read_end-e.insert_at;
        write_end-=count;
        if count!=0&&e.insert_at!=write_end{rows.copy_within(e.insert_at..read_end,write_end);}
        write_end-=1;
        if let Change::Upsert(r)=c{rows[write_end]=value(*r,None,None);}else{unreachable!("validated insertion");}
        read_end=e.insert_at;
    }
    debug_assert_eq!(read_end,write_end);
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::tests::record;
    #[test] fn exhaustive_small_membership_and_updates(){
        // All 4^6 combinations: absent/no change, insert, existing/no change,
        // existing/remove. Also exercise existing updates on alternating keys.
        for pattern in 0..4096usize{
            let mut bits=pattern;let mut initial=Vec::new();let mut changes=Vec::new();let mut expected=Vec::new();
            for id in 1..=6u32{
                let state=bits%4;bits/=4;
                let r=record(id,0);
                match state{
                    0=>{},
                    1=>{changes.push(Change::Upsert(r));expected.push(r);},
                    2=>{initial.push(r);let mut next=r;if id%2==0{next.pose_revision=3;changes.push(Change::Upsert(next));}expected.push(next);},
                    _=>{initial.push(r);changes.push(Change::Remove(r.id));},
                }
            }
            let mut removed=0;let plan:Vec<_>=changes.iter().map(|c|{
                let found=initial.binary_search_by_key(&c.id(),|r|r.id);let e=Edit::from_lookup(found,removed);
                if matches!(c,Change::Remove(_)){removed+=1;}e
            }).collect();
            let mut rows=[Record::EMPTY;6];rows[..initial.len()].copy_from_slice(&initial);
            apply(&mut rows,initial.len(),expected.len(),removed,&changes,&plan);
            assert_eq!(&rows[..expected.len()],expected.as_slice(),"pattern {pattern}");
        }
    }
}
