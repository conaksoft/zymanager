//! Development only: walks through the screens and saves a picture of each, to check them all at once.
//! `ZyManager --snapshots <folder> [processes performance:memory caches:clean "apps:Blender" status …]`
//!
//! It only opens screens and questions. The step `confirm` presses the button of an open question, to test
//! cleaning and uninstalling on fake files. It works only when the app runs with a made-up home folder and
//! everything the question is about is in there:
//! `HOME=<folder> CFFIXED_USER_HOME=<folder> ZyManager --snapshots <folder> caches:node.npm:ask confirm`
//!
//! Steps that act like a person, with positions in points from the window's (or sheet's) top left corner:
//! `click:350,178  double:…  right:…  type:chrome  key:cmd+f  key:escape  size:980,600  end` (scroll down).

use std::path::{Path, PathBuf};
use std::time::Instant;

use objc2::encode::{Encoding, RefEncode};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{
    NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSEvent, NSEventModifierFlags, NSEventType, NSScrollView, NSView,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, ns_string};

use crate::core::home;
use crate::ui::app::{App, after, app};
use crate::ui::pages::{apps, caches, performance, processes, projects};
use crate::ui::window::PageId;
use crate::ui::{actions, dialogs};

const ALL: &str = "overview processes performance:cpu performance:memory performance:disk:disk0 performance:gpu history startup users details services caches projects apps settings access status";

/// Starts the tour when asked to on the command line.
pub fn start_if_asked() {
    let args: Vec<String> = std::env::args().collect();
    let Some(i) = args.iter().position(|a| a == "--snapshots") else { return };
    let folder = PathBuf::from(args.get(i + 1).cloned().unwrap_or_else(|| ".".into()));
    let mut steps: Vec<String> = args[i + 2..].iter().take_while(|a| !a.starts_with('-')).cloned().collect();
    if steps.is_empty() {
        steps = ALL.split(' ').map(String::from).collect();
    }
    steps.reverse();
    after(2.5, move |app| next(app, folder, steps));
}

fn next(owner: &App, folder: PathBuf, mut steps: Vec<String>) {
    let Some(step) = steps.pop() else {
        owner.quit();
        return;
    };
    let (page, part) = step.split_once(':').map_or((step.clone(), String::new()), |(p, rest)| (p.into(), rest.into()));
    if let Some(page) = PageId::from_key(&page) {
        owner.show(page);
    }
    when_scanned(Instant::now(), move |owner| {
        open(owner, &page, &part);
        // Cleaning and uninstalling take a moment.
        after(if page == "confirm" { 4.0 } else { 1.7 }, move |owner| {
            let file = folder.join(format!("{}.png", step.replace([':', ' ', '/'], "-")));
            if ACTIONS.contains(&page.as_str()) { photograph_all(&file) } else { photograph(owner, &file) }
            if page == "status"
                && let Some(status) = owner.status()
            {
                status.toggle();
            }
            if !step.ends_with(":ask") && !ACTIONS.contains(&page.as_str()) {
                dialogs::close();
            }
            next(&app(), folder, steps);
        });
    });
}

/// Storage pages wait for their scan, at most 40 seconds.
fn when_scanned(started: Instant, f: impl FnOnce(&App) + Send + 'static) {
    after(0.3, move |owner| {
        let storage = owner.window().is_some_and(|w| matches!(w.page(), PageId::Overview | PageId::Caches | PageId::Projects | PageId::Apps));
        if storage && owner.storage.is_scanning() && started.elapsed().as_secs() < 40 {
            when_scanned(started, f);
        } else {
            f(owner);
        }
    });
}

fn open(owner: &App, page: &str, part: &str) {
    match (page, part) {
        ("performance", part) if !part.is_empty() => performance::open(part),
        ("caches", "clean") => {
            owner.storage.caches.borrow_mut().select_safe(part == "clean");
            owner.data_changed();
            caches::confirm_clean();
        }
        ("caches", id) if id.ends_with(":ask") => {
            {
                let mut s = owner.storage.caches.borrow_mut();
                let found = s.entries.iter().map(|e| e.item.id).find(|i| *i == id.trim_end_matches(":ask"));
                s.selected = found.into_iter().collect();
            }
            owner.data_changed();
            caches::confirm_clean();
        }
        ("projects", "ask") => {
            {
                let mut s = owner.storage.projects.borrow_mut();
                s.selected = s.artifacts.iter().map(|a| a.path.clone()).collect();
            }
            owner.data_changed();
            projects::confirm_clean();
        }
        ("apps", "uninstall" | "ask") => apps::open("", true),
        ("confirm", _) => confirm(owner),
        ("apps", name) if !name.is_empty() => apps::open(name, false),
        ("processes", name) if !name.is_empty() => {
            let leader = owner.live.borrow().groups.iter().find(|g| g.name == name).map(|g| g.leader);
            if let Some(leader) = leader {
                processes::show(leader);
            }
        }
        ("click" | "double" | "right" | "type" | "key" | "size" | "end", what) => act(owner, page, what),
        ("properties", _) => dialogs::properties(std::process::id() as i32),
        ("run", _) => actions::run_new_task(),
        ("status", _) => {
            if let Some(status) = owner.status() {
                status.toggle();
            }
        }
        _ => {}
    }
}

