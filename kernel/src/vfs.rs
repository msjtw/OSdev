mod file;
pub(crate) mod gate;
mod openfd;
mod dev;
mod proc;

use alloc::{string::String, sync::Arc, vec, vec::Vec};

use ext4_rs::Ext4;
use spin::Once;

use crate::{
    fs,
    errno::Errno,
    lock::IntMutex,
    process::{Process, fd::FileOps},
};

pub use file::{AccessMode, DirectoryEntry, FileMetadata, NodeKind, VfsHandle, VfsNode};

pub const BLOCK_SIZE: usize = ext4_rs::BLOCK_SIZE;

#[derive(Clone, Copy)]
pub struct OpenOptions {
    pub access: AccessMode,
    pub create: bool,
    pub exclusive: bool,
    pub truncate: bool,
    pub append: bool,
    pub directory: bool,
    pub mode: u16,
}

impl OpenOptions {
    fn mutating(self) -> bool {
        self.create || self.truncate || !matches!(self.access, AccessMode::ReadOnly)
    }
}

pub fn resolve_path(cwd: &str, path: &str) -> Result<String, Errno> {
    if path.is_empty() {
        return Err(Errno::ENOENT);
    }

    let mut components = Vec::<&str>::new();
    let inputs: &[&str] = if path.starts_with('/') {
        &[path]
    } else {
        &[cwd, path]
    };
    for input in inputs {
        for component in input.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    components.pop();
                }
                component => {
                    components.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
                    components.push(component);
                }
            }
        }
    }

    let mut length = 1usize;
    for component in &components {
        length = length
            .checked_add(component.len())
            .and_then(|length| length.checked_add(1))
            .ok_or(Errno::ENAMETOOLONG)?;
    }
    let mut resolved = String::new();
    resolved.try_reserve(length).map_err(|_| Errno::ENOMEM)?;
    resolved.push('/');
    for (index, component) in components.iter().enumerate() {
        if index != 0 {
            resolved.push('/');
        }
        resolved.push_str(component);
    }
    Ok(resolved)
}

pub enum VfsRequest {
    Lookup {
        path: String,
    },
    Open {
        path: String,
        options: OpenOptions,
    },
    Metadata {
        path: String,
    },
    ReadAll {
        path: String,
    },
    Read {
        handle: VfsHandle,
        offset: usize,
        length: usize,
    },
    Write {
        handle: VfsHandle,
        offset: Option<usize>,
        data: Vec<u8>,
    },
    ReadDir {
        handle: VfsHandle,
        position: usize,
    },
    Size {
        handle: VfsHandle,
    },
    Close {
        handle: VfsHandle,
    },
}

pub enum VfsResponse {
    Node(VfsNode),
    Opened { handle: VfsHandle, kind: NodeKind },
    Metadata(FileMetadata),
    Data(Vec<u8>),
    Written { count: usize, position: usize },
    DirectoryEntry(Option<DirectoryEntry>),
    Size(usize),
    Closed,
}

enum Ext4Open {
    File { fs: Arc<Ext4>, inode: u32 },
    Directory { entries: Vec<DirectoryEntry> },
}

#[derive(Default)]
struct Ext4OpenTable {
    entries: Vec<Option<Ext4Open>>,
}

static OPEN_FILES: Once<IntMutex<Ext4OpenTable>> = Once::new();

fn open_files() -> &'static IntMutex<Ext4OpenTable> {
    OPEN_FILES.call_once(|| IntMutex::new(Ext4OpenTable::default()));
    OPEN_FILES.get().unwrap()
}

fn insert_open(open: Ext4Open) -> Result<VfsHandle, Errno> {
    let mut opens = open_files().lock();
    if let Some(index) = opens.entries.iter().position(Option::is_none) {
        opens.entries[index] = Some(open);
        return Ok(VfsHandle(index));
    }
    opens.entries.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
    let handle = VfsHandle(opens.entries.len());
    opens.entries.push(Some(open));
    Ok(handle)
}

fn remove_open(handle: VfsHandle) -> Result<(), Errno> {
    let mut opens = open_files().lock();
    let entry = opens.entries.get_mut(handle.0).ok_or(Errno::EBADF)?;
    entry.take().ok_or(Errno::EBADF)?;
    while opens.entries.last().is_some_and(Option::is_none) {
        opens.entries.pop();
    }
    Ok(())
}

