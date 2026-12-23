//! Every running process, with what it uses.
//!
//! The kernel gives full details only for the user's own processes. For the rest (root, WindowServer…)
//! the figures come from `ps`, which macOS lets every user run with the needed rights; what `ps` doesn't
//! know (disk, energy) stays empty instead of being guessed.

use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::core::file_name;
use crate::core::launch::enclosing_app;
use crate::monitor::{sys, system};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum State {
    #[default]
    Running,
    /// Paused with "Suspend" (SIGSTOP).
    Suspended,
    /// Ended, but its parent hasn't noticed yet.
    Zombie,
}

/// What doesn't change while a process runs.
#[derive(Clone, Debug, Default)]
pub struct ProcessInfo {
    /// Executable name, e.g. "Google Chrome Helper (Renderer)".
    pub name: String,
    pub path: PathBuf,
    /// The outermost .app the executable is in.
    pub bundle: Option<PathBuf>,
    pub uid: u32,
    pub user: String,
    pub started: Option<SystemTime>,
    /// Intel code running through Rosetta.
    pub translated: bool,
    /// The app this process works for, as macOS sees it (a browser's helpers, a terminal's commands).
    pub responsible: i32,
}

#[derive(Clone, Debug, Default)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    pub info: Arc<ProcessInfo>,
    /// Share of the whole machine, 0–100.
    pub cpu: f32,
    pub cpu_time: u64,
    pub memory: u64,
    pub read: f64,
    pub write: f64,
    pub received: f64,
    pub sent: f64,
    pub gpu: f32,
    pub watts: f32,
    pub threads: Option<u32>,
    pub nice: i32,
    /// Efficiency mode: macOS keeps it on the slow cores and gives it less disk time.
    pub efficient: bool,
    pub state: State,
    /// False for other users' processes, whose disk use and energy can't be read.
    pub detailed: bool,
    /// What it used since the previous reading.
    pub used: Usage,
}

/// Amounts over some period, for the usage history.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub cpu: u64,
    pub gpu: u64,
    pub disk: u64,
    pub received: u64,
    pub sent: u64,
}

impl Process {
    pub fn disk(&self) -> f64 {
        self.read + self.write
    }

    pub fn network(&self) -> f64 {
        self.received + self.sent
    }

    /// Part of macOS itself rather than something the user installed or started.
    pub fn is_system(&self) -> bool {
        let p = &self.info.path;
        let apple = ["/System/", "/usr/libexec/", "/usr/sbin/", "/sbin/", "/Library/Apple/"].iter().any(|d| p.starts_with(d));
        apple || self.pid == 0 || (self.info.uid < 500 && p.as_os_str().is_empty())
    }
}

/// Running totals from the previous reading.
#[derive(Clone, Copy, Default)]
struct Totals {
    cpu: u64,
    read: u64,
    written: u64,
    received: u64,
    sent: u64,
    gpu: u64,
    energy: u64,
}

struct Known {
    started: (i64, i32),
    info: Arc<ProcessInfo>,
    totals: Totals,
}

/// <sys/resource.h> struct rusage_info_v6; newer than the version in the libc crate.
#[repr(C)]
#[derive(Clone, Copy)]
struct RusageV6 {
    uuid: [u8; 16],
    user_time: u64,
    system_time: u64,
    pkg_idle_wakeups: u64,
    interrupt_wakeups: u64,
    pageins: u64,
    wired_size: u64,
    resident_size: u64,
    phys_footprint: u64,
    start_abstime: u64,
    exit_abstime: u64,
    child: [u64; 6],
    diskio_read: u64,
    diskio_written: u64,
    qos_time: [u64; 7],
    billed_system_time: u64,
    serviced_system_time: u64,
    logical_writes: u64,
    lifetime_max_footprint: u64,
    instructions: u64,
    cycles: u64,
    billed_energy: u64,
    serviced_energy: u64,
    interval_max_footprint: u64,
    runnable_time: u64,
    flags: u64,
    user_ptime: u64,
    system_ptime: u64,
    pinstructions: u64,
    pcycles: u64,
    energy_nj: u64,
    penergy_nj: u64,
    secure_time: u64,
    secure_ptime: u64,
    reserved: [u64; 12],
}

