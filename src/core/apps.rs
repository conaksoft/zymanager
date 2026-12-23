//! Installed apps, the files they leave in ~/Library, and uninstalling.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSDate, NSDictionary, NSString, NSURL};

use crate::core::{disk_usage, home};
use crate::i18n::l;

/// Apps not opened for this long are flagged as uninstall candidates.
pub const UNUSED_DAYS: u64 = 90;

#[derive(Clone, Debug, Default)]
pub struct InstalledApp {
    pub path: PathBuf,
    pub name: String,
    pub bundle_id: Option<String>,
    pub version: Option<String>,
    pub app_store: bool,
    pub last_used: Option<SystemTime>,
    /// Other names the app may use for its folders: bundle name and executable (VS Code is "Code").
    aliases: Vec<String>,
    pub size: u64,
}

impl InstalledApp {
    pub fn is_unused(&self) -> bool {
        self.last_used.is_some_and(|d| d.elapsed().is_ok_and(|e| e > Duration::from_secs(UNUSED_DAYS * 86_400)))
    }

    pub fn id(&self) -> Option<String> {
        self.bundle_id.as_ref().map(|id| id.to_lowercase()).filter(|id| !id.is_empty())
    }

    /// Folders in Application Support and the like that may be this app's, judging by its names: "blender",
    /// "code" (VS Code), and "google/chrome" for com.google.Chrome.
    fn folder_names(&self) -> HashSet<String> {
        let mut names: HashSet<String> = std::iter::once(&self.name).chain(&self.aliases).map(|n| n.to_lowercase()).collect();
        names.retain(|n| n.chars().count() >= 3 && !SHARED_NAMES.contains(&n.as_str()));
        // Longer ids don't fit: com.google.Chrome.canary keeps its files in "Google/Chrome Canary".
        if let Some([_, vendor, product]) = self.id().as_ref().map(|id| id.split('.').collect::<Vec<_>>()).as_deref() {
            names.insert(format!("{vendor}/{product}"));
        }
        names
    }
}

/// What the main program is called in many apps made with the same tool, so it says nothing about whose folder
/// it is.
const SHARED_NAMES: [&str; 14] = ["electron", "nwjs", "java", "javaapplicationstub", "python", "applet", "droplet", "launcher", "helper",
    "application", "app", "main", "run", "start"];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum LeftoverKind {
    AppData,
    Cache,
    Container,
    GroupContainer,
    Preferences,
    SavedState,
    HttpStorage,
    WebData,
    Cookies,
    Logs,
    LaunchAgent,
    Scripts,
}

impl LeftoverKind {
    pub fn title(self) -> &'static str {
        match self {
            LeftoverKind::AppData => l("Uygulama verisi", "App data"),
            LeftoverKind::Cache => l("Önbellek", "Cache"),
            LeftoverKind::Container => l("Sandbox kapsayıcısı", "Sandbox container"),
            LeftoverKind::GroupContainer => l("Paylaşılan kapsayıcı", "Shared container"),
            LeftoverKind::Preferences => l("Ayarlar", "Preferences"),
            LeftoverKind::SavedState => l("Pencere durumu", "Window state"),
            LeftoverKind::HttpStorage => l("Ağ verisi", "Network data"),
            LeftoverKind::WebData => l("Web verisi", "Web data"),
            LeftoverKind::Cookies => l("Çerezler", "Cookies"),
            LeftoverKind::Logs => l("Loglar", "Logs"),
            LeftoverKind::LaunchAgent => l("Başlangıç öğesi", "Launch agent"),
            LeftoverKind::Scripts => l("Betikler", "Scripts"),
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            LeftoverKind::AppData => "person.text.rectangle",
            LeftoverKind::Cache => "archivebox",
            LeftoverKind::Container | LeftoverKind::GroupContainer => "shippingbox",
            LeftoverKind::Preferences => "gearshape",
            LeftoverKind::SavedState => "macwindow",
            LeftoverKind::HttpStorage | LeftoverKind::WebData | LeftoverKind::Cookies => "network",
            LeftoverKind::Logs => "doc.text",
            LeftoverKind::LaunchAgent => "power",
            LeftoverKind::Scripts => "doc",
        }
    }

    /// Settings, profiles and sessions live here (e.g. Chrome profiles); they're gone if the app is reinstalled later.
    pub fn is_user_data(self) -> bool {
        matches!(self, LeftoverKind::AppData | LeftoverKind::Container | LeftoverKind::GroupContainer)
    }
}

