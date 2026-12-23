//! What the screens show: the latest measurements with their recent past, and the results of storage scans.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSString, NSURL};

use crate::core::apps::{InstalledApp, Leftover};
use crate::core::caches::{Entry, Safety};
use crate::core::disk_usage::Volume;
use crate::core::projects::{self, Artifact};
use crate::core::{apps, caches, cleaner, tilde};
use crate::i18n::l;
use crate::monitor::groups::{self, Group, RunningApp};
use crate::monitor::history::History;
use crate::monitor::processes::Process;
use crate::monitor::system::{CpuInfo, System};
use crate::monitor::{Sample, Speed, sys};
use crate::ui::actions::Target;
use crate::ui::app::{App, app, background};
use crate::ui::window::PageId;
use crate::{fmt, settings, t};

// Live figures

/// One reading, kept for the graphs.
struct Moment {
    at: Instant,
    system: Arc<System>,
}

#[derive(Default)]
pub struct Timeline(VecDeque<Moment>);

impl Timeline {
    fn push(&mut self, system: Arc<System>) {
        let now = Instant::now();
        while self.0.front().is_some_and(|m| (now - m.at).as_secs_f64() > 250.0) {
            self.0.pop_front();
        }
        self.0.push_back(Moment { at: now, system });
    }

    /// (seconds ago, value) of the last `span` seconds, counted from the newest reading.
    pub fn points(&self, span: f64, value: impl Fn(&System) -> f64) -> Vec<(f64, f64)> {
        let Some(newest) = self.0.back().map(|m| m.at) else { return Vec::new() };
        let mut points: Vec<(f64, f64)> = Vec::new();
        for m in self.0.iter().rev() {
            let age = (newest - m.at).as_secs_f64();
            points.push((age, value(&m.system)));
            // One point beyond the edge, so the line reaches it.
            if age > span {
                break;
            }
        }
        points.reverse();
        points
    }

    /// Seconds the readings have been running, to move the grid along with them.
    pub fn phase(&self) -> f64 {
        thread_local!(static START: Instant = Instant::now());
        self.0.back().map_or(0.0, |m| START.with(|s| m.at.saturating_duration_since(*s)).as_secs_f64())
    }
}

/// Seconds a graph covers at each update speed; 60 at the normal one, like Task Manager.
pub fn graph_span(speed: Speed) -> f64 {
    match speed {
        Speed::High => 30.0,
        Speed::Normal | Speed::Paused => 60.0,
        Speed::Low => 240.0,
    }
}

pub struct Live {
    pub system: Arc<System>,
    pub processes: Arc<Vec<Process>>,
    pub groups: Vec<Group>,
    pub timeline: Timeline,
    pub cpu: CpuInfo,
    pub history: History,
}

impl Live {
    pub fn new() -> Live {
        Live {
            system: Arc::default(),
            processes: Arc::default(),
            groups: Vec::new(),
            timeline: Timeline::default(),
            cpu: CpuInfo::read(),
            history: History::load(),
        }
    }

    pub fn accept(&mut self, sample: Sample) {
        if let Some(processes) = sample.processes {
            self.history.add(&processes);
            self.groups = groups::build(&processes, &running_apps());
            self.processes = processes;
        }
        let mut system = sample.system;
        if system.cpu.processes == 0 {
            // This round didn't count them; keep showing the last count.
            let old = &self.system.cpu;
            let cpu = &mut Arc::make_mut(&mut system).cpu;
            (cpu.processes, cpu.threads) = (old.processes, old.threads);
        }
        self.timeline.push(system.clone());
        self.system = system;
    }

    pub fn process(&self, pid: i32) -> Option<&Process> {
        self.processes.binary_search_by_key(&pid, |p| p.pid).ok().map(|i| &self.processes[i])
    }

    pub fn group(&self, leader: i32) -> Option<&Group> {
        self.groups.binary_search_by_key(&leader, |g| g.leader).ok().map(|i| &self.groups[i])
    }
}

