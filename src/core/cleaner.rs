//! Deleting folders, or moving them to the Trash.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use objc2_foundation::{NSFileManager, NSString, NSURL};

use crate::core::caches::CacheItem;
use crate::core::{home, shell, tilde};

/// A last check before anything is deleted: never a top-level place such as the home folder, ~/Library
/// or ~/Library/Caches, whatever a caller asks for.
///
/// The home folder is a parameter so tests can use a made-up one and never point at real files.
pub fn is_removable_from(home: &Path, path: &Path) -> bool {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    let depth = path.components().count() - 1; // without the leading "/"
    if let Ok(rest) = path.strip_prefix(home) {
        let parts: Vec<_> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        return match parts.first().map(String::as_str) {
            None => false,
            // ~/Library/<folder>/<item> is the shallowest thing that belongs to one app or tool.
            Some("Library") => parts.len() >= 3,
            Some(_) => parts.len() >= 2,
        };
    }
    if path.starts_with("/Volumes") {
        return depth >= 4; // /Volumes/<disk>/<folder>/<item>
    }
    // Apps in /Applications; everything else outside the home folder is off limits.
    path.starts_with("/Applications") && depth >= 2
}

/// Returns one line per item that couldn't be removed.
/// Moving to the Trash frees no space until the Trash is emptied.
pub fn remove(paths: &[PathBuf], to_trash: bool) -> Vec<String> {
    remove_from(&home(), paths, to_trash)
}

fn remove_from(home: &Path, paths: &[PathBuf], to_trash: bool) -> Vec<String> {
    let mut failures = Vec::new();
    for path in paths {
        let result = if !is_removable_from(home, path) {
            Err(crate::i18n::l("korunan bir yer, silinmedi", "protected location, not deleted").to_string())
        } else if path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            Ok(()) // somebody was faster
        } else if to_trash {
            trash(path)
        } else {
            delete(path).map_err(|e| e.to_string())
        };
        if let Err(e) = result {
            failures.push(format!("{}: {e}", tilde(path)));
        }
    }
    failures
}

fn delete(path: &Path) -> std::io::Result<()> {
    if path.symlink_metadata()?.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }
}

fn trash(path: &Path) -> Result<(), String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| e.localizedDescription().to_string())
}

pub fn clean(item: &CacheItem, paths: &[PathBuf], to_trash: bool) -> Vec<String> {
    match item.command {
        Some((program, args)) => {
            let out = shell::run(program, args);
            if out.ok { Vec::new() } else { vec![format!("{}: {}", item.name.get(), out.text.trim())] }
        }
        None => remove(paths, to_trash),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paths only; nothing here touches the disk.
    #[test]
    fn refuses_top_level_places() {
        let home = Path::new("/Users/someone");
        let ok = |p: &str| is_removable_from(home, Path::new(p));
        for p in ["/", "/Applications", "/System/Library/Caches/x", "/usr/local/bin/x", "/Users/other/x/y", "/Volumes/SSD", "/Volumes/SSD/a"] {
            assert!(!ok(p), "{p}");
        }
        for p in ["", "/Library", "/Library/Caches", "/Library/Application Support", "/Desktop", "/.gradle", "/Desktop/../Documents/x"] {
            assert!(!ok(&format!("/Users/someone{p}")), "{p}");
        }
        for p in ["/.gradle/caches", "/Library/Caches/Homebrew", "/Desktop/app/node_modules", "/Library/Preferences/com.foo.plist"] {
            assert!(ok(&format!("/Users/someone{p}")), "{p}");
        }
        assert!(ok("/Applications/Foo.app"));
        assert!(ok("/Volumes/SSD/proj/node_modules"));
    }

    /// Deletes only inside a fresh temporary folder that stands in for the home folder.
    #[test]
    fn deletes_only_what_it_is_given() {
        let fake_home = std::env::temp_dir().join(format!("zym-home-{}", std::process::id()));
        std::fs::create_dir_all(fake_home.join(".tool/cache/inner")).unwrap();
        std::fs::create_dir_all(fake_home.join("Library/Caches/one")).unwrap();
        std::fs::write(fake_home.join(".tool/cache/inner/f"), "x").unwrap();
        std::fs::write(fake_home.join(".tool/keep"), "x").unwrap();

        let gone = [fake_home.join(".tool/cache"), fake_home.join(".tool/already-gone")];
        assert!(remove_from(&fake_home, &gone, false).is_empty());
        assert!(remove_from(&fake_home, &gone, true).is_empty(), "nothing left to move to the Trash");
        assert!(!fake_home.join(".tool/cache").exists() && fake_home.join(".tool/keep").exists());

        assert_eq!(remove_from(&fake_home, &[fake_home.join("Library/Caches")], false).len(), 1);
        assert!(fake_home.join("Library/Caches/one").exists(), "a top-level folder must survive");
        std::fs::remove_dir_all(&fake_home).unwrap();
    }
}