/// A file or folder an app left in ~/Library (settings, caches, containers, saved state…).
#[derive(Clone, Debug)]
pub struct Leftover {
    pub path: PathBuf,
    pub kind: LeftoverKind,
    /// Matched only by app name, not bundle id: worth a second look before deleting.
    pub by_name: bool,
    pub size: u64,
}

/// Reads a property list (XML or binary) whose top level is a dictionary.
pub fn read_plist(path: &Path) -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    unsafe { NSDictionary::<NSString, AnyObject>::dictionaryWithContentsOfURL_error(&url) }.ok()
}

pub fn plist_string(dict: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<String> {
    dict.objectForKey(&NSString::from_str(key))?.downcast::<NSString>().ok().map(|s| s.to_string())
}

pub fn plist_strings(dict: &NSDictionary<NSString, AnyObject>, key: &str) -> Vec<String> {
    let Some(array) = dict.objectForKey(&NSString::from_str(key)).and_then(|a| a.downcast::<NSArray>().ok()) else {
        return Vec::new();
    };
    array.iter().filter_map(|o| o.downcast::<NSString>().ok()).map(|s| s.to_string()).collect()
}

fn app_bundles() -> Vec<PathBuf> {
    let mut bundles = Vec::new();
    for root in [PathBuf::from("/Applications"), home().join("Applications")] {
        for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "app") {
                bundles.push(path);
            } else if entry.file_type().is_ok_and(|t| t.is_dir()) {
                // One folder deeper, e.g. /Applications/Utilities.
                let inner = std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path());
                bundles.extend(inner.filter(|p| p.extension().is_some_and(|e| e == "app")));
            }
        }
    }
    bundles
}

/// Third-party apps, biggest first. Apple's own apps and ZyManager itself are left out.
pub fn scan() -> Vec<InstalledApp> {
    let mut apps: Vec<InstalledApp> = autoreleasepool(|_| app_bundles().into_iter().filter_map(read_app).collect());
    let sizes = disk_usage::measure(&apps.iter().map(|a| a.path.clone()).collect::<Vec<_>>());
    for (app, size) in apps.iter_mut().zip(sizes) {
        app.size = size;
    }
    apps.sort_by(|a, b| b.size.cmp(&a.size));
    apps
}

fn read_app(path: PathBuf) -> Option<InstalledApp> {
    let info = read_plist(&path.join("Contents/Info.plist"));
    let get = |key: &str| info.as_ref().and_then(|i| plist_string(i, key));
    let bundle_id = get("CFBundleIdentifier");
    if bundle_id.as_deref().is_some_and(|id| id.starts_with("com.apple.") || id == "com.conaksoft.zymanager") {
        return None;
    }
    Some(InstalledApp {
        // The bundle's file name is what people see in Finder and Launchpad.
        name: path.file_stem()?.to_string_lossy().into_owned(),
        version: get("CFBundleShortVersionString"),
        app_store: path.join("Contents/_MASReceipt").exists(),
        last_used: last_used(&path),
        aliases: [get("CFBundleName"), get("CFBundleExecutable")].into_iter().flatten().collect(),
        bundle_id,
        path,
        size: 0,
    })
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn MDItemCreate(allocator: *const c_void, path: &NSString) -> *mut AnyObject;
    fn MDItemCopyAttribute(item: &AnyObject, name: &NSString) -> *mut AnyObject;
}

