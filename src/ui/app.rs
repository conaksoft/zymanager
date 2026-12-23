//! The running application: one object that owns the state and passes changes to whatever is on screen.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSApplicationActivationPolicy, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::core::{launch, permissions};
use crate::i18n::{self, Language};
use crate::monitor::{Monitor, Sample, Speed};
use crate::settings;
use crate::ui::delegate::Delegate;
use crate::ui::state::{Live, Notice, Storage};
use crate::ui::status::{Figure, StatusItem};
use crate::ui::window::{MainWindow, PageId};

pub struct App {
    pub mtm: MainThreadMarker,
    pub delegate: Retained<Delegate>,
    pub monitor: Monitor,
    pub live: RefCell<Live>,
    pub storage: Storage,
    /// Full Disk Access as of launch; macOS doesn't change it for a running process.
    pub full_access: bool,
    /// Granted in System Settings meanwhile; takes effect after a restart.
    pub access_waiting: Cell<bool>,
    window: RefCell<Option<Rc<MainWindow>>>,
    status: OnceCell<StatusItem>,
}

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
}

/// The application object. Only exists on the main thread, after launch.
pub fn app() -> Rc<App> {
    APP.with(|a| a.get().expect("used on the main thread after launch").clone())
}

/// Runs `work` on another thread and hands its result to `done` on the main thread.
pub fn background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&App, T) + Send + 'static) {
    std::thread::spawn(move || {
        let result = objc2::rc::autoreleasepool(|_| work());
        on_main(move |app| done(app, result));
    });
}

pub fn on_main(f: impl FnOnce(&App) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        let app = APP.with(|a| a.get().cloned());
        if let Some(app) = app {
            f(&app);
        }
    });
}

pub fn after(seconds: f64, f: impl FnOnce(&App) + Send + 'static) {
    background(move || std::thread::sleep(std::time::Duration::from_secs_f64(seconds)), |app, ()| f(app));
}

impl App {
    /// Called once, when AppKit has finished launching.
    pub fn launch(mtm: MainThreadMarker, delegate: Retained<Delegate>) {
        let speed = Speed::from_key(&settings::string(settings::UPDATE_SPEED).unwrap_or_default());
        let monitor = Monitor::start(speed, |sample| on_main(|app| app.accept(sample)));
        let app = Rc::new(App {
            mtm,
            delegate,
            monitor,
            live: RefCell::new(Live::new()),
            storage: Storage::new(),
            full_access: permissions::full_disk_access(),
            access_waiting: Cell::new(false),
            window: RefCell::new(None),
            status: OnceCell::new(),
        });
        APP.with(|a| a.set(app.clone()).ok());
        app.apply_theme();
        crate::ui::menu_bar::install(&app);
        let _ = app.status.set(StatusItem::new(&app));
        if launch::opened_at_login() && Figure::current() != Figure::Off {
            // Starting with the Mac: only the menu bar item, no window and no Dock icon until it's opened.
            NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            app.update_monitoring();
        } else {
            app.open_window();
        }
        #[cfg(debug_assertions)]
        crate::ui::snapshots::start_if_asked();
    }

    fn accept(&self, sample: Sample) {
        self.live.borrow_mut().accept(sample);
        if let Some(window) = self.window() {
            window.sample_arrived();
        }
        if let Some(status) = self.status.get() {
            status.refresh();
        }
    }

    // Window

    pub fn window(&self) -> Option<Rc<MainWindow>> {
        self.window.borrow().clone()
    }

    pub fn open_window(&self) {
        NSApplication::sharedApplication(self.mtm).setActivationPolicy(NSApplicationActivationPolicy::Regular);
        let window = self.window().unwrap_or_else(|| {
            let window = MainWindow::new(self);
            self.window.replace(Some(window.clone()));
            window.start();
            window
        });
        window.bring_forward();
        self.update_monitoring();
    }

    pub fn show(&self, page: PageId) {
        self.open_window();
        if let Some(window) = self.window() {
            window.show(page);
        }
    }