/// Whether all of these are in a made-up home folder. The app list always includes the real /Applications, so
/// a made-up home alone isn't enough.
fn all_made_up(home: &Path, real_home: &Path, targets: &[PathBuf]) -> bool {
    let Ok(home) = home.canonicalize() else { return false };
    let made_up = home.components().count() > 2 && !home.starts_with(real_home) && !real_home.starts_with(&home);
    made_up && !targets.is_empty() && targets.iter().all(|p| p.canonicalize().is_ok_and(|p| p.starts_with(&home) && p != home))
}

/// What the question on the open page would remove. Commands remove things nobody can check beforehand.
fn targets(owner: &App) -> Vec<PathBuf> {
    match owner.window().map(|w| w.page()) {
        Some(PageId::Caches) => {
            let s = owner.storage.caches.borrow();
            let by_command = s.chosen().any(|e| e.item.command.is_some());
            if by_command { Vec::new() } else { s.chosen().flat_map(|e| e.paths.clone()).collect() }
        }
        Some(PageId::Projects) => owner.storage.projects.borrow().chosen().map(|a| a.path.clone()).collect(),
        Some(PageId::Apps) => apps::chosen(),
        _ => Vec::new(),
    }
}

fn confirm(owner: &App) {
    let real_home = crate::monitor::processes::home_of(crate::core::launch::uid());
    if !all_made_up(&home(), &real_home, &targets(owner)) {
        println!("not confirmed: this isn't only about files in a made-up home folder");
        return;
    }
    if let Some(cell) = owner.window().and_then(|w| w.window().attachedSheet()).and_then(|sheet| sheet.defaultButtonCell()) {
        // SAFETY: any sender will do.
        unsafe { cell.performClick(None) };
    }
}

const ACTIONS: [&str; 7] = ["click", "double", "right", "type", "key", "size", "end"];

/// Puts events in the app's queue like the mouse and keyboard do, so that menus and buttons run their usual course.
fn act(owner: &App, kind: &str, what: &str) {
    let Some(window) = owner.window().map(|w| w.window().attachedSheet().unwrap_or_else(|| objc2::Message::retain(w.window()))) else { return };
    let app = NSApplication::sharedApplication(owner.mtm);
    let pair = || what.split_once(',').and_then(|(a, b)| Some((a.parse::<f64>().ok()?, b.parse::<f64>().ok()?)));
    let time = NSProcessInfo::processInfo().systemUptime();
    let key = |characters: &str, code: u16, flags| {
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let text = NSString::from_str(characters);
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::ZERO, flags, time, window.windowNumber(), None, &text, &text, false, code);
            app.postEvent_atStart(&event.unwrap(), false);
        }
    };
    match kind {
        "click" | "double" | "right" => {
            let Some((x, y)) = pair() else { return };
            let (down, up) = if kind == "right" { (NSEventType::RightMouseDown, NSEventType::RightMouseUp) } else { (NSEventType::LeftMouseDown, NSEventType::LeftMouseUp) };
            for clicks in 1..=if kind == "double" { 2 } else { 1 } {
                for kind in [down, up] {
                    let at = NSPoint::new(x, window.frame().size.height - y);
                    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                        kind, at, NSEventModifierFlags::empty(), time, window.windowNumber(), None, 0, clicks, 1.0);
                    app.postEvent_atStart(&event.unwrap(), false);
                }
            }
        }
        "type" => what.chars().for_each(|c| key(&c.to_string(), 0, NSEventModifierFlags::empty())),
        "key" => {
            let (command, name) = what.strip_prefix("cmd+").map_or((false, what), |rest| (true, rest));
            let (characters, code) = match name {
                "return" => ("\r", 36),
                "tab" => ("\t", 48),
                "space" => (" ", 49),
                "backspace" => ("\u{7f}", 51),
                "escape" => ("\u{1b}", 53),
                "left" => ("\u{f702}", 123),
                "right" => ("\u{f703}", 124),
                "down" => ("\u{f701}", 125),
                "up" => ("\u{f700}", 126),
                "f5" => ("\u{f708}", 96),
                other => (other, 0),
            };
            key(characters, code, if command { NSEventModifierFlags::Command } else { NSEventModifierFlags::empty() });
        }
        "size" => {
            let Some((w, h)) = pair() else { return };
            window.setFrame_display(NSRect::new(window.frame().origin, NSSize::new(w, h)), true);
        }
        _ => {
            // The page's own scroll view is the tallest one right of the sidebar.
            let mut views: Vec<Retained<NSView>> = window.contentView().into_iter().collect();
            while let Some(view) = views.pop() {
                views.extend(view.subviews().iter());
                if let Some(scroll) = view.downcast_ref::<NSScrollView>().filter(|s| s.frame().size.width > 300.0)
                    && let Some(content) = scroll.documentView()
                {
                    let end = if content.isFlipped() { content.frame().size.height } else { 0.0 };
                    content.scrollPoint(NSPoint::new(0.0, end));
                }
            }
        }
    }
}

