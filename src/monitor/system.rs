//! Whole-machine measurements: processor, memory, disks, network and graphics.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use objc2_foundation::{NSData, NSFileManager, NSNumber, NSString, ns_string};

use crate::core::disk_usage::Volume;
use crate::i18n::l;
use crate::monitor::power::PowerReader;
use crate::monitor::sys::{self, IoEntry};

// Processor

#[derive(Clone, Debug, Default)]
pub struct Cpu {
    /// Share of the whole machine in use, 0–100.
    pub total: f32,
    /// The part of it spent in the kernel.
    pub kernel: f32,
    pub cores: Vec<f32>,
    pub cores_kernel: Vec<f32>,
    /// Current average clock, from the chip's own counters (Apple silicon).
    pub mhz: Option<f32>,
    pub watts: Option<f32>,
    pub processes: u32,
    pub threads: u32,
    pub open_files: u32,
    pub uptime: Duration,
}

/// Facts that never change while the Mac is on.
#[derive(Clone, Debug, Default)]
pub struct CpuInfo {
    pub name: String,
    pub cores: u32,
    pub logical: u32,
    pub performance: u32,
    pub efficiency: u32,
    pub base_mhz: Option<f32>,
    pub l1: u64,
    pub l2: u64,
    pub l3: u64,
    pub virtualization: bool,
}

impl CpuInfo {
    pub fn read() -> CpuInfo {
        let n = |name| sys::sysctl::<u32>(name).unwrap_or(0);
        let performance = n(c"hw.perflevel0.logicalcpu");
        let efficiency = n(c"hw.perflevel1.logicalcpu");
        let size = |name| sys::sysctl::<u64>(name).unwrap_or(0);
        // Apple silicon has separate caches per core type; add them up the way Task Manager does.
        let (l1, l2) = if performance > 0 {
            let per_core = |level: u32| match level {
                0 => size(c"hw.perflevel0.l1icachesize") + size(c"hw.perflevel0.l1dcachesize"),
                _ => size(c"hw.perflevel1.l1icachesize") + size(c"hw.perflevel1.l1dcachesize"),
            };
            let clusters = |count: u32, shared: u32| if shared > 0 { count.div_ceil(shared) as u64 } else { 1 };
            (
                per_core(0) * performance as u64 + per_core(1) * efficiency as u64,
                size(c"hw.perflevel0.l2cachesize") * clusters(performance, n(c"hw.perflevel0.cpusperl2"))
                    + size(c"hw.perflevel1.l2cachesize") * clusters(efficiency, n(c"hw.perflevel1.cpusperl2")),
            )
        } else {
            let cores = n(c"hw.physicalcpu") as u64;
            ((size(c"hw.l1icachesize") + size(c"hw.l1dcachesize")) * cores, size(c"hw.l2cachesize") * cores)
        };
        CpuInfo {
            name: sys::sysctl_string(c"machdep.cpu.brand_string").unwrap_or_default(),
            cores: n(c"hw.physicalcpu"),
            logical: n(c"hw.logicalcpu"),
            performance,
            efficiency,
            base_mhz: sys::sysctl::<u64>(c"hw.cpufrequency").filter(|f| *f > 0).map(|f| f as f32 / 1e6),
            l1,
            l2,
            l3: size(c"hw.l3cachesize"),
            virtualization: n(c"kern.hv_support") == 1,
        }
    }
}

unsafe extern "C" {
    fn mach_host_self() -> u32;
    static mach_task_self_: u32;
}

/// Asked for once, because every call of `mach_host_self` adds a reference to the port.
fn host() -> u32 {
    static HOST: OnceLock<u32> = OnceLock::new();
    *HOST.get_or_init(|| unsafe { mach_host_self() })
}

/// user, system, idle, nice ticks of each core since the Mac started.
fn core_ticks() -> Vec<[u32; 4]> {
    let (mut count, mut info, mut info_count) = (0, std::ptr::null_mut(), 0);
    unsafe {
        let ok = libc::host_processor_info(host(), libc::PROCESSOR_CPU_LOAD_INFO, &mut count, &mut info, &mut info_count);
        if ok != 0 {
            return Vec::new();
        }
        let values = std::slice::from_raw_parts(info as *const u32, info_count as usize);
        let ticks = values.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
        libc::vm_deallocate(mach_task_self_, info as usize, info_count as usize * size_of::<i32>());
        ticks
    }
}