/// The fields used from <sys/sysctl.h> struct kinfo_proc (648 bytes), by offset.
struct Kinfo<'a>(&'a [u8]);

impl Kinfo<'_> {
    const SIZE: usize = 648;
    const TRANSLATED: i32 = 0x0002_0000;

    fn started(&self) -> (i64, i32) {
        (sys::read(self.0, 0), sys::read(self.0, 8))
    }
    fn start_time(&self) -> Option<SystemTime> {
        let (seconds, micros) = self.started();
        (seconds > 0).then(|| UNIX_EPOCH + Duration::new(seconds as u64, micros as u32 * 1000))
    }
    fn flags(&self) -> i32 {
        sys::read(self.0, 32)
    }
    fn state(&self) -> State {
        match self.0[36] {
            4 => State::Suspended,
            5 => State::Zombie,
            _ => State::Running,
        }
    }
    fn pid(&self) -> i32 {
        sys::read(self.0, 40)
    }
    fn nice(&self) -> i32 {
        self.0[242] as i8 as i32
    }
    fn name(&self) -> String {
        CStr::from_bytes_until_nul(&self.0[243..260]).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
    fn uid(&self) -> u32 {
        sys::read(self.0, 420)
    }
    fn parent(&self) -> i32 {
        sys::read(self.0, 560)
    }
}

fn kernel_list() -> Vec<u8> {
    sys::sysctl_bytes(&mut [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL]).unwrap_or_default()
}

/// Whether the pid still belongs to the process started at that time; macOS gives the numbers of ended
/// processes to new ones.
pub fn is_same(pid: i32, started: Option<SystemTime>) -> bool {
    let entry = sys::sysctl_bytes(&mut [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid]).unwrap_or_default();
    entry.len() >= Kinfo::SIZE && Kinfo(&entry).start_time() == started
}

pub fn path_of(pid: i32) -> PathBuf {
    let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n > 0 { PathBuf::from(String::from_utf8_lossy(&buf[..n as usize]).into_owned()) } else { PathBuf::new() }
}

fn responsible_pid(pid: i32) -> i32 {
    static F: OnceLock<Option<unsafe extern "C" fn(i32) -> i32>> = OnceLock::new();
    let f = F.get_or_init(|| sys::symbol(None, c"responsibility_get_pid_responsible_for_pid"));
    let owner = f.map_or(pid, |f| unsafe { f(pid) });
    if owner > 0 { owner } else { pid }
}

pub fn user_name(uid: u32) -> String {
    let entry = unsafe { libc::getpwuid(uid) };
    if entry.is_null() {
        return uid.to_string();
    }
    unsafe { CStr::from_ptr((*entry).pw_name) }.to_string_lossy().into_owned()
}

/// The user's real home folder, whatever `HOME` says.
#[cfg(debug_assertions)]
pub fn home_of(uid: u32) -> PathBuf {
    let entry = unsafe { libc::getpwuid(uid) };
    if entry.is_null() { PathBuf::new() } else { PathBuf::from(unsafe { CStr::from_ptr((*entry).pw_dir) }.to_string_lossy().into_owned()) }
}

/// Kernel times are in Mach units, which aren't nanoseconds on Apple silicon.
fn mach_to_ns(value: u64) -> u64 {
    unsafe extern "C" {
        fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
    }
    static SCALE: OnceLock<(u64, u64)> = OnceLock::new();
    let (numer, denom) = *SCALE.get_or_init(|| {
        let mut t = [0u32; 2];
        unsafe { mach_timebase_info(&mut t) };
        (t[0].max(1) as u64, t[1].max(1) as u64)
    });
    (value as u128 * numer as u128 / denom as u128) as u64
}

struct PsRow {
    memory: u64,
    cpu_time: u64,
}

