//! Block IPC client. Call only from scheduled, lock-safe process context.
use crate::{
    errno::Errno,
    ipc,
    process::Process,
};
use alloc::vec::Vec;
use serverlib::{abi::Message, blk, error::Error};

pub struct Client {
    pid: usize,
    geometry: blk::Geometry,
    writable: bool,
}

fn buffer(size: usize) -> Result<Vec<u8>, Errno> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| Errno::ENOMEM)?;
    bytes.resize(size, 0);
    Ok(bytes)
}

fn decode(raw: usize) -> Result<usize, Errno> {
    serverlib::error::decode(raw).map_err(|error| match error {
        Error::EPERM => Errno::EPERM,
        Error::ESRCH => Errno::ESRCH,
        Error::EINTR => Errno::EINTR,
        Error::EAGAIN => Errno::EAGAIN,
        Error::ENOMEM => Errno::ENOMEM,
        Error::EROFS => Errno::EROFS,
        Error::EFAULT => Errno::EFAULT,
        Error::EINVAL => Errno::EINVAL,
        Error::ENOSYS => Errno::ENOSYS,
        Error::EOVERFLOW => Errno::EOVERFLOW,
        _ => Errno::EIO,
    })
}

impl Client {
    pub fn open(proc: &mut Process, pid: usize) -> Result<Self, Errno> {
        let reply = ipc::transport::kernel_sender::call(
            proc,
            pid,
            Message {
                operation: blk::INFO,
                args: [0, 0, blk::Geometry::SIZE, 0, 0, 0],
                ..Message::default()
            },
            Some(buffer(blk::Geometry::SIZE)?),
        )?;
        if decode(reply.result)? != 0 || reply.reply_length != blk::Geometry::SIZE {
            return Err(Errno::EIO);
        }
        let data = reply.data.ok_or(Errno::EIO)?;
        let geometry = blk::Geometry::from_bytes(&data).map_err(|_| Errno::EIO)?;
        if geometry.block_size < 512
            || !geometry.block_size.is_power_of_two()
            || geometry.block_count == 0
            || usize::try_from(geometry.block_size).is_err()
        {
            return Err(Errno::EIO);
        }
        geometry
            .block_count
            .checked_mul(u64::from(geometry.block_size))
            .ok_or(Errno::EOVERFLOW)?;
        let writable = ipc::transport::kernel_sender::call(
            proc, pid, Message { operation: blk::CAPABILITIES, ..Message::default() }, None,
        ).is_ok_and(|reply| reply.result == 1 && reply.reply_length == 0 && reply.data.is_none());
        Ok(Self { pid, geometry, writable })
    }

    pub fn writable(&self) -> bool {
        self.writable
    }

    pub fn geometry(&self) -> blk::Geometry {
        self.geometry
    }

    fn request(&self, index: u64, size: usize, operation: usize) -> Result<Message, Errno> {
        if size != self.geometry.block_size as usize || index >= self.geometry.block_count {
            return Err(Errno::EINVAL);
        }
        index
            .checked_mul(u64::from(self.geometry.block_size))
            .ok_or(Errno::EOVERFLOW)?;
        let (low, high) = blk::index_words(index);
        Ok(Message {
            operation,
            args: [low, 0, size, high, 0, 0],
            ..Message::default()
        })
    }

    pub fn read(&self, proc: &mut Process, index: u64, output: &mut [u8]) -> Result<(), Errno> {
        let message = self.request(index, output.len(), blk::READ_BLOCK)?;
        let reply = ipc::transport::kernel_sender::call(
            proc, self.pid, message, Some(buffer(output.len())?),
        )?;
        if decode(reply.result)? != output.len() || reply.reply_length != output.len() {
            return Err(Errno::EIO);
        }
        let data = reply.data.ok_or(Errno::EIO)?;
        if data.len() != output.len() {
            return Err(Errno::EIO);
        }
        output.copy_from_slice(&data);
        Ok(())
    }

    /// Success means cache acceptance, not durable storage.
    pub fn write(&self, proc: &mut Process, index: u64, input: &[u8]) -> Result<(), Errno> {
        if !self.writable() {
            return Err(Errno::EROFS);
        }
        let message = self.request(index, input.len(), blk::WRITE_BLOCK)?;
        let mut data = buffer(input.len())?;
        data.copy_from_slice(input);
        let reply = ipc::transport::kernel_sender::call(proc, self.pid, message, Some(data))?;
        if decode(reply.result)? != input.len() || reply.reply_length != 0 {
            return Err(Errno::EIO);
        }
        Ok(())
    }

    pub fn flush(&self, proc: &mut Process) -> Result<(), Errno> {
        let reply = ipc::transport::kernel_sender::call(
            proc,
            self.pid,
            Message {
                operation: blk::FLUSH,
                ..Message::default()
            },
            None,
        )?;
        if decode(reply.result)? != 0 || reply.reply_length != 0 || reply.data.is_some() {
            return Err(Errno::EIO);
        }
        Ok(())
    }
}