/// (busy, kernel) percent between two readings; the counters wrap around.
fn load(old: &[u32; 4], new: &[u32; 4]) -> (f32, f32) {
    let d: Vec<f32> = old.iter().zip(new).map(|(a, b)| b.wrapping_sub(*a) as f32).collect();
    let all: f32 = d.iter().sum();
    if all <= 0.0 { (0.0, 0.0) } else { ((all - d[2]) / all * 100.0, d[1] / all * 100.0) }
}

pub fn uptime() -> Duration {
    let boot: Option<libc::timeval> = sys::sysctl(c"kern.boottime");
    let started = boot.map(|t| UNIX_EPOCH + Duration::from_secs(t.tv_sec as u64)).unwrap_or_else(SystemTime::now);
    started.elapsed().unwrap_or_default()
}

// Memory

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Pressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

impl Pressure {
    pub fn title(self) -> &'static str {
        match self {
            Pressure::Normal => "Normal",
            Pressure::Warning => l("Sıkışık", "Under pressure"),
            Pressure::Critical => l("Kritik", "Critical"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    pub physical: u64,
    pub apps: u64,
    pub wired: u64,
    /// Space the compressor occupies, and what it holds uncompressed.
    pub compressed: u64,
    pub compressed_from: u64,
    pub cached: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub pressure: Pressure,
    pub swap_in: f64,
    pub swap_out: f64,
}

impl Memory {
    /// Same definition as Activity Monitor's "Memory Used".
    pub fn used(&self) -> u64 {
        (self.apps + self.wired + self.compressed).min(self.physical)
    }

    pub fn available(&self) -> u64 {
        self.physical - self.used()
    }

    pub fn percent(&self) -> f32 {
        if self.physical == 0 { 0.0 } else { (self.used() as f64 / self.physical as f64 * 100.0) as f32 }
    }

    /// Swap above a quarter of the RAM is felt as slowness.
    pub fn swap_heavy(&self) -> bool {
        self.swap_used > self.physical / 4
    }
}

struct MemoryRaw {
    memory: Memory,
    swap_ins: u64,
    swap_outs: u64,
}

fn read_memory() -> MemoryRaw {
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = (size_of::<libc::vm_statistics64>() / size_of::<i32>()) as u32;
    unsafe {
        libc::host_statistics64(host(), libc::HOST_VM_INFO64, (&raw mut stats).cast(), &mut count);
    }
    let page = sys::sysctl::<u64>(c"hw.pagesize").unwrap_or(16384);
    let swap: Option<libc::xsw_usage> = sys::sysctl(c"vm.swapusage");
    let level = sys::sysctl::<i32>(c"kern.memorystatus_vm_pressure_level").unwrap_or(1);
    let pages = |n: u32| n as u64 * page;
    MemoryRaw {
        memory: Memory {
            physical: sys::sysctl(c"hw.memsize").unwrap_or(0),
            apps: pages(stats.internal_page_count).saturating_sub(pages(stats.purgeable_count)),
            wired: pages(stats.wire_count),
            compressed: pages(stats.compressor_page_count),
            compressed_from: stats.total_uncompressed_pages_in_compressor * page,
            cached: pages(stats.external_page_count) + pages(stats.purgeable_count),
            swap_used: swap.as_ref().map_or(0, |s| s.xsu_used),
            swap_total: swap.as_ref().map_or(0, |s| s.xsu_total),
            pressure: match level {
                4.. => Pressure::Critical,
                2..=3 => Pressure::Warning,
                _ => Pressure::Normal,
            },
            swap_in: 0.0,
            swap_out: 0.0,
        },
        swap_ins: stats.swapins * page,
        swap_outs: stats.swapouts * page,
    }
}

// Disks

#[derive(Clone, Debug, Default)]
pub struct Disk {
    /// "disk0"
    pub id: String,
    pub model: String,
    pub solid_state: Option<bool>,
    /// "Apple Fabric", "USB", "PCI-Express"…
    pub connection: String,
    pub external: bool,
    pub capacity: u64,
    /// Share of the time the disk was busy, 0–100.
    pub active: f32,
    pub read: f64,
    pub write: f64,
    /// Average milliseconds per request.
    pub response_ms: f64,
    pub total_read: u64,
    pub total_written: u64,
    pub volumes: Vec<DiskVolume>,
}

impl Disk {
    pub fn is_system(&self) -> bool {
        self.volumes.iter().any(|v| v.mount == "/")
    }

    pub fn title(&self) -> String {
        if self.is_system() {
            return startup_disk_name();
        }
        self.volumes.first().map(|v| v.name()).filter(|n| !n.is_empty()).unwrap_or_else(|| self.model.clone())
    }
}

/// "Macintosh HD", unless the user renamed it.
pub fn startup_disk_name() -> String {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| NSFileManager::defaultManager().displayNameAtPath(ns_string!("/")).to_string()).clone()
}

#[derive(Clone, Debug, Default)]
pub struct DiskVolume {
    pub mount: String,
    pub available: u64,
}

impl DiskVolume {
    pub fn name(&self) -> String {
        if self.mount == "/" { startup_disk_name() } else { self.mount.rsplit('/').next().unwrap_or_default().to_string() }
    }
}

#[derive(Clone, Copy, Default)]
struct DiskCounters {
    read: u64,
    written: u64,
    operations: u64,
    busy_ns: u64,
}

/// Everything about a disk that doesn't change every second.
fn describe_disk(driver: &IoEntry, id: &str) -> Disk {
    let dict = |key| {
        driver.in_parents(key).and_then(|d| d.downcast::<objc2_foundation::NSDictionary>().ok()).map(|d| unsafe {
            // SAFETY: registry dictionaries have string keys.
            objc2::rc::Retained::cast_unchecked::<sys::Dict>(d)
        })
    };
    let device = dict("Device Characteristics");
    let protocol = dict("Protocol Characteristics");
    let text = |d: &Option<objc2::rc::Retained<sys::Dict>>, key| d.as_ref().and_then(|d| sys::get_string(d, key)).unwrap_or_default();
    let media = driver.children().into_iter().find_map(|c| c.property("Size")?.downcast::<NSNumber>().ok().map(|n| n.unsignedLongLongValue()));
    Disk {
        id: id.to_string(),
        model: text(&device, "Product Name").trim().to_string(),
        solid_state: match text(&device, "Medium Type").as_str() {
            "Solid State" => Some(true),
            "Rotational" => Some(false),
            _ => None,
        },
        connection: text(&protocol, "Physical Interconnect"),
        external: text(&protocol, "Physical Interconnect Location") == "External",
        capacity: media.unwrap_or(0),
        ..Default::default()
    }
}

/// Mounted volumes by physical disk. APFS puts volumes on a synthesized disk (disk3) whose store is on the
/// real one (disk0), so the registry is walked upwards from the volume.
fn volumes_by_disk(physical: &[String]) -> HashMap<String, Vec<DiskVolume>> {
    let mut map: HashMap<String, Vec<DiskVolume>> = HashMap::new();
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    let mut list: Vec<libc::statfs> = vec![unsafe { std::mem::zeroed() }; count.max(0) as usize + 4];
    let count = unsafe { libc::getfsstat(list.as_mut_ptr(), (list.len() * size_of::<libc::statfs>()) as i32, libc::MNT_NOWAIT) };
    let c_string = |b: &[libc::c_char]| unsafe { std::ffi::CStr::from_ptr(b.as_ptr()) }.to_string_lossy().into_owned();
    for fs in list.iter().take(count.max(0) as usize) {
        let (device, mount) = (c_string(&fs.f_mntfromname), c_string(&fs.f_mntonname));
        let Some(bsd) = device.strip_prefix("/dev/") else { continue };
        // The system volume's hidden siblings (Data, VM, Preboot…) share its space.
        if mount.starts_with("/System/Volumes") || (mount != "/" && !mount.starts_with("/Volumes")) {
            continue;
        }
        let Some(disk) = physical_disk(bsd, physical) else { continue };
        let v = Volume { total: fs.f_blocks * fs.f_bsize as u64, available: fs.f_bavail * fs.f_bsize as u64, device: 0 };
        map.entry(disk).or_default().push(DiskVolume { mount, available: v.available });
    }
    map
}

fn physical_disk(bsd: &str, physical: &[String]) -> Option<String> {
    let whole = |name: &str| name.strip_prefix("disk").map(|r| format!("disk{}", r.chars().take_while(|c| c.is_ascii_digit()).collect::<String>()));
    let disk = whole(bsd)?;
    if physical.contains(&disk) {
        return Some(disk);
    }
    // An APFS container: find its media entry and look for the physical store above it.
    for media in IoEntry::of_class("IOMedia") {
        if media.property("BSD Name").and_then(|n| n.downcast::<NSString>().ok()).is_some_and(|n| n.to_string() == disk) {
            return sys::ancestors_bsd_names(&media).into_iter().filter_map(|n| whole(&n)).find(|d| physical.contains(d));
        }
    }
    None
}

// Network

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NetKind {
    #[default]
    Ethernet,
    WiFi,
    Vpn,
}

#[derive(Clone, Debug, Default)]
pub struct Net {
    pub id: String,
    /// "Wi-Fi", "Ethernet", "USB 10/100/1000 LAN"
    pub name: String,
    pub kind: NetKind,
    pub received: f64,
    pub sent: f64,
    pub total_received: u64,
    pub total_sent: u64,
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: Option<Ipv6Addr>,
    pub link_mbps: f64,
}

/// if_data64 counters and link speed of every interface.
fn interface_counters() -> HashMap<u16, (u64, u64, u64)> {
    const NET_RT_IFLIST2: i32 = 6;
    const RTM_IFINFO2: u8 = 0x12;
    let mut out = HashMap::new();
    let Some(buf) = sys::sysctl_bytes(&mut [libc::CTL_NET, libc::PF_ROUTE, 0, 0, NET_RT_IFLIST2, 0]) else { return out };
    let mut at = 0;
    while at + 4 <= buf.len() {
        let length = sys::read::<u16>(&buf, at) as usize;
        if length == 0 || at + length > buf.len() {
            break;
        }
        // struct if_msghdr2: ifm_index at 12, if_data64 at 32 (baudrate 16, ibytes 64, obytes 72 inside it).
        if buf[at + 3] == RTM_IFINFO2 && length >= 32 + 80 {
            let index = sys::read::<u16>(&buf, at + 12);
            let data = at + 32;
            out.insert(index, (sys::read(&buf, data + 64), sys::read(&buf, data + 72), sys::read(&buf, data + 16)));
        }
        at += length;
    }
    out
}

struct Address {
    index: u16,
    ipv4: Option<Ipv4Addr>,
    ipv6: Option<Ipv6Addr>,
}

/// Interfaces that are up, with their addresses.
fn addresses() -> HashMap<String, Address> {
    let mut map: HashMap<String, Address> = HashMap::new();
    unsafe {
        let mut list = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return map;
        }
        let mut p = list;
        while let Some(ifa) = p.as_ref() {
            p = ifa.ifa_next;
            let flags = ifa.ifa_flags as i32;
            if ifa.ifa_addr.is_null() || flags & libc::IFF_UP == 0 || flags & libc::IFF_LOOPBACK != 0 {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(ifa.ifa_name);
            let index = libc::if_nametoindex(ifa.ifa_name) as u16;
            let entry = map.entry(name.to_string_lossy().into_owned()).or_insert(Address { index, ipv4: None, ipv6: None });
            match (*ifa.ifa_addr).sa_family as i32 {
                libc::AF_INET => {
                    let a = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    entry.ipv4 = Some(Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)));
                }
                libc::AF_INET6 => {
                    let a = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    let ip = Ipv6Addr::from(a.sin6_addr.s6_addr);
                    // Prefer a global address over fe80:: link-local ones.
                    let local = |ip: &Ipv6Addr| ip.segments()[0] & 0xffc0 == 0xfe80;
                    if entry.ipv6.is_none_or(|old| local(&old) && !local(&ip)) {
                        entry.ipv6 = Some(ip);
                    }
                }
                _ => {}
            }
        }
        libc::freeifaddrs(list);
    }
    map
}

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCNetworkInterfaceCopyAll() -> *mut objc2::runtime::AnyObject;
    fn SCNetworkInterfaceGetBSDName(interface: &objc2::runtime::AnyObject) -> Option<&'static NSString>;
    fn SCNetworkInterfaceGetLocalizedDisplayName(interface: &objc2::runtime::AnyObject) -> Option<&'static NSString>;
    fn SCNetworkInterfaceGetInterfaceType(interface: &objc2::runtime::AnyObject) -> Option<&'static NSString>;
}