/// Apps with windows, and whether they're answering.
fn running_apps() -> HashMap<i32, RunningApp> {
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    apps.iter()
        .filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular && !a.isTerminated())
        .map(|a| {
            let app = RunningApp {
                name: a.localizedName().map(|n| n.to_string()).unwrap_or_default(),
                path: a.bundleURL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string())),
                not_responding: is_unresponsive(a.processIdentifier()),
            };
            (a.processIdentifier(), app)
        })
        .collect()
}

pub fn running_app(pid: i32) -> Option<Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
}

/// The window server's own opinion, the one behind the spinning cursor.
fn is_unresponsive(pid: i32) -> bool {
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn GetProcessForPID(pid: i32, psn: *mut [u32; 2]) -> i32;
    }
    type MainConnection = unsafe extern "C" fn() -> i32;
    type IsUnresponsive = unsafe extern "C" fn(i32, *const [u32; 2]) -> bool;
    thread_local! {
        static API: Option<(MainConnection, IsUnresponsive)> = {
            let library = Some(c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight");
            sys::symbol(library, c"SLSMainConnectionID").zip(sys::symbol(library, c"SLSEventIsAppUnresponsive"))
        };
    }
    let mut psn = [0; 2];
    // SAFETY: the functions have these types; the serial number is filled in first.
    API.with(|api| api.is_some_and(|(main, check)| unsafe { GetProcessForPID(pid, &mut psn) == 0 && check(main(), &psn) }))
}

// Storage

/// Outcome of an action, shown at the bottom of the window. Failures stay until dismissed.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    pub failed: bool,
    /// An app that didn't quit when asked. The notice offers to force it, and goes when it's gone.
    pub still_open: Option<Target>,
}

impl Notice {
    pub fn done(text: String) -> Notice {
        Notice { text, failed: false, still_open: None }
    }

    pub fn failed(text: String) -> Notice {
        Notice { text, failed: true, still_open: None }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Progress {
    #[default]
    NotStarted,
    /// First scan: nothing to show yet.
    Scanning,
    Done,
    /// Showing the previous results while a new scan runs.
    Rescanning,
}

impl Progress {
    pub fn is_running(self) -> bool {
        matches!(self, Progress::Scanning | Progress::Rescanning)
    }

    pub fn has_results(self) -> bool {
        matches!(self, Progress::Done | Progress::Rescanning)
    }

    fn started(self) -> Progress {
        if self.has_results() { Progress::Rescanning } else { Progress::Scanning }
    }
}

#[derive(Default)]
pub struct CacheState {
    pub progress: Progress,
    pub entries: Vec<Entry>,
    pub selected: HashSet<&'static str>,
    pub cleaning: bool,
    /// Something was cleaned while a scan was running, so what that one measured is out of date.
    again: bool,
}

impl CacheState {
    pub fn total(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }

    fn safe_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.item.safety == Safety::Safe)
    }

    pub fn safe(&self) -> u64 {
        self.safe_entries().map(|e| e.size).sum()
    }

    /// Only what's on the startup disk, as the next one.
    pub fn total_at_home(&self) -> u64 {
        self.entries.iter().map(|e| e.at_home).sum()
    }

    pub fn safe_at_home(&self) -> u64 {
        self.safe_entries().map(|e| e.at_home).sum()
    }

    pub fn chosen(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| self.selected.contains(e.item.id))
    }

    /// Selects the safe ones, or of those just the ones that take space on the startup disk.
    pub fn select_safe(&mut self, only_at_home: bool) {
        self.selected = self.safe_entries().filter(|e| !only_at_home || e.at_home > 0).map(|e| e.item.id).collect();
    }
}

