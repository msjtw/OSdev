//! FIFO write-back cache. Device progress is checked once per call, never waited on.
use crate::{
    virtio::Transport,
    virtio_blk::{Operation, VirtioBlk},
};
use alloc::{collections::VecDeque, vec::Vec};

/// One-flight device contract: rejected submissions publish no work. A failed
/// completion must either release the request or permanently reject new work
/// while retaining any storage still accessible to hardware (as VirtioBlk does).
pub trait Device {
    fn writable(&self) -> bool;
    fn block_size(&self) -> usize;
    fn block_count(&self) -> u64;
    fn submit_read(&mut self, index: u64) -> Result<(), ()>;
    fn submit_write(&mut self, index: u64, data: &[u8]) -> Result<(), ()>;
    fn submit_flush(&mut self) -> Result<(), ()>;
    fn poll_complete(&mut self) -> Result<Option<Operation>, ()>;
    fn read_data(&self) -> Result<&[u8], ()>;
}

impl<T: Transport, const N: usize> Device for VirtioBlk<T, N> {
    fn writable(&self) -> bool {
        self.writable()
    }
    fn block_size(&self) -> usize {
        self.block_size()
    }
    fn block_count(&self) -> u64 {
        self.block_count()
    }
    fn submit_read(&mut self, index: u64) -> Result<(), ()> {
        self.submit_read(index)
    }
    fn submit_write(&mut self, index: u64, data: &[u8]) -> Result<(), ()> {
        self.submit_write(index, data)
    }
    fn submit_flush(&mut self) -> Result<(), ()> {
        self.submit_flush()
    }
    fn poll_complete(&mut self) -> Result<Option<Operation>, ()> {
        self.poll_complete()
    }
    fn read_data(&self) -> Result<&[u8], ()> {
        self.read_data()
    }
}

fn buffer(size: usize) -> Result<Vec<u8>, ()> {
    let mut data = Vec::new();
    data.try_reserve_exact(size).map_err(|_| ())?;
    data.resize(size, 0);
    Ok(data)
}

struct CacheEntry {
    block_idx: u64,
    data: Vec<u8>,
    valid: bool,
    dirty: bool,
    last_used: u64,
}

#[derive(Clone, Copy)]
enum Kind {
    Read(u64),
    Write(u64),
    Flush,
}
struct Request {
    id: Option<usize>,
    kind: Kind,
    data: Vec<u8>,
}

/// Read completions own their data. Write/flush completions contain an empty buffer.
pub struct Completion {
    pub id: Option<usize>,
    pub count: usize,
    pub result: Result<(), ()>,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy)]
enum Pending {
    Evict(usize),
    Fill(usize),
    Writeback(usize),
    Flush,
}

pub struct Cache<D: Device> {
    device: D,
    entries: Vec<CacheEntry>,
    queue: VecDeque<Request>,
    pending: Option<Pending>,
    use_counter: u64,
    last_flush_failed: bool,
}

impl<D: Device> Cache<D> {
    pub fn new(device: D, count: usize) -> Result<Self, ()> {
        let size = device.block_size();
        if size == 0 || count == 0 {
            return Err(());
        }
        let mut entries = Vec::new();
        entries.try_reserve_exact(count).map_err(|_| ())?;
        for _ in 0..count {
            entries.push(CacheEntry {
                block_idx: 0,
                data: buffer(size)?,
                valid: false,
                dirty: false,
                last_used: 0,
            });
        }
        Ok(Self {
            device,
            entries,
            queue: VecDeque::new(),
            pending: None,
            use_counter: 0,
            last_flush_failed: false,
        })
    }
    pub fn block_size(&self) -> usize {
        self.device.block_size()
    }
    pub fn block_count(&self) -> u64 {
        self.device.block_count()
    }
    pub fn writable(&self) -> bool {
        self.device.writable()
    }
    pub fn has_dirty(&self) -> bool {
        self.entries.iter().any(|e| e.dirty)
    }
    pub fn last_flush_failed(&self) -> bool {
        self.last_flush_failed
    }

    fn enqueue(&mut self, request: Request) -> Result<(), ()> {
        self.queue.try_reserve(1).map_err(|_| ())?;
        self.queue.push_back(request);
        Ok(())
    }

    pub fn read(&mut self, id: usize, index: u64) -> Result<(), ()> {
        if index >= self.block_count() {
            return Err(());
        }
        self.enqueue(Request {
            id: Some(id),
            kind: Kind::Read(index),
            data: buffer(self.block_size())?,
        })
    }

    /// Acceptance into the FIFO is not completion or cache acceptance.
    pub fn write(&mut self, id: usize, index: u64, data: Vec<u8>) -> Result<(), ()> {
        if !self.writable() || index >= self.block_count() || data.len() != self.block_size() {
            return Err(());
        }
        self.enqueue(Request {
            id: Some(id),
            kind: Kind::Write(index),
            data,
        })
    }