/// en0 → ("Wi-Fi", is Wi-Fi)
fn interface_names() -> HashMap<String, (String, bool)> {
    let mut map = HashMap::new();
    unsafe {
        let all = objc2::rc::Retained::from_raw(SCNetworkInterfaceCopyAll()).and_then(|a| a.downcast::<objc2_foundation::NSArray>().ok());
        for interface in all.iter().flat_map(|a| a.iter()) {
            if let Some(bsd) = SCNetworkInterfaceGetBSDName(&interface) {
                let name = SCNetworkInterfaceGetLocalizedDisplayName(&interface).map(|n| n.to_string()).unwrap_or_else(|| bsd.to_string());
                let wifi = SCNetworkInterfaceGetInterfaceType(&interface).is_some_and(|t| t.to_string() == "IEEE80211");
                map.insert(bsd.to_string(), (name, wifi));
            }
        }
    }
    map
}

// Graphics

#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub name: String,
    pub cores: u64,
    pub usage: f32,
    pub renderer: f32,
    pub tiler: f32,
    pub memory: u64,
    pub mhz: Option<f32>,
    pub watts: Option<f32>,
}

fn read_gpu(accelerator: &IoEntry) -> Option<Gpu> {
    let stats = accelerator.dict("PerformanceStatistics")?;
    let percent = |key| sys::get_u64(&stats, key).unwrap_or(0).min(100) as f32;
    let text = |key| -> Option<String> {
        let value = accelerator.property(key)?;
        // A string on Apple silicon, raw bytes on Intel Macs.
        match value.downcast::<NSString>() {
            Ok(s) => Some(s.to_string()),
            Err(other) => other.downcast::<NSData>().ok().map(|d| String::from_utf8_lossy(&d.to_vec()).trim_end_matches('\0').to_string()),
        }
    };
    Some(Gpu {
        name: text("model").unwrap_or_else(|| "GPU".into()),
        cores: accelerator.property("gpu-core-count").and_then(|n| n.downcast::<NSNumber>().ok()).map_or(0, |n| n.unsignedLongLongValue()),
        usage: percent("Device Utilization %"),
        renderer: percent("Renderer Utilization %"),
        tiler: percent("Tiler Utilization %"),
        memory: sys::get_u64(&stats, "In use system memory").unwrap_or(0),
        mhz: None,
        watts: None,
    })
}