/// Spotlight's record of when the app was last opened. It sometimes reports the Unix epoch for apps it never
/// saw opened; that counts as unknown.
fn last_used(path: &Path) -> Option<SystemTime> {
    let path = NSString::from_str(&path.to_string_lossy());
    // SAFETY: both functions follow the create rule and return CF objects bridged to NSObject.
    let date = unsafe {
        let item = Retained::from_raw(MDItemCreate(std::ptr::null(), &path))?;
        Retained::from_raw(MDItemCopyAttribute(&item, &NSString::from_str("kMDItemLastUsedDate")))?
    };
    let seconds = date.downcast::<NSDate>().ok()?.timeIntervalSince1970();
    (seconds > 978_307_200.0).then(|| UNIX_EPOCH + Duration::from_secs_f64(seconds)) // 2001-01-01
}

// Leftovers

const BY_BUNDLE_ID: [(&str, LeftoverKind); 12] = [
    ("Application Support", LeftoverKind::AppData),
    ("Caches", LeftoverKind::Cache),
    ("Containers", LeftoverKind::Container),
    ("Group Containers", LeftoverKind::GroupContainer),
    ("Preferences", LeftoverKind::Preferences),
    ("Saved Application State", LeftoverKind::SavedState),
    ("HTTPStorages", LeftoverKind::HttpStorage),
    ("WebKit", LeftoverKind::WebData),
    ("Cookies", LeftoverKind::Cookies),
    ("Logs", LeftoverKind::Logs),
    ("LaunchAgents", LeftoverKind::LaunchAgent),
    ("Application Scripts", LeftoverKind::Scripts),
];

/// Folders where an app's own name is a common folder name too (e.g. ~/Library/Application Support/Slack).
const BY_NAME: [(&str, LeftoverKind); 3] =
    [("Application Support", LeftoverKind::AppData), ("Caches", LeftoverKind::Cache), ("Logs", LeftoverKind::Logs)];

/// Files the app left in ~/Library, without anything the `others` still installed use. Without Full Disk Access
/// other apps' containers aren't looked into, because macOS would ask about them on every launch.
pub fn leftovers(app: &InstalledApp, others: &[InstalledApp], full_access: bool) -> Vec<Leftover> {
    let mut found = find_leftovers(app, others, &home().join("Library"), full_access);
    let sizes = disk_usage::measure(&found.iter().map(|l| l.path.clone()).collect::<Vec<_>>());
    for (leftover, size) in found.iter_mut().zip(sizes) {
        leftover.size = size;
    }
    found.sort_by(|a, b| b.size.cmp(&a.size));
    found
}

fn find_leftovers(app: &InstalledApp, others: &[InstalledApp], library: &Path, full_access: bool) -> Vec<Leftover> {
    let mut found: BTreeMap<PathBuf, Leftover> = BTreeMap::new();
    let mut add = |path: PathBuf, kind, by_name| {
        found.entry(path.clone()).or_insert(Leftover { path, kind, by_name, size: 0 });
    };
    if let Some(id) = app.id() {
        // Another copy of the app has the same id, and "com.google.chrome.canary" also begins with Chrome's.
        let rivals: Vec<String> = others.iter().filter_map(InstalledApp::id).filter(|other| other.len() >= id.len()).collect();
        for (folder, kind) in BY_BUNDLE_ID {
            if !full_access && matches!(kind, LeftoverKind::Container | LeftoverKind::GroupContainer) {
                continue;
            }
            for entry in std::fs::read_dir(library.join(folder)).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if belongs_to(&name, &id) && !rivals.iter().any(|other| belongs_to(&name, other)) {
                    add(entry.path(), kind, false);
                }
            }
        }
    }
    let taken: HashSet<String> = others.iter().flat_map(InstalledApp::folder_names).collect();
    for name in app.folder_names() {
        // Another app's folder too, or one that another app has something in ("google" with "google/chrome").
        if taken.iter().any(|t| t.strip_prefix(&name).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))) {
            continue;
        }
        for (folder, kind) in BY_NAME {
            if let Some(path) = existing_path(&library.join(folder), &name) {
                add(path, kind, true);
            }
        }
    }
    // Something inside a folder that is already listed would be counted twice.
    let paths: Vec<PathBuf> = found.keys().cloned().collect();
    found.retain(|p, _| !paths.iter().any(|other| other != p && p.starts_with(other)));
    found.into_values().collect()
}

