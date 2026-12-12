mod dev;
mod file;
pub(crate) mod gate;
mod openfd;
mod proc;

use alloc::{string::String, sync::Arc, vec, vec::Vec};

use ext4_rs::Ext4;

use crate::{
    errno::Errno,
    fs,
    process::{Process, fd::FileOps},
};

pub use file::{AccessMode, DirectoryEntry, FileMetadata, NodeKind, VfsNode};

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

fn open_ext4(fs: &Ext4, path: &str, options: OpenOptions) -> Result<openfd::Target, Errno> {
    if path.starts_with("/dev/") || path.starts_with("/proc/") {
        return Err(if options.mutating() {
            Errno::EROFS
        } else {
            Errno::ENOENT
        });
    }
    if options.mutating() && !fs::root_writable() {
        return Err(Errno::EROFS);
    }
    let existing = lookup_inode(fs, &path);
    let mut inode_ref = match existing {
        Ok(inode) => {
            if options.create && options.exclusive {
                return Err(Errno::EEXIST);
            }
            fs.get_inode_ref(inode).map_err(ext4_error)?
        }
        Err(Errno::ENOENT) if options.create && !options.directory => {
            let (parent, name) = path.rsplit_once('/').ok_or(Errno::ENOENT)?;
            let parent = lookup_inode(fs, parent)?;
            if !fs.get_inode_ref(parent).map_err(ext4_error)?.inode.is_dir() {
                return Err(Errno::ENOTDIR);
            }
            if options.truncate && matches!(options.access, AccessMode::ReadOnly) {
                return Err(Errno::EINVAL);
            }
            fs.create_with_time(parent, name, 0o100000 | options.mode, timestamp())
                .map_err(ext4_error)?
        }
        Err(error) => return Err(error),
    };
    let inode = inode_ref.inode_num;
    let target = if inode_ref.inode.is_dir() {
        if options.mutating() {
            return Err(Errno::EISDIR);
        }
        let mut entries: Vec<DirectoryEntry> = fs
            .dir_get_entries(inode)
            .map_err(|_| Errno::EIO)?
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
        openfd::Target::Directory(entries)
    } else if inode_ref.inode.is_file() {
        if options.directory {
            return Err(Errno::ENOTDIR);
        }
        if options.truncate {
            if matches!(options.access, AccessMode::ReadOnly) {
                return Err(Errno::EINVAL);
            }
            fs.truncate_inode_with_time(&mut inode_ref, 0, timestamp())
                .map_err(ext4_error)?;
        }
        openfd::Target::File(inode)
    } else {
        return Err(Errno::ENOENT);
    };
    Ok(target)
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

fn lookup_inode(fs: &Ext4, path: &str) -> Result<u32, Errno> {
    if path.split('/').any(|name| name.len() > 255) {
        return Err(Errno::ENAMETOOLONG);
    }
    let mut inode = fs::ROOT_INODE;
    // Pass a single component at a time: the fork's multi-component parser
    // uses character indices to slice byte offsets.
    for name in path.split('/').filter(|name| !name.is_empty()) {
        inode = fs
            .generic_open(name, &mut inode, false, 0, &mut 0)
            .map_err(ext4_error)?;
    }
    Ok(inode)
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

pub fn open_file(
    caller: &mut Process,
    path: &str,
    options: OpenOptions,
) -> Result<Arc<dyn FileOps>, Errno> {
    if let Some(target) = dev::open(caller, path, options.access) {
        return target;
    }
    if let Some(target) = proc::open(path, options.access) {
        return if options.mutating() {
            Err(Errno::EROFS)
        } else {
            target
        };
    }
    let target = match path {
        "/dev" | "/proc" if options.mutating() => return Err(Errno::EROFS),
        "/dev" => openfd::Target::Directory(dev::directory_entries()),
        "/proc" => openfd::Target::Directory(proc::directory_entries()),
        _ => fs::with_root(caller, |fs| open_ext4(fs, path, options))?,
    };
    Ok(Arc::new(openfd::OpenFD::new(target, options.append)))
}

pub fn lookup(caller: &mut Process, path: &str) -> Result<VfsNode, Errno> {
    if let Some(node) = dev::node(path).or_else(|| proc::node(path)) {
        return node;
    }
    fs::with_root(caller, |fs| node(fs, lookup_inode(fs, path)?))
}

pub fn metadata(caller: &mut Process, path: &str) -> Result<FileMetadata, Errno> {
    Ok(lookup(caller, path)?.metadata)
}

pub fn read_all(caller: &mut Process, path: &str) -> Result<Vec<u8>, Errno> {
    if let Some(data) = proc::read_all(path) {
        return data;
    }
    fs::with_root(caller, |fs| {
        let inode = lookup_inode(fs, path)?;
        let inode_ref = fs.get_inode_ref(inode).map_err(ext4_error)?;
        if !inode_ref.inode.is_file() {
            return Err(Errno::EISDIR);
        }
        let size = usize::try_from(inode_ref.inode.size()).map_err(|_| Errno::EOVERFLOW)?;
        let mut data = vec![0; size];
        let count = fs.read_at(inode, 0, &mut data).map_err(ext4_error)?;
        data.truncate(count);
        Ok(data)
    })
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
