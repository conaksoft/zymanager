//! Things macOS starts on its own: login items, launch agents and daemons (Startup apps), and every
//! launchd service (Services).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use objc2::rc::{Retained, autoreleasepool};
use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSArray, NSError, NSNumber, NSString, NSURL};

use crate::core::apps::{plist_string, plist_strings, publisher, read_plist};
use crate::core::{disk_usage, file_name, home, shell};
use crate::i18n::l;
use crate::settings;

pub fn uid() -> u32 {
    unsafe { libc::getuid() }
}

/// launchd's two worlds: the logged-in user's session and the whole system.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Domain {
    User,
    System,
}

impl Domain {
    pub fn title(self) -> &'static str {
        match self {
            Domain::User => l("Kullanıcı", "User"),
            Domain::System => l("Sistem", "System"),
        }
    }

    fn target(self) -> String {
        match self {
            Domain::User => format!("gui/{}", uid()),
            Domain::System => "system".into(),
        }
    }
}

// Services

#[derive(Clone, Debug)]
pub struct Service {
    pub label: String,
    pub domain: Domain,
    pub pid: Option<i32>,
    /// Last exit status: 0 is fine, negative is the signal that ended it.
    pub status: i32,
    pub plist: Option<PathBuf>,
    pub program: Option<PathBuf>,
}

/// label → (plist, program), read once from the standard folders. Apple ships several hundred of these.
fn definitions() -> &'static HashMap<String, (PathBuf, Option<PathBuf>)> {
    static MAP: OnceLock<HashMap<String, (PathBuf, Option<PathBuf>)>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        let folders = ["/System/Library/LaunchDaemons", "/System/Library/LaunchAgents", "/Library/LaunchDaemons", "/Library/LaunchAgents"];
        for dir in folders.iter().map(PathBuf::from).chain([home().join("Library/LaunchAgents")]) {
            for (path, definition) in autoreleasepool(|_| read_definitions(&dir)) {
                map.insert(definition.label, (path, definition.program));
            }
        }
        map
    })
}

struct Definition {
    label: String,
    program: Option<PathBuf>,
    run_at_load: bool,
    disabled: bool,
}

fn read_definitions(dir: &Path) -> Vec<(PathBuf, Definition)> {
    let plists = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    plists
        .filter(|p| p.extension().is_some_and(|e| e == "plist"))
        .filter_map(|path| {
            let dict = read_plist(&path)?;
            let flag = |key: &str| {
                dict.objectForKey(&NSString::from_str(key)).and_then(|v| v.downcast::<NSNumber>().ok()).is_some_and(|n| n.boolValue())
            };
            // KeepAlive can also be a dictionary of conditions; both start the job on their own.
            let keep_alive = dict.objectForKey(&NSString::from_str("KeepAlive")).is_some();
            let scheduled = ["StartInterval", "StartCalendarInterval", "WatchPaths"]
                .iter()
                .any(|k| dict.objectForKey(&NSString::from_str(k)).is_some());
            let definition = Definition {
                label: plist_string(&dict, "Label")?,
                program: plist_string(&dict, "Program").or_else(|| plist_strings(&dict, "ProgramArguments").into_iter().next()).map(PathBuf::from),
                run_at_load: flag("RunAtLoad") || keep_alive || scheduled,
                disabled: flag("Disabled"),
            };
            Some((path, definition))
        })
        .collect()
}

pub fn services() -> Vec<Service> {
    let mut list = Vec::new();
    // "PID  Status  Label", "-" when it isn't running.
    for line in shell::run("/bin/launchctl", &["list"]).text.lines().skip(1) {
        let mut parts = line.split('\t');
        if let (Some(pid), Some(status), Some(label)) = (parts.next(), parts.next(), parts.next()) {
            list.push(service(label, Domain::User, pid.parse().ok(), status.parse().unwrap_or(0)));
        }
    }
    for (pid, status, label) in parse_system_services(&shell::run("/bin/launchctl", &["print", "system"]).text) {
        list.push(service(&label, Domain::System, pid, status));
    }
    // Every open app is listed as "application.com.foo.12345"; those are on the Processes page.
    list.retain(|s| !s.label.starts_with("application."));
    list
}

