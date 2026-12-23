//! Full Disk Access: one permission instead of a prompt per folder.
//!
//! Without it macOS asks separately for Desktop, Documents, Downloads and external disks, and for other
//! apps' containers it asks again on every launch. Until it is granted the app stays out of those places
//! entirely, so no prompt ever appears.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::{home, shell};

pub const PROBE_FLAG: &str = "--probe-full-disk-access";

/// Files only readable with Full Disk Access. Trying to open one never shows a prompt; it also makes
/// macOS list the app in System Settings.
fn witnesses() -> [PathBuf; 2] {
    let db = "Library/Application Support/com.apple.TCC/TCC.db";
    [home().join(db), Path::new("/").join(db)]
}

pub fn full_disk_access() -> bool {
    witnesses().iter().any(|p| File::open(p).is_ok())
}

/// macOS decides per process, so the running app doesn't notice that the switch was turned on.
/// A fresh copy of the program does; this is how the setup screen knows when to offer the restart.
pub fn granted_for_new_process() -> bool {
    std::env::current_exe()
        .and_then(|exe| Command::new(exe).arg(PROBE_FLAG).status())
        .is_ok_and(|s| s.success())
}

pub fn open_settings() {
    let _ = shell::spawn("/usr/bin/open", &["x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"]);
}

/// Places that would make macOS ask for permission one by one.
pub fn is_protected(path: &Path) -> bool {
    if path.starts_with("/Volumes") {
        return true;
    }
    let Ok(rest) = path.strip_prefix(home()) else { return false };
    const PROTECTED: [&str; 12] = [
        "Desktop",
        "Documents",
        "Downloads",
        "Pictures",
        "Music",
        "Movies",
        ".Trash",
        "Library/Containers",
        "Library/Group Containers",
        "Library/Mobile Documents",
        "Library/CloudStorage",
        "Library/Application Support/com.apple.TCC",
    ];
    // Scanning the home folder itself would walk into them too.
    rest.as_os_str().is_empty() || PROTECTED.iter().any(|p| rest.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_protected_places() {
        assert!(is_protected(&home().join("Desktop/FullProjects")));
        assert!(is_protected(Path::new("/Volumes/SSD/x")));
        assert!(is_protected(&home()));
        assert!(is_protected(&home().join("Library/Containers/com.foo")));
        assert!(!is_protected(&home().join(".gradle/caches")));
        assert!(!is_protected(&home().join("Library/Caches/Homebrew")));
        assert!(!is_protected(Path::new("/Applications")));
    }
}
