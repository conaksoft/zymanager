//! ZyManager: task manager, storage cleaner and app uninstaller for macOS.

mod core;
mod fmt;
mod i18n;
mod monitor;
mod settings;
mod ui;

use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == core::permissions::PROBE_FLAG) {
        std::process::exit(if core::permissions::full_disk_access() { 0 } else { 1 });
    }
    i18n::load();
    if let Some(i) = args.iter().position(|a| a == "--clean") {
        std::process::exit(core::command_line::clean(args.get(i + 1).map_or("", |id| id)));
    }
    let mtm = MainThreadMarker::new().expect("main runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = ui::delegate::Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