pub struct ProjectState {
    pub progress: Progress,
    /// When the last scan finished.
    scanned: SystemTime,
    pub roots: Vec<PathBuf>,
    /// Folders picked by hand; macOS lets the app read those without further questions.
    pub picked: Vec<PathBuf>,
    pub artifacts: Vec<Artifact>,
    pub selected: HashSet<PathBuf>,
    pub stale_days: i64,
    pub cleaning: bool,
}

impl ProjectState {
    pub fn total(&self) -> u64 {
        self.artifacts.iter().map(|a| a.size).sum()
    }

    /// Only what's on the startup disk.
    pub fn total_at_home(&self) -> u64 {
        self.artifacts.iter().filter(|a| a.on_home_volume).map(|a| a.size).sum()
    }

    pub fn stale(&self, days: i64) -> impl Iterator<Item = &Artifact> {
        self.artifacts.iter().filter(move |a| a.is_stale(days) && a.kind.safety() == Safety::Safe)
    }

    pub fn stale_at_home(&self, days: i64) -> u64 {
        self.stale(days).filter(|a| a.on_home_volume).map(|a| a.size).sum()
    }

    pub fn chosen(&self) -> impl Iterator<Item = &Artifact> {
        self.artifacts.iter().filter(|a| self.selected.contains(&a.path))
    }
}

#[derive(Default)]
pub struct AppsState {
    pub progress: Progress,
    pub apps: Vec<InstalledApp>,
    pub leftovers: HashMap<PathBuf, Vec<Leftover>>,
    pub searching: HashSet<PathBuf>,
    pub uninstalling: Option<PathBuf>,
}

impl AppsState {
    pub fn total(&self) -> u64 {
        self.apps.iter().map(|a| a.size).sum()
    }

    pub fn find(&self, path: &Path) -> Option<&InstalledApp> {
        self.apps.iter().find(|a| a.path == path)
    }

    /// Apps Spotlight last saw opened long ago; ones that are open now are in use by definition.
    pub fn unused(&self) -> Vec<&InstalledApp> {
        let open = open_apps();
        self.apps.iter().filter(|a| a.is_unused() && !open.contains(&a.path)).collect()
    }
}

/// Bundles of every open app, including menu bar apps.
pub fn open_apps() -> HashSet<PathBuf> {
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    apps.iter().filter_map(|a| a.bundleURL()?.path()).map(|p| PathBuf::from(p.to_string())).collect()
}

pub struct Storage {
    pub volume: RefCell<Volume>,
    pub caches: RefCell<CacheState>,
    pub projects: RefCell<ProjectState>,
    pub apps: RefCell<AppsState>,
}

impl Storage {
    pub fn new() -> Storage {
        let projects = ProjectState {
            progress: Progress::NotStarted,
            scanned: SystemTime::UNIX_EPOCH,
            roots: projects::roots(),
            picked: Vec::new(),
            artifacts: Vec::new(),
            selected: HashSet::new(),
            stale_days: settings::int(settings::STALE_DAYS, 30),
            cleaning: false,
        };
        Storage { volume: RefCell::new(Volume::home()), caches: RefCell::default(), projects: RefCell::new(projects), apps: RefCell::default() }
    }

    pub fn refresh_volume(&self) {
        self.volume.replace(Volume::home());
    }

    /// What one click can get back on the startup disk without losing anything: safe caches and stale project
    /// folders.
    pub fn reclaimable(&self) -> u64 {
        self.caches.borrow().safe_at_home() + self.projects.borrow().stale_at_home(30)
    }

    pub fn is_scanning(&self) -> bool {
        self.caches.borrow().progress.is_running() || self.projects.borrow().progress.is_running() || self.apps.borrow().progress.is_running()
    }

    /// Scans what hasn't been scanned yet. Runs when a storage screen is first opened, not at launch, so
    /// opening the app to look at a busy Mac doesn't make it busier.
    pub fn ensure_scanned(&self, page: PageId) {
        if self.caches.borrow().progress == Progress::NotStarted {
            self.scan_caches();
        }
        let outdated = {
            let s = self.projects.borrow();
            // The project that was old this morning may be the one being worked on now.
            let hours_old = s.scanned.elapsed().is_ok_and(|age| age > Duration::from_secs(600));
            s.progress == Progress::NotStarted || (page == PageId::Projects && hours_old && !s.cleaning)
        };
        if outdated {
            self.scan_projects();
        }
        if self.apps.borrow().progress == Progress::NotStarted {
            self.scan_apps();
        }
    }