pub fn request(request: VfsRequest) -> Result<VfsResponse, Errno> {
    match request {
        VfsRequest::Lookup { path } => {
            if let Some(node) = dev::node(&path) {
                return node.map(VfsResponse::Node);
            }
            if let Some(node) = proc::node(&path) {
                return node.map(VfsResponse::Node);
            }
            let (fs, inode) = lookup(&path)?;
            Ok(VfsResponse::Node(node(&fs, inode)?))
        }
        VfsRequest::Open { path, options } => {
            if path == "/dev" {
                if options.mutating() {
                    return Err(Errno::EROFS);
                }
                let handle = insert_open(Ext4Open::Directory { entries: dev::directory_entries() })?;
                return Ok(VfsResponse::Opened { handle, kind: NodeKind::Directory });
            }
            if path == "/proc" {
                if options.mutating() {
                    return Err(Errno::EROFS);
                }
                let handle = insert_open(Ext4Open::Directory { entries: proc::directory_entries() })?;
                return Ok(VfsResponse::Opened { handle, kind: NodeKind::Directory });
            }
            if path.starts_with("/dev/") || path.starts_with("/proc/") {
                return Err(if options.mutating() { Errno::EROFS } else { Errno::ENOENT });
            }
            if options.mutating() && !fs::root_writable() {
                return Err(Errno::EROFS);
            }
            let fs = fs::root().ok_or(Errno::ENOENT)?;
            let existing = lookup_inode(&fs, &path);
            let mut inode_ref = match existing {
                Ok(inode) => {
                    if options.create && options.exclusive {
                        return Err(Errno::EEXIST);
                    }
                    fs.get_inode_ref(inode).map_err(ext4_error)?
                }
                Err(Errno::ENOENT) if options.create && !options.directory => {
                    let (parent, name) = path.rsplit_once('/').ok_or(Errno::ENOENT)?;
                    let parent = lookup_inode(&fs, parent)?;
                    if !fs.get_inode_ref(parent).map_err(ext4_error)?.inode.is_dir() {
                        return Err(Errno::ENOTDIR);
                    }
                    if options.truncate && matches!(options.access, AccessMode::ReadOnly) {
                        return Err(Errno::EINVAL);
                    }
                    prepare_open()?;
                    let mut created = fs.create(parent, name, 0o100000 | options.mode).map_err(ext4_error)?;
                    let now = timestamp();
                    created.inode.set_mode(0o100000 | options.mode);
                    created.inode.set_atime(now);
                    created.inode.set_mtime(now);
                    created.inode.set_ctime(now);
                    created.inode.set_i_crtime(now);
                    fs.write_back_inode(&mut created).map_err(ext4_error)?;
                    created
                }
                Err(error) => return Err(error),
            };
            let inode = inode_ref.inode_num;
            let (open, kind) = if inode_ref.inode.is_dir() {
                if options.mutating() {
                    return Err(Errno::EISDIR);
                }
                let mut entries: Vec<DirectoryEntry> = fs.dir_get_entries(inode).map_err(|_| Errno::EIO)?
                    .into_iter()
                    .map(|entry| DirectoryEntry {
                        inode: entry.inode as u64,
                        file_type: entry.get_de_type(),
                        name: entry.name[..entry.get_name_len()].to_vec(),
                    })
                    .collect();
                if path == "/" && !entries.iter().any(|entry| entry.name == b"dev") {
                    entries.push(dev::root_entry());
                }
                if path == "/" && !entries.iter().any(|entry| entry.name == b"proc") {
                    entries.push(proc::root_entry());
                }
                (Ext4Open::Directory { entries }, NodeKind::Directory)
            } else if inode_ref.inode.is_file() {
                if options.directory {
                    return Err(Errno::ENOTDIR);
                }
                if options.truncate {
                    if matches!(options.access, AccessMode::ReadOnly) {
                        return Err(Errno::EINVAL);
                    }
                    prepare_open()?;
                    fs.truncate_inode(&mut inode_ref, 0).map_err(ext4_error)?;
                    stamp_modified(&fs, inode)?;
                }
                (Ext4Open::File { fs, inode }, NodeKind::File)
            } else {
                return Err(Errno::ENOENT);
            };
            let handle = insert_open(open)?;
            Ok(VfsResponse::Opened { handle, kind })
        }
        VfsRequest::Metadata { path } => {
            if let Some(node) = dev::node(&path) {
                return node.map(|node| VfsResponse::Metadata(node.metadata));
            }
            if let Some(node) = proc::node(&path) {
                return node.map(|node| VfsResponse::Metadata(node.metadata));
            }
            let (fs, inode) = lookup(&path)?;
            Ok(VfsResponse::Metadata(node(&fs, inode)?.metadata))
        }
        VfsRequest::ReadAll { path } => {
            if let Some(data) = proc::read_all(&path) {
                return data.map(VfsResponse::Data);
            }
            let (fs, inode) = lookup(&path)?;
            let inode_ref = fs.get_inode_ref(inode).map_err(|_| Errno::EIO)?;
            if !inode_ref.inode.is_file() {
                return Err(Errno::EISDIR);
            }
            let size = usize::try_from(inode_ref.inode.size()).map_err(|_| Errno::EOVERFLOW)?;
            let mut data = vec![0; size];
            let count = fs.read_at(inode, 0, &mut data).map_err(|_| Errno::EIO)?;
            data.truncate(count);
            Ok(VfsResponse::Data(data))
        }
        VfsRequest::Read {
            handle,
            offset,
            length,
        } => {
            let (fs, inode) = {
                let opens = open_files().lock();
                let Some(Ext4Open::File { fs, inode }) =
                    opens.entries.get(handle.0).and_then(Option::as_ref)
                else {
                    return Err(Errno::EBADF);
                };
                (Arc::clone(fs), *inode)
            };
            let mut data = vec![0; length];
            let count = fs
                .read_at(inode, offset, &mut data)
                .map_err(|_| Errno::EIO)?;
            data.truncate(count);
            Ok(VfsResponse::Data(data))
        }
        VfsRequest::Write {
            handle,
            offset,
            data,
        } => {
            if !fs::root_writable() {
                return Err(Errno::EROFS);
            }
            let (fs, inode) = {
                let opens = open_files().lock();
                let Some(Ext4Open::File { fs, inode }) =
                    opens.entries.get(handle.0).and_then(Option::as_ref)
                else {
                    return Err(Errno::EBADF);
                };
                (Arc::clone(fs), *inode)
            };
            let position = match offset {
                Some(offset) => offset,
                None => usize::try_from(fs.get_inode_ref(inode).map_err(ext4_error)?.inode.size())
                    .map_err(|_| Errno::EFBIG)?,
            };
            position.checked_add(data.len()).ok_or(Errno::EFBIG)?;
            let count = fs.write_at(inode, position, &data).map_err(ext4_error)?;
            if count != 0 {
                stamp_modified(&fs, inode)?;
            }
            Ok(VfsResponse::Written { count, position: position + count })
        }
        VfsRequest::ReadDir { handle, position } => {
            let opens = open_files().lock();
            let Some(Ext4Open::Directory { entries }) =
                opens.entries.get(handle.0).and_then(Option::as_ref)
            else {
                return Err(Errno::ENOTDIR);
            };
            Ok(VfsResponse::DirectoryEntry(entries.get(position).cloned()))
        }
        VfsRequest::Size { handle } => {
            let (fs, inode) = {
                let opens = open_files().lock();
                let Some(Ext4Open::File { fs, inode }) =
                    opens.entries.get(handle.0).and_then(Option::as_ref)
                else {
                    return Err(Errno::EBADF);
                };
                (Arc::clone(fs), *inode)
            };
            let size = usize::try_from(fs.get_inode_ref(inode).map_err(|_| Errno::EIO)?.inode.size())
                .map_err(|_| Errno::EOVERFLOW)?;
            Ok(VfsResponse::Size(size))
        }
        VfsRequest::Close { handle } => {
            remove_open(handle)?;
            Ok(VfsResponse::Closed)
        }
    }
}