/// GPU nanoseconds used by each process since it started (Apple silicon).
pub fn gpu_time_by_process() -> HashMap<i32, u64> {
    let mut map = HashMap::new();
    for client in IoEntry::of_class("IOAccelerator").iter().flat_map(IoEntry::children) {
        let Some(creator) = client.property("IOUserClientCreator").and_then(|c| c.downcast::<NSString>().ok()) else { continue };
        // "pid 146, WindowServer"
        let creator = creator.to_string();
        let Some(pid) = creator.strip_prefix("pid ").and_then(|r| r.split(',').next()).and_then(|p| p.parse().ok()) else { continue };
        let Some(usage) = client.property("AppUsage").and_then(|u| u.downcast::<objc2_foundation::NSArray>().ok()) else { continue };
        for queue in usage.iter().filter_map(|q| q.downcast::<objc2_foundation::NSDictionary>().ok()) {
            // SAFETY: registry dictionaries have string keys.
            let queue: objc2::rc::Retained<sys::Dict> = unsafe { objc2::rc::Retained::cast_unchecked(queue) };
            *map.entry(pid).or_insert(0) += sys::get_u64(&queue, "accumulatedGPUTime").unwrap_or(0);
        }
    }
    map
}

// All together

#[derive(Clone, Debug, Default)]
pub struct System {
    pub cpu: Cpu,
    pub memory: Memory,
    pub disks: Vec<Disk>,
    pub nets: Vec<Net>,
    pub gpu: Option<Gpu>,
}