fn service(label: &str, domain: Domain, pid: Option<i32>, status: i32) -> Service {
    let (plist, program) = definitions().get(label).cloned().map_or((None, None), |(p, prog)| (Some(p), prog));
    Service { label: label.into(), domain, pid, status, plist, program }
}

/// The `services = { … }` block of `launchctl print system`: "  153   -   com.apple.runningboardd".
fn parse_system_services(text: &str) -> Vec<(Option<i32>, i32, String)> {
    text.lines()
        .skip_while(|l| l.trim() != "services = {")
        .skip(1)
        .take_while(|l| l.trim() != "}")
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid: i32 = parts.next()?.parse().ok()?;
            let status = parts.next()?.parse().unwrap_or(0);
            Some(((pid > 0).then_some(pid), status, parts.next()?.to_string()))
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

/// Runs a launchctl command for a service; system services need an administrator password.
/// `Ok(false)` means the user cancelled the password dialog.
pub fn control(service: &Service, action: ServiceAction) -> Result<bool, String> {
    let target = format!("{}/{}", service.domain.target(), service.label);
    match action {
        ServiceAction::Start => launchctl(service.domain, &["kickstart", &target]),
        ServiceAction::Stop => launchctl(service.domain, &["kill", "SIGTERM", &target]),
        ServiceAction::Restart => launchctl(service.domain, &["kickstart", "-k", &target]),
    }
}

/// The process a service runs as right now.
pub fn current_pid(service: &Service) -> Option<i32> {
    parse_pid(&shell::run("/bin/launchctl", &["print", &format!("{}/{}", service.domain.target(), service.label)]).text)
}

/// "\tpid = 123" in `launchctl print`; further in there may be others.
fn parse_pid(text: &str) -> Option<i32> {
    text.lines().find_map(|line| line.strip_prefix("\tpid = ")?.trim().parse().ok())
}

/// What a service did when told to stop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stopped {
    Yes,
    /// macOS keeps some running, whoever ends them.
    StartedAgain,
    /// It ignores the request.
    StillRunning,
}

