//! Folder sizes and volume capacity.
//!
//! Folders are read with `getattrlistbulk`, which returns names, types and allocated sizes of many files
//! in one call, by a few threads sharing one queue. That is several times faster than asking per file.

use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

/// The work is waiting for the SSD, not computing: 10 threads read a 36 GB Gradle cache a third faster than 5.
const THREADS: usize = 10;

const ATTR_BIT_MAP_COUNT: u16 = 5;
const ATTR_CMN_NAME: u32 = 0x0000_0001;
const ATTR_CMN_OBJTYPE: u32 = 0x0000_0008;
const ATTR_CMN_FILEID: u32 = 0x0200_0000;
const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;
const ATTR_FILE_LINKCOUNT: u32 = 0x0000_0001;
const ATTR_FILE_ALLOCSIZE: u32 = 0x0000_0004;
const VREG: u32 = 1;
const VDIR: u32 = 2;

#[repr(C)]
struct AttrList {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

unsafe extern "C" {
    fn getattrlistbulk(fd: i32, list: *mut AttrList, buf: *mut u8, size: usize, options: u64) -> i32;
}

struct Task {
    target: usize,
    dir: PathBuf,
}

struct Queue {
    tasks: Vec<Task>,
    /// Tasks taken but not finished; the scan is over when this and `tasks` are both empty.
    active: usize,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    totals: Vec<AtomicU64>,
    /// Device of each target: other volumes mounted inside it aren't entered.
    devices: Vec<u64>,
    /// Files with several hard links (pnpm's store) are counted once per target.
    links: Mutex<HashSet<(usize, u64)>>,
}

/// Bytes allocated on disk for each path. Symbolic links aren't followed and count as zero.
pub fn measure(paths: &[PathBuf]) -> Vec<u64> {
    let mut tasks = Vec::new();
    let mut totals = Vec::with_capacity(paths.len());
    let mut devices = Vec::with_capacity(paths.len());
    for (target, path) in paths.iter().enumerate() {
        let (mut size, mut dev) = (0, 0);
        if let Ok(m) = std::fs::symlink_metadata(path) {
            dev = m.dev();
            if m.is_dir() {
                tasks.push(Task { target, dir: path.clone() });
            } else if m.is_file() {
                size = m.blocks() * 512;
            }
        }
        totals.push(AtomicU64::new(size));
        devices.push(dev);
    }
    if tasks.is_empty() {
        return totals.into_iter().map(AtomicU64::into_inner).collect();
    }
    let shared = Shared {
        queue: Mutex::new(Queue { tasks, active: 0 }),
        ready: Condvar::new(),
        totals,
        devices,
        links: Mutex::new(HashSet::new()),
    };
    std::thread::scope(|s| {
        for _ in 0..THREADS {
            s.spawn(|| worker(&shared));
        }
    });
    shared.totals.into_iter().map(AtomicU64::into_inner).collect()
}

fn worker(shared: &Shared) {
    let mut buffer = vec![0u8; 128 * 1024];
    let mut subdirs = Vec::new();
    loop {
        let task = {
            let mut q = shared.queue.lock().unwrap();
            loop {
                if let Some(task) = q.tasks.pop() {
                    q.active += 1;
                    break task;
                }
                if q.active == 0 {
                    shared.ready.notify_all();
                    return;
                }
                q = shared.ready.wait(q).unwrap();
            }
        };
        let size = read_dir(shared, &task, &mut buffer, &mut subdirs);
        shared.totals[task.target].fetch_add(size, Ordering::Relaxed);
        let mut q = shared.queue.lock().unwrap();
        q.active -= 1;
        let added = subdirs.len();
        q.tasks.extend(subdirs.drain(..).map(|dir| Task { target: task.target, dir }));
        if added > 0 || q.active == 0 {
            shared.ready.notify_all();
        }
    }
}

fn read_dir(shared: &Shared, task: &Task, buffer: &mut [u8], subdirs: &mut Vec<PathBuf>) -> u64 {
    let Ok(path) = CString::new(task.dir.as_os_str().as_bytes()) else { return 0 };
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let fd = unsafe { libc::open(path.as_ptr(), flags) };
    if fd < 0 {
        return 0;
    }
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let same_volume = unsafe { libc::fstat(fd, &mut stat) } == 0 && stat.st_dev as u64 == shared.devices[task.target];
    let mut total = 0;
    if same_volume {
        let mut list = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_NAME | ATTR_CMN_OBJTYPE | ATTR_CMN_FILEID,
            volattr: 0,
            dirattr: 0,
            fileattr: ATTR_FILE_LINKCOUNT | ATTR_FILE_ALLOCSIZE,
            forkattr: 0,
        };
        loop {
            let n = unsafe { getattrlistbulk(fd, &mut list, buffer.as_mut_ptr(), buffer.len(), 0) };
            if n <= 0 {
                break;
            }
            let mut offset = 0;
            for _ in 0..n {
                let length = read_u32(buffer, offset) as usize;
                total += read_entry(shared, task, &buffer[offset..offset + length], subdirs);
                offset += length;
            }
        }
    }
    unsafe { libc::close(fd) };
    total
}

