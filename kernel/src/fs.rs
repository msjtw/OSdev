use alloc::{sync::Arc, vec, vec::Vec};
use core::cmp::min;

use ext4_rs::{BLOCK_SIZE, BlockDevice as Ext4BlockDevice, Ext4};
use spin::Once;

use crate::{
    servers::blk::client::Client,
    process::Process,
    log,
};

static ROOT_FS: Once<Arc<Ext4>> = Once::new();
static WRITE_ELIGIBLE: Once<bool> = Once::new();
pub(crate) const ROOT_INODE: u32 = 2;

pub(crate) fn root() -> Option<Arc<Ext4>> {
    ROOT_FS.get().map(Arc::clone)
}

static CLIENT: Once<Client> = Once::new();

/// Exclusively lend the scheduled caller to infallible ext4 callbacks. The
/// closure cannot access `proc`; raw reborrows are confined to `read_exact`.
pub(crate) fn with_process<T>(proc: &mut Process, f: impl FnOnce() -> T) -> T {
    assert_eq!(proc.fs_caller, 0, "nested filesystem caller");
    assert_eq!(unsafe { crate::CPU.current }, proc as *mut Process);
    struct Scope<'a> {
        caller: *mut Process,
        _borrow: core::marker::PhantomData<&'a mut Process>,
    }
    impl<'a> Scope<'a> {
        fn new(proc: &'a mut Process) -> Self {
            let caller = proc as *mut Process;
            unsafe { (*caller).fs_caller = caller as usize; }
            Self { caller, _borrow: core::marker::PhantomData }
        }
    }
    impl Drop for Scope<'_> {
        fn drop(&mut self) { unsafe { (*self.caller).fs_caller = 0; } }
    }
    let scope = Scope::new(proc);
    let result = f();
    drop(scope);
    result
}

struct IpcExt4Device;

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn is_write_candidate(device: &IpcExt4Device) -> Result<bool, ()> {
    let sb = device.read_exact(1024)?;
    const CANDIDATE_INCOMPAT: u32 = 0xc2; // filetype, extents, 64bit
    const CANDIDATE_RO_COMPAT: u32 = 0x3; // sparse_super, large_file
    const CLEAN: u16 = 1;
    Ok(le32(&sb, 0x5c) == 0
        && le32(&sb, 0x60) == CANDIDATE_INCOMPAT
        && le32(&sb, 0x64) == CANDIDATE_RO_COMPAT
        && le16(&sb, 0x3a) == CLEAN)
}

impl IpcExt4Device {
    fn read_exact(&self, offset: usize) -> Result<Vec<u8>, ()> {
        assert_eq!(unsafe { crate::CPU.interrupt_off_stack }, 0);
        let current = unsafe { crate::CPU.current };
        assert!(!current.is_null());
        // with_process retains the exclusive borrow but does not access it
        // during f. This callback temporarily reborrows that same provenance.
        let caller = unsafe { (*current).fs_caller as *mut Process };
        assert!(!caller.is_null(), "disk access outside filesystem scope");
        let disk = CLIENT.get().ok_or(())?;
        let disk_block_size = disk.geometry().block_size as usize;
        let mut data = vec![0; BLOCK_SIZE];
        let mut block = vec![0; disk_block_size];
        let mut copied = 0;

        while copied < data.len() {
            let position = offset.checked_add(copied).ok_or(())?;
            let block_idx = (position / disk_block_size) as u64;
            let in_block = position % disk_block_size;
            disk.read(unsafe { &mut *caller }, block_idx, &mut block).map_err(|_| ())?;

            let count = min(disk_block_size - in_block, data.len() - copied);
            data[copied..copied + count].copy_from_slice(&block[in_block..in_block + count]);
            copied += count;
        }

        Ok(data)
    }

}

impl Ext4BlockDevice for IpcExt4Device {
    fn read_offset(&self, offset: usize) -> Result<Vec<u8>, ext4_rs::Ext4Error> {
        self.read_exact(offset).map_err(|_| ext4_rs::Errno::EIO.into())
    }

    fn write_offset(&self, _offset: usize, _data: &[u8]) -> Result<(), ext4_rs::Ext4Error> {
        Err(ext4_rs::Errno::EROFS.into())
    }
}

pub fn mount_root(proc: &mut Process, pid: usize) -> Result<(), ()> {
    let client = Client::open(proc, pid).map_err(|_| ())?;
    CLIENT.call_once(|| client);
    with_process(proc, || mount())
}

pub fn flush(proc: &mut Process) -> Result<(), crate::errno::Errno> {
    CLIENT.get().ok_or(crate::errno::Errno::ENXIO)?.flush(proc)
}

fn mount() -> Result<(), ()> {
    let device = IpcExt4Device;
    let eligible = is_write_candidate(&device)?;
    let device: Arc<dyn Ext4BlockDevice> = Arc::new(device);
    let fs = Arc::new(Ext4::open(device).map_err(|_| ())?);

    let entries = fs.dir_get_entries(ROOT_INODE).map_err(|_| ())?;
    log::info!("ext4: mounted root with {} entries", entries.len());
    WRITE_ELIGIBLE.call_once(|| eligible);
    log::info!("ext4: root read-only; write profile {}",
        if eligible { "eligible" } else { "ineligible" });

    ROOT_FS.call_once(|| fs);
    Ok(())
}