/// Looks for up to three seconds what became of a service that ran as `pid`.
pub fn after_stop(service: &Service, pid: Option<i32>) -> Stopped {
    for _ in 0..12 {
        if current_pid(service) != pid || pid.is_none() {
            // Give macOS a moment to start it again, if it's going to.
            std::thread::sleep(Duration::from_millis(700));
            return if current_pid(service).is_some() { Stopped::StartedAgain } else { Stopped::Yes };
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Stopped::StillRunning
}

fn launchctl(domain: Domain, args: &[&str]) -> Result<bool, String> {
    let out = match domain {
        Domain::User => shell::run("/bin/launchctl", args),
        Domain::System => {
            let command: Vec<String> = std::iter::once("/bin/launchctl").chain(args.iter().copied()).map(shell::quote).collect();
            match shell::run_as_admin(&command.join(" ")) {
                Some(out) => out,
                None => return Ok(false),
            }
        }
    };
    if out.ok { Ok(true) } else { Err(out.text.trim().to_string()) }
}

// Startup apps

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StartupKind {
    /// "Open at Login" in System Settings.
    LoginItem,
    /// A launch agent (user) or daemon (system) with its definition file.
    Job { domain: Domain, plist: PathBuf },
}

#[derive(Clone, Debug)]
pub struct StartupItem {
    pub name: String,
    pub label: String,
    pub kind: StartupKind,
    pub program: Option<PathBuf>,
    pub publisher: Option<String>,
    pub enabled: bool,
    /// Starts at login or on a schedule, not only when something asks for it.
    pub automatic: bool,
}

impl StartupItem {
    /// The .app a program lives in, for its icon and name.
    pub fn bundle(&self) -> Option<PathBuf> {
        enclosing_app(self.program.as_deref()?)
    }
}

/// /Applications/Foo.app/Contents/Helpers/x → /Applications/Foo.app (the outermost bundle).
pub fn enclosing_app(path: &Path) -> Option<PathBuf> {
    let all: Vec<&Path> = path.ancestors().collect();
    all.into_iter().rev().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

pub fn startup_items() -> Vec<StartupItem> {
    let mut items = login_items();
    let disabled_user = disabled_labels(Domain::User);
    let disabled_system = disabled_labels(Domain::System);
    let folders = [
        (home().join("Library/LaunchAgents"), Domain::User),
        (PathBuf::from("/Library/LaunchAgents"), Domain::User),
        (PathBuf::from("/Library/LaunchDaemons"), Domain::System),
    ];
    for (dir, domain) in folders {
        for (plist, d) in autoreleasepool(|_| read_definitions(&dir)) {
            let overrides = if domain == Domain::User { &disabled_user } else { &disabled_system };
            // launchd's own record wins over the file's "Disabled" key.
            let enabled = overrides.get(&d.label).map_or(!d.disabled, |disabled| !disabled);
            let app = d.program.as_deref().and_then(enclosing_app);
            items.push(StartupItem {
                name: app.map_or_else(|| d.label.clone(), |a| file_name(&a.with_extension(""))),
                publisher: d.program.as_deref().and_then(publisher),
                label: d.label,
                kind: StartupKind::Job { domain, plist },
                program: d.program,
                enabled,
                automatic: d.run_at_load,
            });
        }
    }
    items
}

/// label → disabled, from `launchctl print-disabled`: `"com.foo" => disabled`.
fn disabled_labels(domain: Domain) -> HashMap<String, bool> {
    parse_disabled(&shell::run("/bin/launchctl", &["print-disabled", &domain.target()]).text)
}

fn parse_disabled(text: &str) -> HashMap<String, bool> {
    text.lines()
        .filter_map(|line| {
            let (label, state) = line.trim().split_once("\" => ")?;
            Some((label.trim_start_matches('"').to_string(), matches!(state.trim(), "disabled" | "true")))
        })
        .collect()
}

/// Turns a startup item on or off without deleting anything. `Ok(false)`: the user cancelled the password dialog.
pub fn set_enabled(item: &StartupItem, enabled: bool) -> Result<bool, String> {
    match &item.kind {
        StartupKind::LoginItem => set_login_item(item, enabled).map(|()| true),
        StartupKind::Job { domain, plist } => {
            let domain_target = domain.target();
            let target = format!("{domain_target}/{}", item.label);
            let plist = plist.to_string_lossy();
            // Besides the setting itself, start or stop the job now, as Task Manager's users would expect.
            // That second step may fail harmlessly (already loaded, not running), so only the first one counts.
            let (setting, now): (Vec<&str>, Vec<&str>) = if enabled {
                (vec!["enable", &target], vec!["bootstrap", &domain_target, &plist])
            } else {
                (vec!["disable", &target], vec!["bootout", &target])
            };
            if *domain == Domain::System {
                // Both in one go, so the password is asked once.
                let line = |args: &[&str]| args.iter().map(|a| shell::quote(a)).collect::<Vec<_>>().join(" ");
                let command = format!("/bin/launchctl {} && (/bin/launchctl {} || true)", line(&setting), line(&now));
                return match shell::run_as_admin(&command) {
                    None => Ok(false),
                    Some(out) if out.ok => Ok(true),
                    Some(out) => Err(out.text.trim().to_string()),
                };
            }
            launchctl(*domain, &setting)?;
            let _ = launchctl(*domain, &now);
            Ok(true)
        }
    }
}

// Login items. The list API is old but still what "Open at Login" uses for apps; items an app registers for
// itself (SMAppService) are only visible to macOS, which is why the page also links to System Settings.

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    static kLSSharedFileListSessionLoginItems: &'static NSString;
    static kLSSharedFileListItemLast: *const c_void;
    fn LSSharedFileListCreate(allocator: *const c_void, kind: &NSString, options: *const c_void) -> *mut AnyObject;
    fn LSSharedFileListCopySnapshot(list: &AnyObject, seed: *mut u32) -> *mut AnyObject;
    fn LSSharedFileListItemCopyDisplayName(item: &AnyObject) -> *mut AnyObject;
    fn LSSharedFileListItemCopyResolvedURL(item: &AnyObject, flags: u32, error: *mut c_void) -> *mut AnyObject;
    fn LSSharedFileListItemRemove(list: &AnyObject, item: &AnyObject) -> i32;
    fn LSSharedFileListInsertItemURL(
        list: &AnyObject, after: *const c_void, name: *const c_void, icon: *const c_void, url: &NSURL, set: *const c_void, clear: *const c_void,
    ) -> *mut AnyObject;
}

const NO_INTERACTION: u32 = 1 | 2; // no dialogs, don't mount volumes

fn with_login_items<T>(f: impl FnOnce(&AnyObject, Vec<Retained<AnyObject>>) -> T) -> Option<T> {
    // SAFETY: create/copy-rule functions returning CF objects.
    unsafe {
        let list = Retained::from_raw(LSSharedFileListCreate(std::ptr::null(), kLSSharedFileListSessionLoginItems, std::ptr::null()))?;
        let mut seed = 0;
        let snapshot = Retained::from_raw(LSSharedFileListCopySnapshot(&list, &mut seed))?.downcast::<NSArray>().ok()?;
        let items = snapshot.iter().collect();
        Some(f(&list, items))
    }
}

fn login_item(item: &AnyObject) -> (String, Option<PathBuf>) {
    unsafe {
        let name = Retained::from_raw(LSSharedFileListItemCopyDisplayName(item)).and_then(|n| n.downcast::<NSString>().ok());
        let url = Retained::from_raw(LSSharedFileListItemCopyResolvedURL(item, NO_INTERACTION, std::ptr::null_mut()))
            .and_then(|u| u.downcast::<NSURL>().ok());
        let path = url.and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()));
        (name.map(|n| n.to_string()).unwrap_or_default(), path)
    }
}

