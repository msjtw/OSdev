use alloc::{vec, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use ext4_rs::{BLOCK_SIZE, Errno, Ext4, Ext4Error};

use super::{ROOT_INODE, WRITE_ELIGIBLE, flush, root, with_process};
use crate::{log, process::Process};

static PERMITTED: AtomicBool = AtomicBool::new(false);

pub(super) fn writes_enabled() -> bool {
    PERMITTED.load(Relaxed)
}

struct WritePermit;
impl Drop for WritePermit {
    fn drop(&mut self) {
        PERMITTED.store(false, Relaxed);
    }
}

fn lookup(fs: &Ext4, path: &str) -> Result<u32, Ext4Error> {
    let mut parent = ROOT_INODE;
    fs.generic_open(path, &mut parent, false, 0, &mut 0)
}

fn contents(fs: &Ext4, inode: u32, length: usize) -> Result<Vec<u8>, Ext4Error> {
    assert_eq!(fs.get_inode_ref(inode)?.inode.size(), length as u64);
    let mut bytes = vec![0; length];
    assert_eq!(fs.read_at(inode, 0, &mut bytes)?, length);
    Ok(bytes)
}

fn write(fs: &Ext4, inode: u32, offset: usize, bytes: &[u8]) -> Result<(), Ext4Error> {
    assert_eq!(fs.write_at(inode, offset, bytes)?, bytes.len());
    Ok(())
}

fn exercise(fs: &Ext4, seed: u32) -> Result<(), Ext4Error> {
    let sentinel = lookup(fs, "/m004-sentinel")?;
    assert_eq!(contents(fs, sentinel, 8)?, b"sentinel");
    assert_eq!(
        contents(fs, seed, 3 * BLOCK_SIZE)?,
        vec![b'A'; 3 * BLOCK_SIZE]
    );
    write(fs, seed, 7, b"early")?;
    write(fs, seed, BLOCK_SIZE - 3, b"cross-block")?;
    let mut expected = vec![b'A'; 3 * BLOCK_SIZE];
    expected[7..12].copy_from_slice(b"early");
    expected[BLOCK_SIZE - 3..BLOCK_SIZE + 8].copy_from_slice(b"cross-block");
    assert_eq!(contents(fs, seed, expected.len())?, expected);

    let first = fs.create(ROOT_INODE, "m004-first", 0o100644)?.inode_num;
    let second = fs.create(ROOT_INODE, "m004-second", 0o100644)?.inode_num;
    for (inode, byte) in [(first, b'B'), (second, b'C')] {
        write(fs, inode, 0, &vec![byte; BLOCK_SIZE])?;
        write(fs, inode, BLOCK_SIZE, &vec![byte; BLOCK_SIZE + 13])?;
        assert_eq!(
            contents(fs, inode, 2 * BLOCK_SIZE + 13)?,
            vec![byte; 2 * BLOCK_SIZE + 13]
        );
    }
    fs.truncate_inode(&mut fs.get_inode_ref(first)?, 13)?;
    write(fs, first, 2 * BLOCK_SIZE - 2, b"regrown")?;
    let mut expected = vec![b'B'; 13];
    expected.resize(2 * BLOCK_SIZE - 2, 0);
    expected.extend_from_slice(b"regrown");
    assert_eq!(contents(fs, first, expected.len())?, expected);

    let fill = fs.create(ROOT_INODE, "m004-fill", 0o100644)?.inode_num;
    let payload = vec![b'F'; 64 * BLOCK_SIZE];
    let count = fs.write_at(fill, 0, &payload)?;
    assert!(
        count > 0 && count < payload.len(),
        "expected a short write: {count}"
    );
    assert_eq!(contents(fs, fill, count)?, payload[..count]);
    assert_eq!(
        fs.write_at(fill, count, b"!").unwrap_err().error(),
        Errno::ENOSPC
    );
    assert_eq!(fs.get_inode_ref(fill)?.inode.size(), count as u64);
    assert_eq!(contents(fs, sentinel, 8)?, b"sentinel");
    log::info!("M004_FILL_BYTES={}", count);
    Ok(())
}

pub(crate) fn run(proc: &mut Process) -> Result<(), Ext4Error> {
    if WRITE_ELIGIBLE.get() != Some(&true) {
        return Ok(());
    }
    let fs = root().ok_or(Errno::ENXIO)?;
    let ran = with_process(proc, || {
        let marker = match lookup(&fs, "/m004-marker") {
            Ok(inode) => inode,
            Err(error) if error.error() == Errno::ENOENT => return Ok(false),
            Err(error) => return Err(error),
        };
        let mut token = [0; 17];
        if fs.get_inode_ref(marker)?.inode.size() != token.len() as u64
            || fs.read_at(marker, 0, &mut token)? != token.len()
            || &token != b"EXT4-005-DISPOSAL"
        {
            return Ok(false);
        }
        let seed = lookup(&fs, "/m004-seed")?;
        PERMITTED.store(true, Relaxed);
        let _permit = WritePermit;
        exercise(&fs, seed)?;
        Ok(true)
    })?;
    if ran {
        flush(proc).map_err(super::device_error)?;
        log::info!("M004_WRITE_PROBE_OK");
    }
    Ok(())
}