fn read_entry(shared: &Shared, task: &Task, entry: &[u8], subdirs: &mut Vec<PathBuf>) -> u64 {
    // length, then the set of attributes that came back (common, volume, dir, file, fork).
    let common = read_u32(entry, 4);
    let file = read_u32(entry, 16);
    let mut at = 24;
    let mut name = None;
    let mut kind = 0;
    let mut id = 0;
    if common & ATTR_CMN_NAME != 0 {
        let start = at + read_u32(entry, at) as usize;
        name = CStr::from_bytes_until_nul(&entry[start..]).ok();
        at += 8;
    }
    if common & ATTR_CMN_OBJTYPE != 0 {
        kind = read_u32(entry, at);
        at += 4;
    }
    if common & ATTR_CMN_FILEID != 0 {
        id = read_u64(entry, at);
        at += 8;
    }
    if kind == VDIR {
        if let Some(name) = name {
            subdirs.push(task.dir.join(OsStr::from_bytes(name.to_bytes())));
        }
        return 0;
    }
    if kind != VREG {
        return 0;
    }
    let mut links = 1;
    if file & ATTR_FILE_LINKCOUNT != 0 {
        links = read_u32(entry, at);
        at += 4;
    }
    let size = if file & ATTR_FILE_ALLOCSIZE != 0 { read_u64(entry, at) } else { 0 };
    if links > 1 && !shared.links.lock().unwrap().insert((task.target, id)) {
        return 0;
    }
    size
}

fn read_u32(b: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(b[at..at + 4].try_into().unwrap())
}

fn read_u64(b: &[u8], at: usize) -> u64 {
    u64::from_ne_bytes(b[at..at + 8].try_into().unwrap())
}

/// Exists, without following a final symbolic link.
pub fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Which volume a path is on, to keep an external disk's folders out of the startup disk's totals.
pub fn device(path: &Path) -> u64 {
    std::fs::symlink_metadata(path).map(|m| m.dev()).unwrap_or(0)
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Volume {
    pub total: u64,
    pub available: u64,
    pub device: u64,
}

impl Volume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    /// The disk the user's files live on.
    pub fn home() -> Volume {
        Volume::at(&crate::core::home())
    }

    pub fn at(path: &Path) -> Volume {
        let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return Volume::default() };
        let mut s: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c.as_ptr(), &mut s) } != 0 {
            return Volume::default();
        }
        let block = s.f_bsize as u64;
        Volume { total: s.f_blocks * block, available: s.f_bavail * block, device: device(path) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_files_folders_links_and_symlinks() {
        let root = std::env::temp_dir().join(format!("zym-size-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b/c")).unwrap();
        std::fs::write(root.join("one"), vec![1u8; 100_000]).unwrap();
        std::fs::write(root.join("a/b/c/two"), vec![1u8; 300_000]).unwrap();
        std::fs::hard_link(root.join("one"), root.join("a/linked")).unwrap();
        std::os::unix::fs::symlink("/usr", root.join("a/outside")).unwrap();

        let expected: u64 = ["one", "a/b/c/two"]
            .iter()
            .map(|p| std::fs::metadata(root.join(p)).unwrap().blocks() * 512)
            .sum();
        let sizes = measure(&[root.clone(), root.join("a/outside"), root.join("missing"), root.join("a/b")]);
        assert_eq!(sizes[..3], [expected, 0, 0]);
        assert!(sizes[3] > 0 && sizes[3] < expected);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_the_home_volume() {
        let v = Volume::home();
        assert!(v.total > v.available && v.available > 0);
    }
}