/// CPU time and memory of processes the kernel won't describe to an ordinary user.
fn ps(pids: &[i32]) -> HashMap<i32, PsRow> {
    if pids.is_empty() {
        return HashMap::new();
    }
    let out = Command::new("/bin/ps").args(["-axo", "pid=,rss=,time="]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    out.map(|o| parse_ps(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

fn parse_ps(text: &str) -> HashMap<i32, PsRow> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?.parse().ok()?;
            let memory = parts.next()?.parse::<u64>().ok()? * 1024;
            Some((pid, PsRow { memory, cpu_time: parse_ps_time(parts.next()?)? }))
        })
        .collect()
}

/// "5:58.65", "1:02:03.50" or "2-01:02:03" → nanoseconds.
fn parse_ps_time(text: &str) -> Option<u64> {
    let (days, rest) = match text.split_once('-') {
        Some((d, rest)) => (d.parse::<f64>().ok()?, rest),
        None => (0.0, text),
    };
    let seconds = rest.split(':').try_fold(0.0, |total, part| Some(total * 60.0 + part.parse::<f64>().ok()?))?;
    Some(((days * 86_400.0 + seconds) * 1e9) as u64)
}

/// Bytes received and sent by each process so far.
fn network() -> HashMap<i32, (u64, u64)> {
    let args = ["-P", "-L", "1", "-n", "-x", "-J", "bytes_in,bytes_out"];
    let out = Command::new("/usr/bin/nettop").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output();
    out.map(|o| parse_nettop(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

/// "Google Chrome H.1234,5120,820,": the name may contain dots and commas, the pid is after the last dot.
fn parse_nettop(text: &str) -> HashMap<i32, (u64, u64)> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.trim_end_matches(',').rsplitn(3, ',');
            let sent = fields.next()?.parse().ok()?;
            let received = fields.next()?.parse().ok()?;
            let pid = fields.next()?.rsplit('.').next()?.parse().ok()?;
            Some((pid, (received, sent)))
        })
        .collect()
}

pub struct ProcessReader {
    known: HashMap<i32, Known>,
    at: Instant,
    logical_cores: f64,
    users: HashMap<u32, String>,
}

impl ProcessReader {
    pub fn new() -> ProcessReader {
        let logical_cores = sys::sysctl::<u32>(c"hw.logicalcpu").unwrap_or(1) as f64;
        ProcessReader { known: HashMap::new(), at: Instant::now(), logical_cores, users: HashMap::new() }
    }

    /// Sorted by pid.
    pub fn read(&mut self) -> Vec<Process> {
        let now = Instant::now();
        let elapsed = (now - self.at).as_secs_f64().max(0.05);
        self.at = now;
        // After a long pause the differences would describe the pause, not the present.
        let fresh = elapsed < 30.0;

        // The slow parts (two short-lived tools and the GPU registry) run side by side.
        let list = kernel_list();
        let rows: Vec<Kinfo> = list.chunks_exact(Kinfo::SIZE).map(Kinfo).collect();
        let me = unsafe { libc::getuid() };
        let foreign: Vec<i32> = rows.iter().filter(|k| k.uid() != me).map(|k| k.pid()).collect();
        let (ps, net, gpu) = std::thread::scope(|s| {
            let ps = s.spawn(|| ps(&foreign));
            let net = s.spawn(network);
            let gpu = system::gpu_time_by_process();
            (ps.join().unwrap_or_default(), net.join().unwrap_or_default(), gpu)
        });

        let mut processes = Vec::with_capacity(rows.len());
        for k in &rows {
            let pid = k.pid();
            let mut p = Process { pid, parent: k.parent(), nice: k.nice(), state: k.state(), ..Default::default() };
            let mut totals = Totals::default();
            if let Some(&(received, sent)) = net.get(&pid) {
                (totals.received, totals.sent) = (received, sent);
            }
            totals.gpu = gpu.get(&pid).copied().unwrap_or(0);

            if let Some(r) = rusage(pid) {
                totals.cpu = mach_to_ns(r.user_time + r.system_time);
                (totals.read, totals.written) = (r.diskio_read, r.diskio_written);
                totals.energy = if r.energy_nj > 0 { r.energy_nj } else { r.billed_energy };
                p.memory = r.phys_footprint;
                p.detailed = true;
                if let Some(t) = task_info(pid) {
                    p.threads = Some(t.pti_threadnum as u32);
                }
                p.efficient = is_efficient(pid);
            } else if let Some(row) = ps.get(&pid) {
                totals.cpu = row.cpu_time;
                p.memory = row.memory;
            }
            p.cpu_time = totals.cpu;

            // The same pid with another start time is a different process.
            let old = self.known.get(&pid).filter(|old| old.started == k.started());
            if let Some(old) = old {
                let o = &old.totals;
                p.used = Usage {
                    cpu: totals.cpu.saturating_sub(o.cpu),
                    gpu: totals.gpu.saturating_sub(o.gpu),
                    disk: totals.read.saturating_sub(o.read) + totals.written.saturating_sub(o.written),
                    received: totals.received.saturating_sub(o.received),
                    sent: totals.sent.saturating_sub(o.sent),
                };
            }
            if let (Some(old), true) = (old, fresh) {
                let rate = |new: u64, old: u64| new.saturating_sub(old) as f64 / elapsed;
                let o = &old.totals;
                p.cpu = (rate(totals.cpu, o.cpu) / 1e9 / self.logical_cores * 100.0).min(100.0) as f32;
                p.read = rate(totals.read, o.read);
                p.write = rate(totals.written, o.written);
                // Closed connections drop out of the network totals, which then shrink; that isn't traffic.
                p.received = rate(totals.received, o.received);
                p.sent = rate(totals.sent, o.sent);
                p.gpu = (rate(totals.gpu, o.gpu) / 1e9 * 100.0).min(100.0) as f32;
                p.watts = (rate(totals.energy, o.energy) / 1e9) as f32;
            }
            let info = match old {
                Some(old) => old.info.clone(),
                None => Arc::new(self.describe(k)),
            };
            p.info = info.clone();
            self.known.insert(pid, Known { started: k.started(), info, totals });
            processes.push(p);
        }
        let alive: HashSet<i32> = processes.iter().map(|p| p.pid).collect();
        self.known.retain(|pid, _| alive.contains(pid));
        processes.sort_unstable_by_key(|p| p.pid);
        processes
    }

    fn describe(&mut self, k: &Kinfo) -> ProcessInfo {
        let (pid, uid) = (k.pid(), k.uid());
        let path = path_of(pid);
        ProcessInfo {
            name: if pid == 0 { "kernel_task".into() } else if path.as_os_str().is_empty() { k.name() } else { file_name(&path) },
            bundle: enclosing_app(&path),
            path,
            uid,
            user: self.users.entry(uid).or_insert_with(|| user_name(uid)).clone(),
            started: k.start_time(),
            translated: k.flags() & Kinfo::TRANSLATED != 0,
            responsible: responsible_pid(pid),
        }
    }
}

fn rusage(pid: i32) -> Option<RusageV6> {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut RusageV6) -> i32;
    }
    let mut r = std::mem::MaybeUninit::<RusageV6>::zeroed();
    // SAFETY: flavor 6 fills exactly this structure, which was zeroed.
    unsafe { (proc_pid_rusage(pid, 6, r.as_mut_ptr()) == 0).then(|| r.assume_init()) }
}