/// Walks "google/chrome" under `dir` ignoring case, since folder names vary ("Google" vs "google").
fn existing_path(dir: &Path, relative: &str) -> Option<PathBuf> {
    let mut current = dir.to_path_buf();
    for component in relative.split('/') {
        current = std::fs::read_dir(&current)
            .ok()?
            .flatten()
            .find(|e| e.file_name().to_string_lossy().to_lowercase() == component)?
            .path();
    }
    Some(current)
}

/// `com.foo.bar`, `com.foo.bar.plist`, `com.foo.bar.helper`, and group containers such as
/// `ABCDE12345.com.foo.bar` or `group.com.foo.bar`.
fn belongs_to(name: &str, bundle_id: &str) -> bool {
    let starts = |s: &str| s == bundle_id || s.strip_prefix(bundle_id).is_some_and(|rest| rest.starts_with('.'));
    starts(name) || name.split_once('.').is_some_and(|(_, rest)| starts(rest))
}

// Publisher

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecStaticCodeCreateWithPath(path: &NSURL, flags: u32, code: *mut *mut AnyObject) -> i32;
    fn SecCodeCopySigningInformation(code: &AnyObject, flags: u32, info: *mut *mut AnyObject) -> i32;
    fn SecCertificateCopySubjectSummary(certificate: &AnyObject) -> *mut AnyObject;
}

/// Who signed a program: "Google LLC", "Apple", or `None` when it isn't signed by a known developer. Cached.
pub fn publisher(path: &Path) -> Option<String> {
    static CACHE: Mutex<Option<HashMap<PathBuf, Option<String>>>> = Mutex::new(None);
    if let Some(hit) = CACHE.lock().unwrap().get_or_insert_default().get(path) {
        return hit.clone();
    }
    let name = autoreleasepool(|_| read_publisher(path));
    CACHE.lock().unwrap().get_or_insert_default().insert(path.to_path_buf(), name.clone());
    name
}

fn read_publisher(path: &Path) -> Option<String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: create-rule functions returning CF objects; the info dictionary is bridged to NSDictionary.
    let info = unsafe {
        let mut code = std::ptr::null_mut();
        if SecStaticCodeCreateWithPath(&url, 0, &mut code) != 0 {
            return None;
        }
        let code = Retained::from_raw(code)?;
        let mut info = std::ptr::null_mut();
        if SecCodeCopySigningInformation(&code, 2 /* kSecCSSigningInformation */, &mut info) != 0 {
            return None;
        }
        Retained::from_raw(info)?.downcast::<NSDictionary>().ok()?
    };
    // SAFETY: the signing information dictionary has string keys.
    let info: Retained<NSDictionary<NSString, AnyObject>> = unsafe { Retained::cast_unchecked(info) };
    let certificates = info.objectForKey(&NSString::from_str("certificates"))?.downcast::<NSArray>().ok()?;
    let summary = unsafe { Retained::from_raw(SecCertificateCopySubjectSummary(&*certificates.firstObject()?))? };
    let summary = summary.downcast::<NSString>().ok()?.to_string();
    Some(clean_publisher(&summary))
}