fn prepare_open() -> Result<(), Errno> {
    let mut opens = open_files().lock();
    if opens.entries.iter().all(Option::is_some) {
        opens.entries.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
    }
    Ok(())
}

fn ext4_error(error: ext4_rs::Ext4Error) -> Errno {
    use ext4_rs::Errno as Ext;
    match error.error() {
        Ext::ENOENT => Errno::ENOENT,
        Ext::ENOTDIR => Errno::ENOTDIR,
        Ext::ENOSPC => Errno::ENOSPC,
        Ext::EFBIG => Errno::EFBIG,
        Ext::EROFS => Errno::EROFS,
        Ext::EEXIST => Errno::EEXIST,
        Ext::ENOMEM => Errno::ENOMEM,
        Ext::EINVAL => Errno::EINVAL,
        _ => Errno::EIO,
    }
}

fn timestamp() -> u32 {
    crate::kernel::syscall::sys_time::filesystem_seconds()
}

fn stamp_modified(fs: &Ext4, inode: u32) -> Result<(), Errno> {
    let mut inode = fs.get_inode_ref(inode).map_err(ext4_error)?;
    let now = timestamp();
    inode.inode.set_mtime(now);
    inode.inode.set_ctime(now);
    fs.write_back_inode(&mut inode).map_err(ext4_error)
}