fn pid_info<T: Copy>(pid: i32, flavor: i32) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::zeroed();
    let size = size_of::<T>() as i32;
    // SAFETY: only plain C structures of the size that belongs to the flavor are read here.
    unsafe { (libc::proc_pidinfo(pid, flavor, 0, value.as_mut_ptr().cast(), size) == size).then(|| value.assume_init()) }
}

fn task_info(pid: i32) -> Option<libc::proc_taskinfo> {
    pid_info(pid, libc::PROC_PIDTASKINFO)
}

/// Whether someone (not the process itself) put it in efficiency mode.
fn is_efficient(pid: i32) -> bool {
    const PROC_FLAG_EXT_DARWINBG: u32 = 0x10000;
    pid_info::<libc::proc_bsdinfo>(pid, libc::PROC_PIDTBSDINFO).is_some_and(|b| b.pbi_flags & PROC_FLAG_EXT_DARWINBG != 0)
}

/// Total threads on the Mac: the kernel only tells per process, and only for the user's own ones.
pub fn thread_count(processes: &[Process]) -> u32 {
    processes.iter().filter_map(|p| p.threads).sum()
}

/// The full command line, read when it's needed.
pub fn command_line(pid: i32) -> String {
    let out = crate::core::shell::run("/bin/ps", &["-ww", "-o", "command=", "-p", &pid.to_string()]);
    out.text.trim().to_string()
}