    pub fn scan_all(&self) {
        self.scan_caches();
        self.scan_projects();
        self.scan_apps();
    }

    pub fn scan_caches(&self) {
        {
            let mut s = self.caches.borrow_mut();
            if s.progress.is_running() {
                return;
            }
            s.progress = s.progress.started();
        }
        background(caches::scan, |app, entries| {
            let again = {
                let mut s = app.storage.caches.borrow_mut();
                s.selected.retain(|id| entries.iter().any(|e| e.item.id == *id));
                s.entries = entries;
                s.progress = Progress::Done;
                std::mem::take(&mut s.again)
            };
            app.storage.refresh_volume();
            app.data_changed();
            if again {
                app.storage.scan_caches();
            }
        });
        app().data_changed();
    }

    pub fn scan_projects(&self) {
        let (roots, picked) = {
            let mut s = self.projects.borrow_mut();
            if s.progress.is_running() {
                return;
            }
            s.progress = s.progress.started();
            (s.roots.clone(), s.picked.clone())
        };
        let full = app().full_access;
        background(move || projects::scan(&roots, full, &picked), |app, artifacts| {
            {
                let mut s = app.storage.projects.borrow_mut();
                s.selected.retain(|p| artifacts.iter().any(|a| a.path == *p));
                s.artifacts = artifacts;
                s.progress = Progress::Done;
                s.scanned = SystemTime::now();
            }
            app.data_changed();
        });
        app().data_changed();
    }

    pub fn scan_apps(&self) {
        {
            let mut s = self.apps.borrow_mut();
            if s.progress.is_running() {
                return;
            }
            s.progress = s.progress.started();
        }
        background(apps::scan, |app, list| {
            {
                let mut s = app.storage.apps.borrow_mut();
                s.leftovers.clear();
                s.apps = list;
                s.progress = Progress::Done;
            }
            app.data_changed();
        });
        app().data_changed();
    }

    /// Looks for an app's leftovers, unless that has been done or is under way.
    pub fn load_leftovers(&self, path: &Path) {
        let (installed, others) = {
            let mut s = self.apps.borrow_mut();
            if s.leftovers.contains_key(path) || s.searching.contains(path) {
                return;
            }
            let Some(installed) = s.find(path).cloned() else { return };
            s.searching.insert(path.to_path_buf());
            (installed, s.apps.iter().filter(|a| a.path != path).cloned().collect::<Vec<_>>())
        };
        let full = app().full_access;
        background(move || (apps::leftovers(&installed, &others, full), installed.path), |app, (list, path)| {
            {
                let mut s = app.storage.apps.borrow_mut();
                s.searching.remove(&path);
                s.leftovers.insert(path, list);
            }
            app.data_changed();
        });
    }

