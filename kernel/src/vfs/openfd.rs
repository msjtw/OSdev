use super::{DirectoryEntry, LinuxDirent64, ext4_error, timestamp};
use crate::fs;
use alloc::{vec, vec::Vec};

use crate::{
    errno::Errno,
    lock::IntMutex,
    process::{
        Process,
        fd::{FileOps, Iovec},
        poll::PollEvents,
    },
    virtmemory::{copy_in, copy_in_slice, copy_out_cont},
};

pub(super) enum Target {
    File(u32),
    Directory(Vec<DirectoryEntry>),
}

pub struct OpenFD {
    target: Target,
    append: bool,
    position: IntMutex<usize>,
    gate: super::gate::Gate,
}

impl OpenFD {
    pub(super) fn new(target: Target, append: bool) -> Self {
        Self {
            target,
            append,
            position: IntMutex::new(0),
            gate: super::gate::Gate::new(),
        }
    }

    fn write_bytes(&self, proc: &mut Process, data: alloc::vec::Vec<u8>) -> Result<usize, Errno> {
        let Target::File(inode) = self.target else {
            return Err(Errno::EROFS);
        };
        if data.is_empty() {
            return Ok(0);
        }
        let _serial = self.gate.enter(proc);
        let current = *self.position.lock();
        let (count, position) = fs::with_root(proc, |fs| {
            if !crate::fs::root_writable() {
                return Err(Errno::EROFS);
            }
            let offset = (!self.append).then_some(current);
            fs.write_at_with_time(inode, offset, &data, timestamp())
                .map_err(ext4_error)
        })?;
        *self.position.lock() = position;
        Ok(count)
    }

    fn write_vectors(&self, proc: &mut Process, base: usize, count: usize) -> Result<usize, Errno> {
        let mut data = alloc::vec::Vec::new();
        for index in 0..count {
            let copied = (|| {
                let addr = base
                    .checked_add(index * core::mem::size_of::<Iovec>())
                    .ok_or(Errno::EFAULT)?;
                let iov = copy_in::<Iovec>(&mut proc.pagetable, addr).map_err(|_| Errno::EFAULT)?;
                let start = data.len();
                let end = start.checked_add(iov.len).ok_or(Errno::EINVAL)?;
                data.try_reserve(iov.len).map_err(|_| Errno::ENOMEM)?;
                data.resize(end, 0);
                if copy_in_slice(&mut proc.pagetable, iov.base, &mut data[start..]).is_err() {
                    data.truncate(start);
                    return Err(Errno::EFAULT);
                }
                Ok(())
            })();
            if let Err(error) = copied {
                if data.is_empty() {
                    return Err(error);
                }
                break;
            }
        }
        self.write_bytes(proc, data)
    }
}

impl FileOps for OpenFD {
    fn seek(&self, proc: &mut Process, offset: isize, whence: usize) -> Result<usize, Errno> {
        let Target::File(inode) = self.target else {
            return Err(Errno::ESPIPE);
        };
        let _serial = self.gate.enter(proc);
        let position = *self.position.lock();
        let base = match whence {
            0 => 0,
            1 => position,
            2 => fs::with_root(proc, |fs| {
                usize::try_from(fs.get_inode_ref(inode).map_err(ext4_error)?.inode.size())
                    .map_err(|_| Errno::EOVERFLOW)
            })?,
            _ => return Err(Errno::EINVAL),
        };
        let next = base.checked_add_signed(offset).ok_or(Errno::EINVAL)?;
        *self.position.lock() = next;
        Ok(next)
    }

    fn read(&self, proc: &mut Process, addr: usize, len: usize) -> Result<usize, Errno> {
        let Target::File(inode) = self.target else {
            return Err(Errno::EISDIR);
        };
        let _serial = self.gate.enter(proc);
        let position = *self.position.lock();
        let mut data = vec![0; len];
        let count = fs::with_root(proc, |fs| {
            fs.read_at(inode, position, &mut data).map_err(ext4_error)
        })?;
        data.truncate(count);
        copy_out_cont(&mut proc.pagetable, addr, &data).map_err(|()| Errno::EFAULT)?;
        *self.position.lock() = position.checked_add(data.len()).ok_or(Errno::EOVERFLOW)?;
        Ok(data.len())
    }

    fn write(&self, proc: &mut Process, addr: usize, len: usize) -> Result<usize, Errno> {
        let mut data = alloc::vec::Vec::new();
        data.try_reserve_exact(len).map_err(|_| Errno::ENOMEM)?;
        data.resize(len, 0);
        copy_in_slice(&mut proc.pagetable, addr, &mut data).map_err(|_| Errno::EFAULT)?;
        self.write_bytes(proc, data)
    }

    fn write_vectored(
        &self,
        proc: &mut Process,
        base: usize,
        count: usize,
    ) -> Option<Result<usize, Errno>> {
        Some(self.write_vectors(proc, base, count))
    }

    fn ioctl(&self, _proc: &mut Process, _op: usize, _arg: usize) -> Result<usize, Errno> {
        Err(Errno::ENOTTY)
    }

    fn poll(&self, events: PollEvents) -> PollEvents {
        events
    }

    fn getdents64(&self, proc: &mut Process, addr: usize, len: usize) -> Result<usize, Errno> {
        let Target::Directory(entries) = &self.target else {
            return Err(Errno::ENOTDIR);
        };
        let mut position = self.position.lock();
        let mut written = 0;
        while let Some(entry) = entries.get(*position) {
            let record = LinuxDirent64 {
                inode: entry.inode,
                next_offset: *position as i64 + 1,
                file_type: entry.file_type,
                name: &entry.name,
            };
            let bytes = record.encode();
            if bytes.len() > len - written {
                break;
            }
            copy_out_cont(&mut proc.pagetable, addr + written, &bytes)
                .map_err(|()| Errno::EFAULT)?;
            written += bytes.len();
            *position += 1;
        }
        Ok(written)
    }
}