/// Every process' command line at once, for the Details page.
pub fn command_lines() -> HashMap<i32, String> {
    let out = Command::new("/bin/ps").args(["-axww", "-o", "pid=,command="]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    text.lines().filter_map(|l| l.trim_start().split_once(' ')).filter_map(|(pid, c)| Some((pid.parse().ok()?, c.trim().to_string()))).collect()
}

/// Everything started by a process, directly or through its children.
pub fn descendants(processes: &[Process], root: i32) -> Vec<i32> {
    let mut found = vec![root];
    let mut i = 0;
    while i < found.len() {
        let parent = found[i];
        found.extend(processes.iter().filter(|p| p.parent == parent && p.pid != parent).map(|p| p.pid));
        i += 1;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structure_sizes_match_the_system_headers() {
        // sizeof(struct rusage_info_v6) in the macOS 14 SDK.
        assert_eq!(size_of::<RusageV6>(), 464);
    }

    #[test]
    fn parses_tool_output() {
        assert_eq!(parse_ps_time("5:58.65"), Some(358_650_000_000));
        assert_eq!(parse_ps_time("1:02:03.50"), Some(3_723_500_000_000));
        assert_eq!(parse_ps_time("2-01:00:00"), Some(176_400_000_000_000));
        let rows = parse_ps("    1  13024   5:58.65\n  146 56480 129:54.47\nbad line\n");
        assert_eq!(rows[&1].memory, 13024 * 1024);
        assert_eq!(rows[&146].cpu_time, 7_794_470_000_000);
        let net = parse_nettop(",bytes_in,bytes_out,\nGoogle Chrome H.1234,5120,820,\ncom.foo, bar.77,1,2,\n");
        assert_eq!(net[&1234], (5120, 820));
        assert_eq!(net[&77], (1, 2));
        assert_eq!(net.len(), 2);
    }

    /// Checks the hand-written kernel offsets against `ps`, and the CPU figure against a known load.
    #[test]
    fn describes_a_real_process() {
        let mut child = Command::new("/bin/zsh").args(["-c", "while :; do :; done"]).spawn().unwrap();
        let mut reader = ProcessReader::new();
        reader.read();
        std::thread::sleep(Duration::from_millis(700));
        let list = reader.read();
        let pid = child.id() as i32;
        let p = list.iter().find(|p| p.pid == pid).cloned();
        let me = list.iter().find(|p| p.pid == std::process::id() as i32).cloned();
        let ps = crate::core::shell::run("/bin/ps", &["-o", "ppid=,uid=,nice=,ucomm=", "-p", &pid.to_string()]).text;
        child.kill().unwrap();
        child.wait().unwrap();

        let (p, me) = (p.unwrap(), me.unwrap());
        let expected: Vec<&str> = ps.split_whitespace().collect();
        assert_eq!([p.parent.to_string(), p.info.uid.to_string(), p.nice.to_string(), p.info.name.clone()], expected[..4]);
        assert_eq!(p.info.path, PathBuf::from("/bin/zsh"));
        assert!(p.detailed && p.memory > 0 && p.threads == Some(1));
        assert!(p.info.started.is_some_and(|s| s.elapsed().unwrap() < Duration::from_secs(30)));
        // A busy loop uses about one core; a loaded Mac may give it less.
        let cores = p.cpu as f64 / 100.0 * reader.logical_cores;
        assert!((0.2..=1.15).contains(&cores), "{cores} cores");
        assert!(descendants(&list, me.pid).contains(&pid));
        assert!(list.iter().any(|p| p.pid == 1 && p.info.name == "launchd" && p.memory > 0 && !p.detailed));
    }
}