    pub fn clean_caches(&self, to_trash: bool) {
        let targets: Vec<Entry> = self.caches.borrow().chosen().cloned().collect();
        if targets.is_empty() {
            return;
        }
        self.caches.borrow_mut().cleaning = true;
        let size_of = |trashed: bool| {
            // What a command deletes doesn't go to the Trash.
            let some = targets.iter().filter(|e| (to_trash && e.item.command.is_none()) == trashed);
            fmt::file_size(some.map(|e| e.size).sum())
        };
        let (trashed, deleted) = (size_of(true), size_of(false));
        let any_deleted = !to_trash || targets.iter().any(|e| e.item.command.is_some());
        background(
            move || targets.iter().flat_map(|e| cleaner::clean(e.item, &e.paths, to_trash)).collect::<Vec<_>>(),
            move |app, failures| {
                {
                    let mut s = app.storage.caches.borrow_mut();
                    s.cleaning = false;
                    s.selected.clear();
                    s.again = s.progress.is_running();
                }
                app.notify(if failures.is_empty() {
                    let in_trash = t!("{trashed} Çöp Kutusu'na taşındı. Alan, Çöp Kutusu boşaltılınca açılır.", "{trashed} moved to the Trash. The space is freed when you empty it.");
                    let gone = t!("{deleted} temizlendi.", "{deleted} cleaned.");
                    Notice::done(match (to_trash, any_deleted) {
                        (false, _) => gone,
                        (true, false) => in_trash,
                        (true, true) => format!("{gone} {in_trash}"),
                    })
                } else {
                    failure(l("Bazı öğeler temizlenemedi:", "Some items couldn't be cleaned:"), &failures)
                });
                app.storage.scan_caches();
            },
        );
        app().data_changed();
    }

    pub fn clean_projects(&self, to_trash: bool) {
        let (targets, days): (Vec<Artifact>, i64) = {
            let s = self.projects.borrow();
            (s.chosen().cloned().collect(), s.stale_days)
        };
        if targets.is_empty() {
            return;
        }
        self.projects.borrow_mut().cleaning = true;
        background(
            move || {
                let (unchanged, changed): (Vec<&Artifact>, Vec<&Artifact>) = targets.iter().partition(|a| a.still_holds(days));
                let paths: Vec<PathBuf> = unchanged.iter().map(|a| a.path.clone()).collect();
                let mut failures = cleaner::remove(&paths, to_trash);
                let why = l("taramadan beri değişti, dokunulmadı", "changed since the scan, left alone");
                failures.extend(changed.iter().map(|a| format!("{}: {why}", tilde(&a.path))));
                let outdated = !changed.is_empty();
                let gone: Vec<Artifact> = targets.into_iter().filter(|a| !a.path.exists()).collect();
                (gone, failures, outdated)
            },
            move |app, (gone, failures, outdated)| {
                {
                    let mut s = app.storage.projects.borrow_mut();
                    s.artifacts.retain(|a| !gone.iter().any(|g| g.path == a.path));
                    s.selected.clear();
                    s.cleaning = false;
                }
                let size = fmt::file_size(gone.iter().map(|a| a.size).sum());
                let folders = fmt::items(gone.len(), "klasör", "folder", "folders");
                app.notify(if failures.is_empty() {
                    Notice::done(if to_trash {
                        t!("{folders} ({size}) Çöp Kutusu'na taşındı.", "{folders} ({size}) moved to the Trash.")
                    } else {
                        t!("{folders} silindi, {size} açıldı.", "{folders} deleted, {size} freed.")
                    })
                } else {
                    failure(l("Bazı klasörler silinmedi:", "Some folders weren't deleted:"), &failures)
                });
                app.storage.refresh_volume();
                if outdated {
                    app.storage.scan_projects();
                }
                app.data_changed();
            },
        );
        app().data_changed();
    }
}

/// How long an app gets to save and quit before the uninstall is called off.
const QUIT_TIME: Duration = Duration::from_secs(20);