/// Current login items, plus the ones switched off here: macOS has no "off" for these, only "removed",
/// so the app remembers them to be able to put them back.
fn login_items() -> Vec<StartupItem> {
    let make = |name: String, program: Option<PathBuf>, enabled| StartupItem {
        publisher: program.as_deref().and_then(publisher),
        label: name.clone(),
        kind: StartupKind::LoginItem,
        name,
        program,
        enabled,
        automatic: true,
    };
    let mut items: Vec<StartupItem> = autoreleasepool(|_| {
        with_login_items(|_, list| list.iter().map(|i| login_item(i)).collect::<Vec<_>>()).unwrap_or_default()
    })
    .into_iter()
    .map(|(name, path)| make(name, path, true))
    .collect();
    let present: HashSet<Option<PathBuf>> = items.iter().map(|i| i.program.clone()).collect();
    for path in settings::strings(settings::DISABLED_LOGIN_ITEMS).unwrap_or_default().into_iter().map(PathBuf::from) {
        if !present.contains(&Some(path.clone())) && disk_usage::exists(&path) {
            items.push(make(file_name(&path.with_extension("")), Some(path), false));
        }
    }
    items
}

fn set_login_item(item: &StartupItem, enabled: bool) -> Result<(), String> {
    let Some(path) = &item.program else {
        return Err(l("Bu öğenin uygulaması bulunamadı; Sistem Ayarları'ndan kaldırabilirsin.",
                     "This item's app wasn't found; you can remove it in System Settings.").into());
    };
    let failed = || l("macOS değişikliği kabul etmedi.", "macOS didn't accept the change.").to_string();
    let done = autoreleasepool(|_| {
        with_login_items(|list, items| unsafe {
            if enabled {
                let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                let null = std::ptr::null();
                Retained::from_raw(LSSharedFileListInsertItemURL(list, kLSSharedFileListItemLast, null, null, &url, null, null)).is_some()
            } else {
                items.iter().filter(|i| login_item(i).1.as_ref() == Some(path)).any(|i| LSSharedFileListItemRemove(list, i) == 0)
            }
        })
    });
    if done != Some(true) {
        return Err(failed());
    }
    let mut saved = settings::strings(settings::DISABLED_LOGIN_ITEMS).unwrap_or_default();
    let key = path.to_string_lossy().into_owned();
    saved.retain(|p| *p != key);
    if !enabled {
        saved.push(key);
    }
    settings::set_strings(settings::DISABLED_LOGIN_ITEMS, &saved);
    Ok(())
}

pub fn open_login_items_settings() {
    let _ = shell::spawn("/usr/bin/open", &["x-apple.systempreferences:com.apple.LoginItems-Settings.extension"]);
}

// ZyManager itself

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpensAtLogin {
    Off,
    On,
    /// Switched on here, but switched off in System Settings.
    NeedsApproval,
}