#[repr(C)]
struct CGImage([u8; 0]);

// SAFETY: this is how Objective-C describes a CGImageRef.
unsafe impl RefEncode for CGImage {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

/// Every window of the app, menus included, as they lie on the screen; only the menu bar item is left out.
fn photograph_all(file: &Path) {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowListCopyWindowInfo(options: u32, window: u32) -> *mut NSArray<NSDictionary<NSString, AnyObject>>;
        fn CGWindowListCreateImageFromArray(bounds: NSRect, windows: *const AnyObject, options: u32) -> *mut CGImage;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFArrayCreate(allocator: *const AnyObject, values: *const usize, count: isize, callbacks: *const AnyObject) -> *const AnyObject;
    }
    const ON_SCREEN: u32 = 1;
    const MENU_BAR_LEVEL: i64 = 25;
    // SAFETY: the functions have these types; the list and the image are owned by the caller. The array holds
    // plain window numbers, which is what CGWindowListCreateImageFromArray expects.
    unsafe {
        let Some(list) = Retained::from_raw(CGWindowListCopyWindowInfo(ON_SCREEN, 0)) else { return };
        let mut ids: Vec<usize> = Vec::new();
        for info in &list {
            let number = |key| info.objectForKey(key).and_then(|v| v.downcast::<NSNumber>().ok()).map_or(-1, |n| n.as_i64());
            if number(ns_string!("kCGWindowOwnerPID")) == i64::from(std::process::id()) && number(ns_string!("kCGWindowLayer")) != MENU_BAR_LEVEL {
                ids.push(number(ns_string!("kCGWindowNumber")) as usize);
            }
        }
        let windows = CFArrayCreate(std::ptr::null(), ids.as_ptr(), ids.len() as isize, std::ptr::null());
        let everything = NSRect::new(NSPoint::new(f64::INFINITY, f64::INFINITY), NSSize::ZERO);
        let image = CGWindowListCreateImageFromArray(everything, windows, 0);
        if image.is_null() {
            println!("no picture for {}", file.display());
            return;
        }
        let bitmap: Retained<NSBitmapImageRep> = msg_send![NSBitmapImageRep::alloc(), initWithCGImage: image];
        if let Some(png) = bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) {
            let _ = std::fs::write(file, png.to_vec());
            println!("{} ({} windows)", file.display(), ids.len());
        }
    }
}

/// The sheet if there's one, else the window or the open menu bar summary.
fn photograph(owner: &App, file: &Path) {
    let popover = owner.status().filter(|s| s.is_open()).and_then(|s| s.window_number());
    let window = owner.window().map(|w| w.window().attachedSheet().map_or(w.window().windowNumber(), |s| s.windowNumber()));
    if let Some(id) = popover.or(window) {
        let _ = std::process::Command::new("/usr/sbin/screencapture").args(["-x", "-o", &format!("-l{id}")]).arg(file).status();
        println!("{}", file.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only decides; nothing is deleted here.
    #[test]
    fn confirms_only_made_up_files() {
        let fake = std::env::temp_dir().join(format!("zym-tour-{}", std::process::id()));
        let (inside, real) = (fake.join("Applications/Foo.app"), Path::new("/Users/someone"));
        std::fs::create_dir_all(&inside).unwrap();
        let outside = PathBuf::from("/Applications");
        assert!(all_made_up(&fake, real, &[inside.clone()]));
        assert!(!all_made_up(&fake, real, &[inside.clone(), outside.clone()]));
        assert!(!all_made_up(&fake, real, &[outside]));
        assert!(!all_made_up(&fake, real, &[]));
        assert!(!all_made_up(&fake, real, &[fake.clone()]));
        assert!(!all_made_up(&fake, real, &[inside.join("../../../..")]));
        assert!(!all_made_up(&fake, &fake.canonicalize().unwrap(), &[inside]));
        std::fs::remove_dir_all(&fake).unwrap();
    }
}