/// "Developer ID Application: Google LLC (EQHXZ8M8AV)" → "Google LLC".
fn clean_publisher(summary: &str) -> String {
    if summary == "Software Signing" {
        return "Apple".into();
    }
    if summary == "Apple Mac OS Application Signing" {
        return "App Store".into();
    }
    let name = summary.split_once(": ").map_or(summary, |(_, rest)| rest);
    name.rsplit_once(" (").map_or(name, |(n, _)| n).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_bundle_ids_exactly() {
        let id = "com.google.chrome";
        for yes in ["com.google.chrome", "com.google.chrome.plist", "com.google.chrome.helper", "eqhx.com.google.chrome"] {
            assert!(belongs_to(yes, id), "{yes}");
        }
        for no in ["com.google.chromecanary", "com.google", "com.google.drive", "chrome"] {
            assert!(!belongs_to(no, id), "{no}");
        }
    }

    #[test]
    fn finds_leftovers_and_respects_missing_access() {
        let lib = std::env::temp_dir().join(format!("zym-lib-{}", std::process::id()));
        for p in ["Application Support/Google/Chrome", "Caches/Google/Chrome", "Caches/com.google.Chrome",
            "Containers/com.google.Chrome.helper", "Preferences", "Application Support/Google/Drive"] {
            std::fs::create_dir_all(lib.join(p)).unwrap();
        }
        std::fs::write(lib.join("Preferences/com.google.Chrome.plist"), "x").unwrap();
        let app = installed("Google Chrome", "com.google.Chrome", &[]);
        assert_eq!(names(&app, &[], &lib, true), ["Application Support/Google/Chrome", "Caches/Google/Chrome", "Caches/com.google.Chrome",
            "Containers/com.google.Chrome.helper", "Preferences/com.google.Chrome.plist"]);
        assert_eq!(names(&app, &[], &lib, false).len(), 4, "containers need Full Disk Access");
        std::fs::remove_dir_all(&lib).unwrap();
    }

    fn installed(name: &str, id: &str, aliases: &[&str]) -> InstalledApp {
        InstalledApp {
            path: Path::new("/Applications").join(format!("{name}.app")),
            name: name.into(),
            bundle_id: Some(id.into()),
            aliases: aliases.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        }
    }

    fn names(app: &InstalledApp, others: &[InstalledApp], library: &Path, full_access: bool) -> Vec<String> {
        find_leftovers(app, others, library, full_access).iter().map(|l| l.path.strip_prefix(library).unwrap().display().to_string()).collect()
    }

    /// Uninstalling one app must not take the files of another one that stays.
    #[test]
    fn leaves_files_of_other_apps_alone() {
        let lib = std::env::temp_dir().join(format!("zym-lib-others-{}", std::process::id()));
        for p in ["Application Support/Google/Chrome", "Application Support/Google/Chrome Canary", "Application Support/Electron",
            "Application Support/Code", "Application Support/Foo", "Caches/com.google.Chrome", "Caches/com.google.Chrome.canary", "Caches/com.foo.app"] {
            std::fs::create_dir_all(lib.join(p)).unwrap();
        }
        let chrome = installed("Google Chrome", "com.google.Chrome", &["Chrome"]);
        let canary = installed("Google Chrome Canary", "com.google.Chrome.canary", &["Chrome Canary"]);
        // A Canary uninstall never touches Chrome's profiles, whether Chrome is installed or not.
        assert_eq!(names(&canary, &[], &lib, true), ["Caches/com.google.Chrome.canary"]);
        assert_eq!(names(&canary, &[chrome.clone()], &lib, true), ["Caches/com.google.Chrome.canary"]);
        // Canary's id begins with Chrome's; its cache stays as long as it is installed.
        assert_eq!(names(&chrome, &[canary], &lib, true), ["Application Support/Google/Chrome", "Caches/com.google.Chrome"]);
        // An app called like the vendor's folder doesn't get everything in there.
        let google = installed("Google", "app.google.search", &[]);
        assert_eq!(names(&google, &[], &lib, true), ["Application Support/Google"]);
        assert!(names(&google, &[chrome], &lib, true).is_empty());
        // Two copies of one app share their files.
        let foo = installed("Foo", "com.foo.app", &["Electron"]);
        assert_eq!(names(&foo, &[], &lib, true), ["Application Support/Foo", "Caches/com.foo.app"]);
        assert!(names(&foo, &[InstalledApp { path: "/Users/x/Applications/Foo.app".into(), ..foo.clone() }], &lib, true).is_empty());
        // Many apps' main program is called "Electron".
        let code = installed("Visual Studio Code", "com.microsoft.VSCode", &["Code", "Electron"]);
        assert_eq!(names(&code, &[foo], &lib, true), ["Application Support/Code"]);
        std::fs::remove_dir_all(&lib).unwrap();
    }

    #[test]
    fn reads_publishers() {
        assert_eq!(clean_publisher("Developer ID Application: Google LLC (EQHXZ8M8AV)"), "Google LLC");
        assert_eq!(publisher(Path::new("/usr/bin/true")).as_deref(), Some("Apple"));
        assert_eq!(publisher(Path::new("/etc/hosts")), None);
    }
}