/// macOS's record of this app as a login item. It belongs to the copy that's running.
fn own_login_item() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"SMAppService")?;
    // SAFETY: a class property without arguments, macOS 13 and later.
    unsafe { msg_send![class, mainAppService] }
}

pub fn opens_at_login() -> OpensAtLogin {
    let Some(item) = own_login_item() else { return OpensAtLogin::Off };
    // SAFETY: an NSInteger property.
    match unsafe { msg_send![&item, status] } {
        1isize => OpensAtLogin::On,
        2isize => OpensAtLogin::NeedsApproval,
        _ => OpensAtLogin::Off,
    }
}

pub fn set_opens_at_login(on: bool) -> Result<(), String> {
    let item = own_login_item().ok_or_else(String::new)?;
    let mut error: *mut NSError = std::ptr::null_mut();
    // SAFETY: both methods take a pointer for the error and return a BOOL.
    let done: bool = unsafe {
        if on { msg_send![&item, registerAndReturnError: &mut error] } else { msg_send![&item, unregisterAndReturnError: &mut error] }
    };
    // SAFETY: null or an error AppKit handed over.
    if done { Ok(()) } else { Err(unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_default()) }
}

/// Whether macOS opened the app because the user logged in. Only known while the app is launching.
pub fn opened_at_login() -> bool {
    const PROPERTIES: u32 = u32::from_be_bytes(*b"prdt");
    const LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");
    let Some(event) = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent() else { return false };
    // SAFETY: the keyword is a four-character code; the result is a descriptor or nil.
    let reason: Option<Retained<NSAppleEventDescriptor>> = unsafe { msg_send![&event, paramDescriptorForKeyword: PROPERTIES] };
    reason.is_some_and(|r| r.enumCodeValue() == LOGIN_ITEM)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_launchctl_output() {
        let text = "system = {\n\ttype = system\n\tservices = {\n\t\t       0      - \tcom.apple.lskdd\n\t\t     153      - \tcom.apple.runningboardd\n\t\t       0     78 \tcom.foo\n\t}\n\tunmanaged = {\n\t\t 1 - x\n\t}\n}";
        let list = parse_system_services(text);
        assert_eq!(list, [
            (None, 0, "com.apple.lskdd".into()),
            (Some(153), 0, "com.apple.runningboardd".into()),
            (None, 78, "com.foo".into()),
        ]);
        let disabled = parse_disabled("\n\tdisabled services = {\n\t\t\"com.a\" => disabled\n\t\t\"sh.brew.mysql\" => enabled\n\t\t\"com.old\" => true\n\t}");
        assert_eq!(disabled.get("com.a"), Some(&true));
        assert_eq!(disabled.get("sh.brew.mysql"), Some(&false));
        assert_eq!(disabled.get("com.old"), Some(&true));
        assert_eq!(disabled.len(), 3);
        assert_eq!(parse_pid("gui/501/com.a = {\n\tactive count = 1\n\tpid = 640\n\tendpoints = {\n\t\tpid = 7\n\t}\n}"), Some(640));
        assert_eq!(parse_pid("gui/501/com.a = {\n\tstate = not running\n\tendpoints = {\n\t\tpid = 7\n\t}\n}"), None);
    }

    #[test]
    fn finds_the_enclosing_app() {
        let p = Path::new("/Applications/Foo.app/Contents/Frameworks/Bar Helper.app/Contents/MacOS/Bar");
        assert_eq!(enclosing_app(p).unwrap(), Path::new("/Applications/Foo.app"));
        assert_eq!(enclosing_app(Path::new("/usr/bin/true")), None);
    }

    /// Reads this Mac's real services; launchd always has some running.
    #[test]
    fn lists_real_services() {
        let services = services();
        assert!(services.iter().any(|s| s.domain == Domain::System && s.pid.is_some()));
        assert!(services.iter().any(|s| s.domain == Domain::User && s.pid.is_some()));
        assert!(services.iter().filter(|s| s.plist.is_some()).count() > 50);
        // Both ways of asking give the same process, unless it was restarted in between.
        let running: Vec<&Service> = services.iter().filter(|s| s.pid.is_some()).take(6).collect();
        assert!(running.iter().filter(|s| current_pid(s) == s.pid).count() >= running.len() - 1);
    }
}