    /// Storage results, the language or another setting changed.
    pub fn data_changed(&self) {
        if let Some(window) = self.window() {
            window.data_changed();
        }
        if let Some(status) = self.status.get() {
            status.refresh();
        }
    }

    pub fn notify(&self, notice: Notice) {
        if let Some(window) = self.window() {
            window.notify(notice);
        }
    }

    /// The window was shown, hidden or covered.
    pub fn visibility_changed(&self) {
        self.update_monitoring();
        // Not from within AppKit's call: whatever showed the window may still be reading the figures.
        on_main(|app| {
            let Some(window) = app.window().filter(|w| w.is_visible()) else { return };
            // Show what was measured in the meantime.
            window.sample_arrived();
            if window.page().needs_storage() {
                app.storage.ensure_scanned(window.page());
            }
            crate::ui::pages::access::check_soon();
        });
    }

    /// Measures only as much as what's on screen needs.
    pub fn update_monitoring(&self) {
        let window = self.window().filter(|w| w.is_visible());
        let popover = self.status.get().is_some_and(|s| s.is_open());
        let processes = popover || window.as_ref().is_some_and(|w| w.page().needs_processes());
        self.monitor.set_visible(popover || window.is_some(), processes);
    }

    pub fn status(&self) -> Option<&StatusItem> {
        self.status.get()
    }

    // Settings

    pub fn speed(&self) -> Speed {
        Speed::from_key(&settings::string(settings::UPDATE_SPEED).unwrap_or_default())
    }

    pub fn set_speed(&self, speed: Speed) {
        settings::set_string(settings::UPDATE_SPEED, speed.key());
        self.monitor.set_speed(speed);
        crate::ui::menu_bar::install(self);
        self.data_changed();
    }

    pub fn set_language(&self, language: Language) {
        i18n::choose(language);
        crate::ui::menu_bar::install(self);
        // Every text is made anew.
        if let Some(window) = self.window() {
            window.rebuild();
        }
        self.data_changed();
    }

    pub fn apply_theme(&self) {
        // SAFETY: AppKit constants.
        let name = unsafe {
            match settings::string(settings::THEME).as_deref() {
                Some("light") => Some(NSAppearanceNameAqua),
                Some("dark") => Some(NSAppearanceNameDarkAqua),
                _ => None,
            }
        };
        let appearance = name.and_then(NSAppearance::appearanceNamed);
        NSApplication::sharedApplication(self.mtm).setAppearance(appearance.as_deref());
    }

    pub fn quit(&self) {
        NSApplication::sharedApplication(self.mtm).terminate(None);
    }

    /// Opens a fresh copy of the app and quits this one, so a new permission takes effect.
    pub fn restart(&self) {
        self.live.borrow_mut().history.save();
        let bundle = objc2_foundation::NSBundle::mainBundle().bundlePath().to_string();
        // The new copy must start after this one is gone, or macOS would just bring this one forward.
        let command = format!("while kill -0 {} 2>/dev/null; do sleep 0.2; done; /usr/bin/open {}", std::process::id(), crate::core::shell::quote(&bundle));
        if crate::core::shell::spawn("/bin/sh", &["-c", &command]).is_ok() {
            self.quit();
        }
    }
}

// Small services of the Mac

pub fn reveal(paths: &[PathBuf]) {
    let urls: Vec<_> = paths.iter().map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))).collect();
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
}

pub fn open_file(path: &Path) {
    NSWorkspace::sharedWorkspace().openURL(&NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())));
}

pub fn open_website(address: &str) {
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(address)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

pub fn search_online(name: &str) {
    let query: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    open_website(&format!("https://www.google.com/search?q=macos+process+{query}"));
}

pub fn copy_text(text: &str) {
    let board = objc2_app_kit::NSPasteboard::generalPasteboard();
    board.clearContents();
    // SAFETY: an AppKit constant.
    board.setString_forType(&NSString::from_str(text), unsafe { objc2_app_kit::NSPasteboardTypeString });
}