    pub fn flush(&mut self, id: Option<usize>) -> Result<(), ()> {
        self.enqueue(Request {
            id,
            kind: Kind::Flush,
            data: Vec::new(),
        })
    }

    pub fn has_requests(&self) -> bool {
        !self.queue.is_empty()
    }

    fn touch(&mut self, index: usize) {
        self.use_counter = self.use_counter.wrapping_add(1);
        self.entries[index].last_used = self.use_counter;
    }
    fn victim(&self) -> usize {
        self.entries
            .iter()
            .position(|e| !e.valid)
            .unwrap_or_else(|| {
                self.entries
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, e)| e.last_used)
                    .unwrap()
                    .0
            })
    }
    fn finish(&mut self, result: Result<(), ()>) -> Completion {
        let mut request = self.queue.pop_front().unwrap();
        let count = request.data.len();
        if !matches!(request.kind, Kind::Read(_)) || result.is_err() {
            request.data.clear();
        }
        Completion {
            id: request.id,
            count,
            result,
            data: request.data,
        }
    }
    fn failure(&mut self) -> Completion {
        if matches!(self.queue.front().unwrap().kind, Kind::Flush)
            || matches!(
                self.pending,
                Some(Pending::Evict(_) | Pending::Writeback(_))
            )
        {
            self.last_flush_failed = true;
        }
        self.pending = None;
        self.finish(Err(()))
    }

    /// At most one device completion check and one new submission. Returns at
    /// most one FIFO completion; callers retain it until their reply is copied.
    pub fn progress(&mut self) -> Option<Completion> {
        self.queue.front()?;
        if let Some(pending) = self.pending {
            let expected = match pending {
                Pending::Fill(_) => Operation::Read,
                Pending::Evict(_) | Pending::Writeback(_) => Operation::Write,
                Pending::Flush => Operation::Flush,
            };
            match self.device.poll_complete() {
                Ok(None) => return None,
                Ok(Some(op)) if op == expected => {}
                _ => return Some(self.failure()),
            }
            match pending {
                Pending::Evict(index) | Pending::Writeback(index) => {
                    self.entries[index].dirty = false
                }
                Pending::Fill(index) => {
                    let data = match self.device.read_data() {
                        Ok(data) if data.len() == self.entries[index].data.len() => data,
                        _ => return Some(self.failure()),
                    };
                    // Never mutate an old valid entry until a full successful fill.
                    self.entries[index].data.copy_from_slice(data);
                    let Kind::Read(block_idx) = self.queue.front().unwrap().kind else {
                        unreachable!()
                    };
                    self.entries[index].block_idx = block_idx;
                    self.entries[index].valid = true;
                    self.entries[index].dirty = false;
                    self.touch(index);
                    self.queue
                        .front_mut()
                        .unwrap()
                        .data
                        .copy_from_slice(&self.entries[index].data);
                    self.pending = None;
                    return Some(self.finish(Ok(())));
                }
                Pending::Flush => {
                    self.last_flush_failed = false;
                    self.pending = None;
                    return Some(self.finish(Ok(())));
                }
            }
            self.pending = None;
        }
        let kind = self.queue.front().unwrap().kind;
        match kind {
            Kind::Flush => {
                if let Some(index) = self.entries.iter().position(|e| e.dirty) {
                    self.pending = Some(Pending::Writeback(index));
                    let entry = &self.entries[index];
                    if self
                        .device
                        .submit_write(entry.block_idx, &entry.data)
                        .is_err()
                    {
                        return Some(self.failure());
                    }
                } else {
                    self.pending = Some(Pending::Flush);
                    if self.device.submit_flush().is_err() {
                        return Some(self.failure());
                    }
                }
            }
            Kind::Read(block_idx) | Kind::Write(block_idx) => {
                let hit = self
                    .entries
                    .iter()
                    .position(|e| e.valid && e.block_idx == block_idx);
                let index = hit.unwrap_or_else(|| self.victim());
                if hit.is_none() && self.entries[index].dirty {
                    self.pending = Some(Pending::Evict(index));
                    let entry = &self.entries[index];
                    if self
                        .device
                        .submit_write(entry.block_idx, &entry.data)
                        .is_err()
                    {
                        return Some(self.failure());
                    }
                } else if matches!(kind, Kind::Write(_)) {
                    let entry = &mut self.entries[index];
                    entry
                        .data
                        .copy_from_slice(&self.queue.front().unwrap().data);
                    entry.block_idx = block_idx;
                    entry.valid = true;
                    entry.dirty = true;
                    self.touch(index);
                    return Some(self.finish(Ok(())));
                } else if hit.is_some() {
                    self.touch(index);
                    self.queue
                        .front_mut()
                        .unwrap()
                        .data
                        .copy_from_slice(&self.entries[index].data);
                    return Some(self.finish(Ok(())));
                } else {
                    self.pending = Some(Pending::Fill(index));
                    if self.device.submit_read(block_idx).is_err() {
                        return Some(self.failure());
                    }
                }
            }
        }
        None
    }
}
