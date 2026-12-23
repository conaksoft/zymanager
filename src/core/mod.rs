//! Storage side of the app: caches, project folders, installed apps, and what macOS lets us read.

pub mod apps;
pub mod caches;
pub mod cleaner;
pub mod command_line;
pub mod disk_usage;
pub mod launch;
pub mod permissions;
pub mod projects;
pub mod shell;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn home() -> PathBuf {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))).clone()
}

/// "~/Library/Caches" instead of the full path.
pub fn tilde(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// Case-insensitive search that also treats Turkish İ/ı like i.
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            'İ' | 'I' | 'ı' => 'i'.to_lowercase(),
            c => c.to_lowercase(),
        })
        .collect()
}

/// Whether a search text (folded) finds something with this name and identifier. Nearly every identifier starts
/// with "com.", so the first part only counts when more of it was typed.
pub fn finds(query: &str, name: &str, id: &str) -> bool {
    let id = fold(id);
    let own = id.split_once('.').map_or(&*id, |(_, rest)| rest);
    fold(name).contains(query) || own.contains(query) || (query.contains('.') && id.contains(query))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_turkish_letters() {
        assert_eq!(fold("İŞLEM"), "işlem");
        assert_eq!(fold("Isı"), fold("ısı"));
        assert!(fold("Google Chrome").contains(&fold("CHROME")));
    }

    #[test]
    fn searches_ignore_the_com_of_identifiers() {
        for yes in ["chrome", "oogle", "com.goo", "helper"] {
            assert!(finds(yes, "Google Chrome", "com.google.Chrome.helper"), "{yes}");
        }
        for no in ["co", "com", "com.apple"] {
            assert!(!finds(no, "Google Chrome", "com.google.Chrome.helper"), "{no}");
        }
        assert!(finds("mos", "", "Mos"));
    }
}
