// SPDX-License-Identifier: GPL-3.0-or-later
//! Generic read-through adapter for an immutable indexed byte source.
//! No platform-specific runtime or protocol dependency.
use super::{Mirror, Range, invalid};
use std::{io, sync::{Arc, mpsc::{self, SyncSender, TrySendError}, atomic::{AtomicU64, Ordering::Relaxed}}, thread::{self,JoinHandle}};
const MAX_CHUNK:usize=256*1024;
const QUEUE:usize=16;
const BATCH:usize=8;
#[derive(Default)]
struct Counters { hits:AtomicU64, misses:AtomicU64, written:AtomicU64, skipped:AtomicU64, errors:AtomicU64 }
#[derive(Debug)]
pub struct Stats {pub hits:u64,pub misses:u64,pub written_bytes:u64,pub skipped:u64,pub errors:u64}
#[derive(Debug,PartialEq,Eq)]
pub enum Source {Local,Remote}
type Job=(usize,Vec<u8>);
pub struct Reader {
    mirror:Arc<Mirror>, counters:Arc<Counters>, tx:Option<SyncSender<Job>>, writer:Option<JoinHandle<()>>,
}
impl Reader {
    pub fn new(mirror:Mirror,write_enabled:bool)->io::Result<Self>{
        let mirror=Arc::new(mirror);let counters=Arc::new(Counters::default());
        let (tx,writer)=if write_enabled{
            let (tx,rx)=mpsc::sync_channel::<Job>(QUEUE);
            let m=mirror.clone();let c=counters.clone();
            let writer=thread::Builder::new().name("mirror-writer".into()).spawn(move||{
                while let Ok(first)=rx.recv(){
                    let mut batch=vec![first];
                    while batch.len()<BATCH {match rx.try_recv(){Ok(job)=>batch.push(job),Err(_)=>break}}
                    let refs:Vec<_>=batch.iter().map(|(i,b)|(*i,b.as_slice())).collect();
                    match m.store_batch(&refs){Ok(n)=>{c.written.fetch_add(n,Relaxed);},Err(_)=>{c.errors.fetch_add(1,Relaxed);break}}
                }
            })?;
            (Some(tx),Some(writer))
        }else{(None,None)};
        Ok(Self{mirror,counters,tx,writer})
    }
    /// The callback fills exactly the requested packed range and returns an
    /// optional admission hint. On a hit it is not called. Caller may execute
    /// multiple read requests concurrently; no network or disk lock spans them.
    pub fn read(&self,id:usize,out:&mut[u8],remote:impl FnOnce(Range,&mut[u8])->io::Result<bool>)->io::Result<Source>{
        let r=*self.mirror.ranges.get(id).ok_or_else(invalid)?;
        if out.len()!=r.len as usize{return Err(invalid())}
        if self.mirror.read_local(id,out){self.counters.hits.fetch_add(1,Relaxed);return Ok(Source::Local)}
        self.counters.misses.fetch_add(1,Relaxed);
        let hint=remote(r,out)?;
        if hint && out.len()<=MAX_CHUNK {
            if let Some(tx)=&self.tx{
                let s=self.mirror.state.read().unwrap();
                let admit=s.slots[id].is_none() && s.used.saturating_add(r.len as u64)<=self.mirror.cap;
                drop(s);
                if admit{match tx.try_send((id,out.to_vec())){
                    Ok(())=>{},
                    Err(TrySendError::Full(_)|TrySendError::Disconnected(_))=>{self.counters.skipped.fetch_add(1,Relaxed);}
                }}
            }
        }
        Ok(Source::Remote)
    }
    pub fn stats(&self)->Stats {let c=&self.counters;Stats{hits:c.hits.load(Relaxed),misses:c.misses.load(Relaxed),written_bytes:c.written.load(Relaxed),skipped:c.skipped.load(Relaxed),errors:c.errors.load(Relaxed)}}
    /// Drains the bounded queue only on explicit shutdown, not during reads.
    pub fn finish(mut self)->io::Result<Stats>{
        self.tx.take();if let Some(t)=self.writer.take(){t.join().map_err(|_|io::Error::other("mirror writer panicked"))?}
        Ok(self.stats())
    }
}
impl Drop for Reader {fn drop(&mut self){self.tx.take();if let Some(t)=self.writer.take(){let _=t.join();}}}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn read_through_persistence(){
        let d=std::env::temp_dir().join(format!("mirror-reader-{}",std::process::id()));
        let _=std::fs::remove_dir_all(&d);
        let ranges=vec![Range{offset:64,len:4},Range{offset:4096,len:4}];
        let m=Mirror::open(&d,[2;32],8192,ranges.clone(),4).unwrap();
        let reader=Reader::new(m,true).unwrap();let mut b=[0;4];
        assert_eq!(reader.read(0,&mut b,|r,out|{assert_eq!(r.offset,64);out.copy_from_slice(b"abcd");Ok(true)}).unwrap(),Source::Remote);
        assert_eq!(reader.finish().unwrap().written_bytes,4);
        let reader=Reader::new(Mirror::open(&d,[2;32],8192,ranges,4).unwrap(),true).unwrap();
        assert_eq!(reader.read(0,&mut b,|_,_|panic!("local hit called source")).unwrap(),Source::Local);
        assert_eq!(&b,b"abcd");
        assert_eq!(reader.read(1,&mut b,|_,out|{out.copy_from_slice(b"efgh");Ok(true)}).unwrap(),Source::Remote);
        assert_eq!(reader.finish().unwrap().written_bytes,0);
        std::fs::remove_dir_all(d).unwrap();
    }
}
