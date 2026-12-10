use alloc::{sync::Arc, vec, vec::Vec};

#[cfg(feature = "fs-write-probe")]
pub(crate) mod write_probe;
mod transfer;

use ext4_rs::{BLOCK_SIZE, BlockDevice as Ext4BlockDevice, Ext4};
use spin::Once;

use crate::{
    errno::Errno,
    vfs::gate::Gate,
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

static MOUNT_GATE: Once<Gate> = Once::new();
static WRITE_STATE: transfer::WriteState = transfer::WriteState::new();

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
    let _gate = MOUNT_GATE.call_once(Gate::new).enter(proc);
    WRITE_STATE.begin();
    let scope = Scope::new(proc);
    let result = f();
    drop(scope);
    result
}

struct IpcExt4Device;

pub(crate) fn root_writable() -> bool {
    !cfg!(feature = "fs-write-probe") && WRITE_ELIGIBLE.get() == Some(&true) && !WRITE_STATE.faulted()
}

fn writes_enabled() -> bool {
    #[cfg(feature = "fs-write-probe")]
    return write_probe::writes_enabled();
    #[cfg(not(feature = "fs-write-probe"))]
    root_writable()
}

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn is_write_candidate(device: &IpcExt4Device) -> Result<bool, ()> {
    let sb = device.read_exact(1024).map_err(|_| ())?;
    const CANDIDATE_INCOMPAT: u32 = 0xc2; // filetype, extents, 64bit
    const CANDIDATE_RO_COMPAT: u32 = 0x3; // sparse_super, large_file
    const CLEAN: u16 = 1;
    Ok(le32(&sb, 0x5c) == 0
        && le32(&sb, 0x60) == CANDIDATE_INCOMPAT
        && le32(&sb, 0x64) == CANDIDATE_RO_COMPAT
        && le16(&sb, 0x3a) == CLEAN)
}

impl IpcExt4Device {
    fn with_client<T>(f: impl FnOnce(&Client, &mut Process) -> Result<T, Errno>) -> Result<T, Errno> {
        assert_eq!(unsafe { crate::CPU.interrupt_off_stack }, 0);
        let current = unsafe { crate::CPU.current };
        assert!(!current.is_null());
        // with_process owns the exclusive borrow across the callback.
        let caller = unsafe { (*current).fs_caller as *mut Process };
        assert!(!caller.is_null(), "disk access outside filesystem scope");
        f(CLIENT.get().ok_or(Errno::ENXIO)?, unsafe { &mut *caller })
    }

    fn read_block(client: &Client, proc: &mut Process, index: u64, bytes: &mut [u8]) -> Result<(), Errno> {
        WRITE_STATE.observe(client.read(proc, index, bytes))
    }

    fn read_exact(&self, offset: usize) -> Result<Vec<u8>, Errno> {
        Self::with_client(|client, proc| {
            let geometry = client.geometry();
            let mut data = vec![0; BLOCK_SIZE];
            let mut block = vec![0; geometry.block_size as usize];
            transfer::segments(offset as u64, data.len(), block.len(), geometry.block_count,
                Errno::EINVAL, |index, within, range| {
                    Self::read_block(client, proc, index, &mut block)?;
                    let count = range.len();
                    data[range].copy_from_slice(&block[within..within + count]);
                    Ok(())
                })?;
            Ok(data)
        })
    }
}

fn device_error(error: Errno) -> ext4_rs::Ext4Error {
    use ext4_rs::Errno as Ext;
    match error {
        Errno::EINVAL => Ext::EINVAL,
        Errno::ENOMEM => Ext::ENOMEM,
        Errno::EROFS => Ext::EROFS,
        Errno::ENXIO => Ext::ENXIO,
        _ => Ext::EIO,
    }.into()
}

impl Ext4BlockDevice for IpcExt4Device {
    fn read_offset(&self, offset: usize) -> Result<Vec<u8>, ext4_rs::Ext4Error> {
        self.read_exact(offset).map_err(device_error)
    }

    fn write_offset(&self, offset: usize, data: &[u8]) -> Result<(), ext4_rs::Ext4Error> {
        if !writes_enabled() || WRITE_STATE.faulted() {
            return Err(ext4_rs::Errno::EROFS.into());
        }
        if data.is_empty() {
            return Ok(());
        }
        Self::with_client(|client, proc| {
            let geometry = client.geometry();
            let mut scratch = vec![0; geometry.block_size as usize];
            transfer::write(proc, offset as u64, data, &mut scratch, geometry.block_count,
                Errno::EINVAL,
                |proc, index, bytes| Self::read_block(client, proc, index, bytes),
                |proc, index, bytes| {
                    WRITE_STATE.attempt();
                    WRITE_STATE.observe(client.write(proc, index, bytes))
                })
        }).map_err(device_error)
    }
}

pub fn mount_root(proc: &mut Process, pid: usize) -> Result<(), ()> {
    let client = Client::open(proc, pid).map_err(|_| ())?;
    CLIENT.call_once(|| client);
    with_process(proc, || mount())
}

pub fn flush(proc: &mut Process) -> Result<(), Errno> {
    flush_then(proc, || {})
}

/// Keep other filesystem operations out until the post-flush action runs.
pub(crate) fn flush_then(proc: &mut Process, complete: impl FnOnce()) -> Result<(), Errno> {
    let _gate = MOUNT_GATE.call_once(Gate::new).enter(proc);
    CLIENT.get().ok_or(Errno::ENXIO)?.flush(proc)?;
    complete();
    Ok(())
}

fn mount() -> Result<(), ()> {
    let device = IpcExt4Device;
    let eligible = is_write_candidate(&device)?;
    let writable = CLIENT.get().ok_or(())?.writable();
    log::info!("ext4: block device {}", if writable { "writable" } else { "read-only" });
    let device: Arc<dyn Ext4BlockDevice> = Arc::new(device);
    let fs = Arc::new(Ext4::open(device).map_err(|_| ())?);

    let entries = fs.dir_get_entries(ROOT_INODE).map_err(|_| ())?;
    log::info!("ext4: mounted root with {} entries", entries.len());
    WRITE_ELIGIBLE.call_once(|| eligible && writable);
    log::info!("ext4: root {}; write profile {}",
        if writes_enabled() { "read-write" } else { "read-only" },
        if eligible { "eligible" } else { "ineligible" });

    ROOT_FS.call_once(|| fs);
    Ok(())
}
