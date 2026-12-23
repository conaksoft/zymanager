//! The few C declarations the monitors need that the `libc` crate doesn't have, and small safe wrappers.

use std::ffi::{CStr, CString, c_char, c_void};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSNumber, NSString};

pub type Dict = NSDictionary<NSString, AnyObject>;

// Property dictionaries (IOKit and IOReport hand out CF objects, which are the same as NSDictionary & co.)

/// Takes over a CF object returned by a Create/Copy function.
///
/// # Safety
/// `ptr` must be null or a +1 CF dictionary with string keys.
pub unsafe fn take_dict(ptr: *mut AnyObject) -> Option<Retained<Dict>> {
    unsafe { Some(Retained::cast_unchecked(Retained::from_raw(ptr)?.downcast::<NSDictionary>().ok()?)) }
}

pub fn get(dict: &Dict, key: &str) -> Option<Retained<AnyObject>> {
    dict.objectForKey(&NSString::from_str(key))
}

pub fn get_u64(dict: &Dict, key: &str) -> Option<u64> {
    get(dict, key)?.downcast::<NSNumber>().ok().map(|n| n.unsignedLongLongValue())
}

pub fn get_string(dict: &Dict, key: &str) -> Option<String> {
    get(dict, key)?.downcast::<NSString>().ok().map(|s| s.to_string())
}

// IOKit registry

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(port: u32, matching: *mut c_void, iterator: *mut u32) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: &NSString, allocator: *const c_void, options: u32) -> *mut AnyObject;
    fn IORegistryEntryCreateCFProperties(entry: u32, out: *mut *mut AnyObject, allocator: *const c_void, options: u32) -> i32;
    fn IORegistryEntrySearchCFProperty(entry: u32, plane: *const c_char, key: &NSString, allocator: *const c_void, options: u32) -> *mut AnyObject;
    fn IORegistryEntryGetChildIterator(entry: u32, plane: *const c_char, iterator: *mut u32) -> i32;
    fn IORegistryEntryGetParentEntry(entry: u32, plane: *const c_char, parent: *mut u32) -> i32;
}

const SERVICE_PLANE: &CStr = c"IOService";
const RECURSIVE: u32 = 1;
const PARENTS: u32 = 2;

/// One entry of the I/O registry; released when dropped.
pub struct IoEntry(u32);

impl Drop for IoEntry {
    fn drop(&mut self) {
        unsafe { IOObjectRelease(self.0) };
    }
}

impl IoEntry {
    /// Every service of a driver class.
    pub fn of_class(class: &str) -> Vec<IoEntry> {
        let name = CString::new(class).unwrap();
        collect(|it| unsafe { IOServiceGetMatchingServices(0, IOServiceMatching(name.as_ptr()), it) })
    }

    pub fn children(&self) -> Vec<IoEntry> {
        collect(|it| unsafe { IORegistryEntryGetChildIterator(self.0, SERVICE_PLANE.as_ptr(), it) })
    }

    pub fn property(&self, key: &str) -> Option<Retained<AnyObject>> {
        unsafe { Retained::from_raw(IORegistryEntryCreateCFProperty(self.0, &NSString::from_str(key), std::ptr::null(), 0)) }
    }

    pub fn dict(&self, key: &str) -> Option<Retained<Dict>> {
        // SAFETY: registry dictionaries have string keys.
        self.property(key)?.downcast::<NSDictionary>().ok().map(|d| unsafe { Retained::cast_unchecked(d) })
    }

    pub fn properties(&self) -> Option<Retained<Dict>> {
        let mut out = std::ptr::null_mut();
        unsafe {
            IORegistryEntryCreateCFProperties(self.0, &mut out, std::ptr::null(), 0);
            take_dict(out)
        }
    }

    /// Looks in the entries above this one (e.g. the SSD controller above a disk driver).
    pub fn in_parents(&self, key: &str) -> Option<Retained<AnyObject>> {
        let key = NSString::from_str(key);
        unsafe { Retained::from_raw(IORegistryEntrySearchCFProperty(self.0, SERVICE_PLANE.as_ptr(), &key, std::ptr::null(), RECURSIVE | PARENTS)) }
    }
}

/// "BSD Name"s found on the way up from an entry (an APFS container's physical store, a partition's disk).
pub fn ancestors_bsd_names(entry: &IoEntry) -> Vec<String> {
    let mut names = Vec::new();
    let mut current = None;
    for _ in 0..24 {
        let mut parent = 0;
        let from = current.as_ref().map_or(entry.0, |e: &IoEntry| e.0);
        if unsafe { IORegistryEntryGetParentEntry(from, SERVICE_PLANE.as_ptr(), &mut parent) } != 0 {
            break;
        }
        let parent = IoEntry(parent);
        if let Some(name) = parent.property("BSD Name").and_then(|n| n.downcast::<NSString>().ok()) {
            names.push(name.to_string());
        }
        current = Some(parent);
    }
    names
}

fn collect(start: impl FnOnce(*mut u32) -> i32) -> Vec<IoEntry> {
    let mut iterator = 0;
    if start(&mut iterator) != 0 {
        return Vec::new();
    }
    let iterator = IoEntry(iterator);
    std::iter::from_fn(|| {
        let next = unsafe { IOIteratorNext(iterator.0) };
        (next != 0).then_some(IoEntry(next))
    })
    .collect()
}

// Private functions, looked up at run time so a missing one only hides a value instead of stopping the app.

pub fn symbol<F: Copy>(library: Option<&CStr>, name: &CStr) -> Option<F> {
    assert_eq!(size_of::<F>(), size_of::<*mut c_void>());
    unsafe {
        let handle = match library {
            Some(path) => libc::dlopen(path.as_ptr(), libc::RTLD_LAZY),
            None => libc::RTLD_DEFAULT,
        };
        if library.is_some() && handle.is_null() {
            return None;
        }
        let f = libc::dlsym(handle, name.as_ptr());
        // SAFETY: the caller names the function's real type; sizes were checked above.
        (!f.is_null()).then(|| std::mem::transmute_copy::<*mut c_void, F>(&f))
    }
}

// sysctl

pub fn sysctl<T: Copy>(name: &CStr) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>();
    let ok = unsafe { libc::sysctlbyname(name.as_ptr(), value.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
    // SAFETY: only plain C numbers and structs are read this way, and the buffer was zeroed.
    (ok == 0).then(|| unsafe { value.assume_init() })
}

pub fn sysctl_string(name: &CStr) -> Option<String> {
    let mut size = 0;
    unsafe {
        if libc::sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
        let mut buf = vec![0u8; size];
        if libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
        Some(CStr::from_bytes_until_nul(&buf).ok()?.to_string_lossy().into_owned())
    }
}

/// `sysctl` with a numeric name, growing the buffer as needed.
pub fn sysctl_bytes(mib: &mut [i32]) -> Option<Vec<u8>> {
    for _ in 0..4 {
        let mut size = 0;
        unsafe {
            if libc::sysctl(mib.as_mut_ptr(), mib.len() as u32, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) != 0 {
                return None;
            }
            size += size / 8 + 4096; // the list may grow between the two calls
            let mut buf = vec![0u8; size];
            if libc::sysctl(mib.as_mut_ptr(), mib.len() as u32, buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) == 0 {
                buf.truncate(size);
                return Some(buf);
            }
        }
    }
    None
}

/// Reads a plain value at a byte offset of a kernel structure.
pub fn read<T: Copy>(bytes: &[u8], offset: usize) -> T {
    assert!(offset + size_of::<T>() <= bytes.len());
    unsafe { std::ptr::read_unaligned(bytes.as_ptr().add(offset).cast()) }
}
