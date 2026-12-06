//! Bounded read-ahead; only the ordered consumer updates the installation hash.
use super::{check_cancelled, platform::Hash};
use std::{collections::VecDeque, fs::File, io::{self, Read}, path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender}, thread::{self, JoinHandle}};
const READERS:usize=4;
const SOURCE_READERS: usize = 8;
const SOURCE_FILES_PER_READER: usize = 4;
const SOURCE_CHUNK: usize = 1024 * 1024;
const CHUNK:usize=65_536;
const QUEUED_CHUNKS:usize=4;
const EVENTS:usize=64;
struct Job {path:PathBuf,length:u64,chunks:SyncSender<io::Result<Vec<u8>>>}
struct Worker {jobs:Option<SyncSender<Job>>,handle:Option<JoinHandle<()>>}
enum Event {Bytes(Vec<u8>),File(usize,Receiver<io::Result<Vec<u8>>>) }
pub(super) struct Ordered<'a>{hash:&'a mut Hash,workers:Vec<Worker>,free:Vec<usize>,events:VecDeque<Event>,metadata:usize}
fn read(job:&Job, hash_files: bool)->io::Result<()> {
    let mut file=File::open(&job.path)?;let mut remaining=job.length;
    let mut digest = hash_files.then(Hash::new).transpose()?;
    let mut buffer = Vec::new();
    let chunk_size = if hash_files { SOURCE_CHUNK } else { CHUNK };
    while remaining > 0 {
        check_cancelled()?;
        let limit = remaining.min(chunk_size as u64) as usize;
        buffer.resize(limit, 0);
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Err(io::Error::other("Lean installation changed while reading"));
        }
        remaining -= n as u64;
        buffer.truncate(n);
        if let Some(digest) = &mut digest {
            digest.update(&buffer)?;
        } else if job.chunks.send(Ok(std::mem::take(&mut buffer))).is_err() {
            return Ok(());
        }
    }
    if file.read(&mut [0u8;1])?!=0{return Err(io::Error::other("Lean installation grew while reading"));}
    if let Some(digest) = digest {
        let _ = job.chunks.send(Ok(digest.finish()?.into_bytes()));
    }
    Ok(())
}
impl<'a> Ordered<'a>{
    pub fn new(hash:&'a mut Hash, hash_files: bool)->io::Result<Self>{
        let mut pool=Self{hash,workers:vec![],free:vec![],events:VecDeque::new(),metadata:0};
        let readers = if hash_files { SOURCE_READERS } else { READERS };
        let files_per_reader = if hash_files { SOURCE_FILES_PER_READER } else { 1 };
        for id in 0..readers {
            let(tx,rx)=mpsc::sync_channel::<Job>(files_per_reader - 1);
            let handle=thread::Builder::new().name(format!("proof-reader-{id}")).spawn(move||{
                while let Ok(job) = rx.recv() {
                    let result = read(&job, hash_files);
                    if job.chunks.send(result.map(|()| vec![])).is_err() {
                        // Shutdown drops replies before joining. Leave queued files unread.
                        break;
                    }
                }
            })?;
            pool.workers.push(Worker{jobs:Some(tx),handle:Some(handle)});
        }
        for _ in 0..files_per_reader {
            pool.free.extend(0..readers);
        }
        Ok(pool)
    }
    pub fn update(&mut self,bytes:&[u8])->io::Result<()> {
        while self.events.len()>=EVENTS||self.metadata.saturating_add(bytes.len())>CHUNK {
            if self.events.is_empty(){return self.hash.update(bytes);}self.drain()?;
        }
        self.metadata+=bytes.len();self.events.push_back(Event::Bytes(bytes.to_vec()));Ok(())
    }
    pub fn file(&mut self,path:PathBuf,length:u64)->io::Result<()> {
        while self.free.is_empty()||self.events.len()>=EVENTS{self.drain()?;}
        let id=self.free.pop().expect("available reader");let(tx,rx)=mpsc::sync_channel(QUEUED_CHUNKS);
        self.workers[id].jobs.as_ref().expect("live reader").send(Job{path,length,chunks:tx}).map_err(|_|io::Error::other("Lean installation reader stopped"))?;
        self.events.push_back(Event::File(id,rx));Ok(())
    }
    fn drain(&mut self)->io::Result<()> {
        check_cancelled()?;
        match self.events.pop_front().expect("queued event"){
            Event::Bytes(bytes)=>{self.metadata-=bytes.len();self.hash.update(&bytes)?;},
            Event::File(id, chunks) => {
                loop {
                    check_cancelled()?;
                    let bytes = chunks.recv().map_err(|_| io::Error::other("Lean installation reader stopped"))??;
                    if bytes.is_empty() {
                        break;
                    }
                    self.hash.update(&bytes)?;
                }
                self.free.push(id);
            }
        }Ok(())
    }
    fn shutdown(&mut self)->io::Result<()> {
        // Drop every reply receiver first: blocked sends wake before we join.
        self.events.clear();for worker in &mut self.workers{worker.jobs.take();}
        let mut result=Ok(());for worker in &mut self.workers{if let Some(handle)=worker.handle.take(){if handle.join().is_err(){result=Err(io::Error::other("Lean installation reader panicked"));}}}result
    }
    pub fn finish(mut self)->io::Result<()> {
        let result=(||{while !self.events.is_empty(){self.drain()?;}Ok(())})();let joined=self.shutdown();result.and(joined)
    }
}
impl Drop for Ordered<'_>{fn drop(&mut self){let _=self.shutdown();}}
