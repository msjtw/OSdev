use alloc::vec::Vec;

use crate::error::{Error, Result};

/// Copy the complete request payload into storage owned by the service.
pub fn copy_owned_payload(
    id: usize,
    len: usize,
    mut copy: impl FnMut(usize, usize, &mut [u8]) -> Result<usize>,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| Error::ENOMEM)?;
    bytes.resize(len, 0);
    if copy(id, 0, &mut bytes)? != len {
        return Err(Error::EIO);
    }
    Ok(bytes)
}

/// If a payload reply fails, try reporting that error without a payload.
pub fn reply_with_fallback(
    mut reply: impl FnMut(usize, Result<usize>, Option<&[u8]>) -> Result<()>,
    id: usize,
    result: Result<usize>,
    data: Option<&[u8]>,
) -> Result<()> {
    match reply(id, result, data) {
        Err(error) if data.is_some() => reply(id, Err(error), None),
        result => result,
    }
}