impl System {
    /// Bytes per second over all disks, and the busiest disk's active time.
    pub fn disk_total(&self) -> (f64, f32) {
        (self.disks.iter().map(|d| d.read + d.write).sum(), self.disks.iter().map(|d| d.active).fold(0.0, f32::max))
    }

    /// Bytes per second received and sent over all interfaces. A VPN's traffic also crosses the real one, so it
    /// isn't added again.
    pub fn net_total(&self) -> (f64, f64) {
        self.nets.iter().filter(|n| n.kind != NetKind::Vpn).fold((0.0, 0.0), |(down, up), n| (down + n.received, up + n.sent))
    }
}

/// Keeps the previous readings, because everything the kernel offers is a running total.
pub struct SystemReader {
    at: Instant,
    ticks: Vec<[u32; 4]>,
    swap: (u64, u64),
    disk_facts: HashMap<String, Disk>,
    disk_counters: HashMap<String, DiskCounters>,
    volumes_at: Option<Instant>,
    net_counters: HashMap<String, (u64, u64)>,
    net_names: HashMap<String, (String, bool)>,
    power: Option<PowerReader>,
}

impl SystemReader {
    pub fn new() -> SystemReader {
        let mut reader = SystemReader {
            at: Instant::now(),
            ticks: core_ticks(),
            swap: (0, 0),
            disk_facts: HashMap::new(),
            disk_counters: HashMap::new(),
            volumes_at: None,
            net_counters: HashMap::new(),
            net_names: interface_names(),
            power: PowerReader::new(),
        };
        reader.read();
        reader
    }