impl Storage {
    /// Quits the app the normal way, moves it to the Trash like Finder does (macOS asks for a password when the
    /// app belongs to another user), then removes the chosen leftovers.
    pub fn uninstall(&self, target: InstalledApp, leftovers: Vec<Leftover>, to_trash: bool) {
        if self.apps.borrow().uninstalling.is_some() {
            return;
        }
        self.apps.borrow_mut().uninstalling = Some(target.path.clone());
        let mut open = Vec::new();
        for running in NSWorkspace::sharedWorkspace().runningApplications().iter() {
            if running.bundleURL().and_then(|u| u.path()).is_some_and(|p| Path::new(&p.to_string()) == target.path) {
                running.terminate();
                open.push(running.processIdentifier());
            }
        }
        background(
            move || {
                let asked = Instant::now();
                // SAFETY: signal 0 only asks whether the process exists.
                while open.iter().any(|&pid| unsafe { libc::kill(pid, 0) } == 0) && asked.elapsed() < QUIT_TIME {
                    std::thread::sleep(Duration::from_millis(200));
                }
                (open.iter().all(|&pid| unsafe { libc::kill(pid, 0) } != 0), target, leftovers)
            },
            move |app, (quit, target, leftovers)| {
                if quit {
                    recycle(target, leftovers, to_trash);
                    return;
                }
                app.storage.apps.borrow_mut().uninstalling = None;
                let name = target.name;
                app.notify(Notice::failed(t!("{name} kapanmadı, bu yüzden kaldırılmadı. Uygulamayı kaydedip kapat, sonra yeniden dene.",
                                             "{name} didn't quit, so it wasn't uninstalled. Save your work and quit it, then try again.")));
                app.data_changed();
            },
        );
        app().data_changed();
    }
}

fn recycle(target: InstalledApp, leftovers: Vec<Leftover>, to_trash: bool) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&target.path.to_string_lossy()));
    let job = RefCell::new(Some((target, leftovers)));
    let done = RcBlock::new(move |_: NonNull<NSDictionary<NSURL, NSURL>>, error: *mut NSError| {
        let Some((target, leftovers)) = job.take() else { return };
        // SAFETY: AppKit passes an error or null.
        let error = unsafe { error.as_ref() }.map(|e| format!("{}: {}", target.name, e.localizedDescription()));
        background(
            move || {
                let paths: Vec<PathBuf> = leftovers.iter().map(|l| l.path.clone()).collect();
                // The app is still there, so its files stay too.
                let failures = error.map_or_else(|| cleaner::remove(&paths, to_trash), |e| vec![e]);
                (failures, target, leftovers)
            },
            move |app, (failures, target, leftovers)| finish_uninstall(app, &failures, target, &leftovers, to_trash),
        );
    });
    NSWorkspace::sharedWorkspace().recycleURLs_completionHandler(&NSArray::from_retained_slice(&[url]), Some(&done));
}

fn finish_uninstall(app: &App, failures: &[String], target: InstalledApp, leftovers: &[Leftover], to_trash: bool) {
    let gone = !target.path.exists();
    {
        let mut s = app.storage.apps.borrow_mut();
        s.uninstalling = None;
        // Other apps' too: what this one shared with them may be theirs alone now.
        s.leftovers.clear();
        if gone {
            s.apps.retain(|a| a.path != target.path);
        }
    }
    let size = fmt::file_size(target.size + leftovers.iter().map(|l| l.size).sum::<u64>());
    let name = target.name;
    app.notify(if !failures.is_empty() {
        failure(l("Kaldırma tamamlanamadı:", "Uninstall didn't finish:"), failures)
    } else if to_trash || leftovers.is_empty() {
        Notice::done(t!("{name} kaldırıldı ({size}). Çöp Kutusu'nda; alan, Çöp Kutusu boşaltılınca açılır.",
                        "{name} was uninstalled ({size}). It's in the Trash; the space is freed when you empty the Trash."))
    } else {
        Notice::done(t!("{name} kaldırıldı ({size}). Uygulama Çöp Kutusu'nda, kalıntı dosyalar silindi.",
                        "{name} was uninstalled ({size}). The app is in the Trash; its leftover files were deleted."))
    });
    app.storage.refresh_volume();
    app.data_changed();
}

pub fn failure(title: &str, lines: &[String]) -> Notice {
    let shown = lines.iter().take(4).cloned().collect::<Vec<_>>().join("\n");
    let more = match lines.len().saturating_sub(4) {
        0 => String::new(),
        n => t!("\n…ve {n} tane daha", "\n…and {n} more"),
    };
    Notice::failed(format!("{title}\n{shown}{more}"))
}