fn lookup_inode(fs: &Ext4, path: &str) -> Result<u32, Errno> {
    if path.split('/').any(|name| name.len() > 255) {
        return Err(Errno::ENAMETOOLONG);
    }
    let mut inode = fs::ROOT_INODE;
    // Pass a single component at a time: the fork's multi-component parser
    // uses character indices to slice byte offsets.
    for name in path.split('/').filter(|name| !name.is_empty()) {
        inode = fs.generic_open(name, &mut inode, false, 0, &mut 0).map_err(ext4_error)?;
    }
    Ok(inode)
}

fn lookup(path: &str) -> Result<(Arc<Ext4>, u32), Errno> {
    let fs = fs::root().ok_or(Errno::ENOENT)?;
    let inode = lookup_inode(&fs, path)?;
    Ok((fs, inode))
}

fn node(fs: &Ext4, inode: u32) -> Result<VfsNode, Errno> {
    let inode_ref = fs.get_inode_ref(inode).map_err(|_| Errno::EIO)?;
    let inode = inode_ref.inode;
    Ok(VfsNode {
        kind: if inode.is_dir() {
            NodeKind::Directory
        } else {
            NodeKind::File
        },
        metadata: FileMetadata {
            inode: inode_ref.inode_num as u64,
            mode: inode.mode,
            uid: inode.uid as u32 | ((inode.osd2.l_i_uid_high as u32) << 16),
            gid: inode.gid as u32 | ((inode.osd2.l_i_gid_high as u32) << 16),
            links: inode.links_count as u32,
            size: inode.size(),
            blocks: inode.blocks as u64 | ((inode.osd2.l_i_blocks_high as u64) << 32),
            atime: inode.atime,
            mtime: inode.mtime,
            ctime: inode.ctime,
            btime: inode.i_crtime,
        },
    })
}

pub fn open_file(proc: &mut Process, path: &str, options: OpenOptions) -> Result<Arc<dyn FileOps>, Errno> {
    if let Some(target) = dev::open(proc, path, options.access) {
        return target;
    }
    if let Some(target) = proc::open(path, options.access) {
        return if options.mutating() { Err(Errno::EROFS) } else { target };
    }
    match crate::fs::with_process(proc, || request(VfsRequest::Open {
        path: String::from(path),
        options,
    }))? {
        VfsResponse::Opened { handle, kind } => Ok(Arc::new(openfd::OpenFD::new(handle, kind, options.append))),
        _ => Err(Errno::EIO),
    }
}

pub fn metadata(path: &str) -> Result<FileMetadata, Errno> {
    match request(VfsRequest::Metadata {
        path: String::from(path),
    })? {
        VfsResponse::Metadata(metadata) => Ok(metadata),
        _ => Err(Errno::EIO),
    }
}

pub fn read_all(path: &str) -> Result<Vec<u8>, Errno> {
    match request(VfsRequest::ReadAll {
        path: String::from(path),
    })? {
        VfsResponse::Data(data) => Ok(data),
        _ => Err(Errno::EIO),
    }
}

struct LinuxDirent64<'a> {
    inode: u64,
    next_offset: i64,
    file_type: u8,
    name: &'a [u8],
}

impl LinuxDirent64<'_> {
    const HEADER_LEN: usize = 19;

    fn encode(&self) -> Vec<u8> {
        let record_len = (Self::HEADER_LEN + self.name.len() + 1 + 7) & !7;
        let mut bytes = vec![0u8; record_len];
        bytes[0..8].copy_from_slice(&self.inode.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.next_offset.to_le_bytes());
        bytes[16..18].copy_from_slice(&(record_len as u16).to_le_bytes());
        bytes[18] = self.file_type;
        bytes[Self::HEADER_LEN..Self::HEADER_LEN + self.name.len()].copy_from_slice(self.name);
        bytes
    }
}