    pub fn read(&mut self) -> System {
        let now = Instant::now();
        let seconds = (now - self.at).as_secs_f64().max(0.05);
        self.at = now;
        let power = self.power.as_mut().map(|p| p.read(seconds)).unwrap_or_default();

        let ticks = core_ticks();
        let loads: Vec<(f32, f32)> = self.ticks.iter().zip(&ticks).map(|(a, b)| load(a, b)).collect();
        self.ticks = ticks;
        let average = |f: fn(&(f32, f32)) -> f32| if loads.is_empty() { 0.0 } else { loads.iter().map(f).sum::<f32>() / loads.len() as f32 };
        let cpu = Cpu {
            total: average(|l| l.0),
            kernel: average(|l| l.1),
            cores: loads.iter().map(|l| l.0).collect(),
            cores_kernel: loads.iter().map(|l| l.1).collect(),
            mhz: power.cpu_mhz,
            watts: power.cpu_watts,
            processes: 0,
            threads: 0,
            open_files: sys::sysctl(c"kern.num_files").unwrap_or(0),
            uptime: uptime(),
        };

        let raw = read_memory();
        let mut memory = raw.memory;
        if self.swap != (0, 0) {
            memory.swap_in = raw.swap_ins.saturating_sub(self.swap.0) as f64 / seconds;
            memory.swap_out = raw.swap_outs.saturating_sub(self.swap.1) as f64 / seconds;
        }
        self.swap = (raw.swap_ins, raw.swap_outs);

        let mut gpu = IoEntry::of_class("IOAccelerator").iter().find_map(read_gpu);
        if let Some(gpu) = &mut gpu {
            gpu.mhz = power.gpu_mhz;
            gpu.watts = power.gpu_watts;
        }
        System { cpu, memory, disks: self.read_disks(seconds), nets: self.read_nets(seconds), gpu }
    }

