use crate::cache::{Cache, Device};
use serverlib::{
    abi::KERNEL_SENDER_ID,
    blk,
    error::{Error, Result},
    ipc::{
        Request,
        service::{copy_owned_payload, reply_with_fallback},
    },
};

pub struct Service<D: Device> {
    cache: Cache<D>,
    due: bool,
    periodic: bool,
}

impl<D: Device> Service<D> {
    pub fn handle_request(
        &mut self,
        request: Request,
        copy: impl FnMut(usize, usize, &mut [u8]) -> Result<usize>,
        mut reply: impl FnMut(usize, Result<usize>, Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        if let Err(error) = self.accept(request, copy, &mut reply) {
            finish(&mut reply, request.id, Err(error), None)?;
        }
        self.progress(reply)
    }

    pub fn new(device: D) -> Result<Self> {
        Ok(Self {
            cache: Cache::new(device, 16).map_err(|_| Error::ENOMEM)?,
            due: false,
            periodic: false,
        })
    }
    pub fn accept(
        &mut self,
        request: Request,
        copy: impl FnMut(usize, usize, &mut [u8]) -> Result<usize>,
        mut reply: impl FnMut(usize, Result<usize>, Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        let m = request.message;
        if m.sender != KERNEL_SENDER_ID {
            return Err(Error::EPERM);
        }
        blk::validate(&m)?;
        if m.operation == blk::WRITE_BLOCK && !self.cache.writable() {
            return Err(Error::EROFS);
        }
        match m.operation {
            blk::CAPABILITIES => finish(
                &mut reply,
                request.id,
                Ok(usize::from(self.cache.writable())),
                None,
            ),
            blk::INFO => finish(
                &mut reply,
                request.id,
                Ok(0),
                Some(
                    &blk::Geometry {
                        block_size: self.cache.block_size() as u32,
                        block_count: self.cache.block_count(),
                    }
                    .to_bytes(),
                ),
            ),
            blk::POLL => {
                self.due |= m.args[0] != 0;
                self.progress(&mut reply)?;
                finish(&mut reply, request.id, Ok(0), None)
            }
            blk::FLUSH => self
                .cache
                .flush(Some(request.id))
                .map_err(|_| Error::ENOMEM),
            op => {
                let index = blk::block_index(m.args[0], m.args[3])?;
                if m.args[2] != self.cache.block_size() || index >= self.cache.block_count() {
                    return Err(Error::EINVAL);
                }
                index
                    .checked_mul(self.cache.block_size() as u64)
                    .ok_or(Error::EOVERFLOW)?;
                if op == blk::READ_BLOCK {
                    self.cache
                        .read(request.id, index)
                        .map_err(|_| Error::ENOMEM)?;
                } else {
                    let bytes = copy_owned_payload(request.id, m.args[2], copy)?;
                    self.cache
                        .write(request.id, index, bytes)
                        .map_err(|_| Error::ENOMEM)?;
                }
                Ok(())
            }
        }
    }
    pub fn progress(
        &mut self,
        mut reply: impl FnMut(usize, Result<usize>, Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        if self.due && !self.periodic {
            if !self.cache.has_dirty() && !self.cache.last_flush_failed() {
                if !self.cache.has_requests() {
                    self.due = false;
                }
            } else if self.cache.flush(None).is_ok() {
                self.periodic = true;
                self.due = false;
            }
        }
        while let Some(completion) = self.cache.progress() {
            match completion.id {
                Some(id) => finish(
                    &mut reply,
                    id,
                    completion
                        .result
                        .map(|_| completion.count)
                        .map_err(|_| Error::EIO),
                    if completion.data.is_empty() {
                        None
                    } else {
                        Some(&completion.data)
                    },
                )?,
                // Failed barriers remain marked in the cache. Retry on a
                // flush-due tick rather than on every progress call.
                None => self.periodic = false,
            }
        }
        Ok(())
    }
}

pub fn finish(
    reply: &mut impl FnMut(usize, Result<usize>, Option<&[u8]>) -> Result<()>,
    id: usize,
    result: Result<usize>,
    data: Option<&[u8]>,
) -> Result<()> {
    reply_with_fallback(
        |id, result, data| match reply(id, result, data) {
            Err(Error::ESRCH) => Ok(()),
            result => result,
        },
        id,
        result,
        data,
    )
}