    fn read_disks(&mut self, seconds: f64) -> Vec<Disk> {
        let mut disks = Vec::new();
        for driver in IoEntry::of_class("IOBlockStorageDriver") {
            let Some(stats) = driver.dict("Statistics") else { continue };
            let Some(id) = driver.children().iter().find_map(|c| c.property("BSD Name")?.downcast::<NSString>().ok()) else { continue };
            let id = id.to_string();
            let n = |key| sys::get_u64(&stats, key).unwrap_or(0);
            let new = DiskCounters {
                read: n("Bytes (Read)"),
                written: n("Bytes (Write)"),
                operations: n("Operations (Read)") + n("Operations (Write)"),
                busy_ns: n("Total Time (Read)") + n("Total Time (Write)"),
            };
            let mut disk = self.disk_facts.entry(id.clone()).or_insert_with(|| describe_disk(&driver, &id)).clone();
            if let Some(old) = self.disk_counters.insert(id, new) {
                let operations = new.operations.saturating_sub(old.operations) as f64;
                let busy = new.busy_ns.saturating_sub(old.busy_ns) as f64;
                disk.read = new.read.saturating_sub(old.read) as f64 / seconds;
                disk.write = new.written.saturating_sub(old.written) as f64 / seconds;
                // Requests overlap, so their summed time can exceed the clock.
                disk.active = (busy / (seconds * 1e9) * 100.0).min(100.0) as f32;
                disk.response_ms = if operations > 0.0 { busy / operations / 1e6 } else { 0.0 };
            }
            disk.total_read = new.read;
            disk.total_written = new.written;
            disks.push(disk);
        }
        // Mounts and free space change rarely.
        if self.volumes_at.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) || disks.len() != self.disk_counters.len() {
            self.volumes_at = Some(Instant::now());
            let ids: Vec<String> = disks.iter().map(|d| d.id.clone()).collect();
            self.disk_counters.retain(|id, _| ids.contains(id));
            // The next disk that is plugged in may get the same number.
            self.disk_facts.retain(|id, _| ids.contains(id));
            let mut volumes = volumes_by_disk(&ids);
            for disk in &mut disks {
                disk.volumes = volumes.remove(&disk.id).unwrap_or_default();
                if let Some(facts) = self.disk_facts.get_mut(&disk.id) {
                    facts.volumes = disk.volumes.clone();
                }
            }
        }
        // Mounted disk images look like disks too; without a volume the user can see they're only noise.
        disks.retain(|d| !d.volumes.is_empty() && d.connection != "Virtual Interface");
        disks.sort_by_key(|d| (!d.is_system(), d.id.clone()));
        disks
    }

    fn read_nets(&mut self, seconds: f64) -> Vec<Net> {
        let counters = interface_counters();
        let mut nets = Vec::new();
        for (id, address) in addresses() {
            // Internal helpers (awdl, llw, bridge, anpi…) have no address of their own that matters here.
            let vpn = id.starts_with("utun") || id.starts_with("ppp") || id.starts_with("ipsec");
            if address.ipv4.is_none() || !(id.starts_with("en") || vpn) {
                continue;
            }
            let Some(&(received, sent, baud)) = counters.get(&address.index) else { continue };
            if !vpn && !self.net_names.contains_key(&id) {
                self.net_names = interface_names(); // a new adapter was plugged in
                self.net_names.entry(id.clone()).or_insert_with(|| (id.clone(), false));
            }
            let (name, wifi) = self.net_names.get(&id).cloned().unwrap_or_else(|| (if vpn { "VPN".into() } else { id.clone() }, false));
            let old = self.net_counters.insert(id.clone(), (received, sent));
            let speed = |new: u64, old: Option<u64>| old.map_or(0.0, |old| new.saturating_sub(old) as f64 / seconds);
            nets.push(Net {
                received: speed(received, old.map(|o| o.0)),
                sent: speed(sent, old.map(|o| o.1)),
                total_received: received,
                total_sent: sent,
                kind: if vpn { NetKind::Vpn } else if wifi { NetKind::WiFi } else { NetKind::Ethernet },
                name,
                id,
                ipv4: address.ipv4,
                ipv6: address.ipv6,
                link_mbps: baud as f64 / 1e6,
            });
        }
        nets.sort_by_key(|n| (n.kind == NetKind::Vpn, n.id.clone()));
        nets
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_load_across_a_counter_wrap() {
        let (busy, kernel) = load(&[u32::MAX - 9, 100, 100, 0], &[10, 110, 170, 0]);
        // 20 user + 10 system of 100 ticks
        assert!((busy - 30.0).abs() < 0.01 && (kernel - 10.0).abs() < 0.01, "{busy} {kernel}");
        assert_eq!(load(&[1, 1, 1, 1], &[1, 1, 1, 1]), (0.0, 0.0));
    }

    #[test]
    fn reads_this_mac() {
        let mut reader = SystemReader::new();
        std::thread::sleep(Duration::from_millis(300));
        let s = reader.read();
        assert_eq!(s.cpu.cores.len(), CpuInfo::read().logical as usize);
        assert!((0.0..=100.0).contains(&s.cpu.total) && s.cpu.kernel <= s.cpu.total);
        assert!(s.memory.used() > 0 && s.memory.used() <= s.memory.physical);
        assert!(s.disks.first().is_some_and(|d| d.is_system() && d.capacity > 0), "{:?}", s.disks);
    }
}
