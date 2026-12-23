//! `ZyManager --clean <id>` cleans one cache without opening the window, in the same steps as the app.

use crate::core::caches::{CATALOG, CacheItem};
use crate::core::{cleaner, disk_usage, tilde};
use crate::fmt;
use crate::i18n::l;

/// The exit code: 0 cleaned, 1 something failed, 2 there's no such item.
pub fn clean(id: &str) -> i32 {
    let Some(item) = CATALOG.iter().find(|i| i.id == id) else {
        let known: Vec<&str> = CATALOG.iter().map(|i| i.id).collect();
        println!("{}: {id}. {}: {}", l("Bilinmeyen öğe", "Unknown item"), l("Geçerli öğeler", "Valid items"), known.join(", "));
        return 2;
    };
    let paths = item.locate();
    let shown: Vec<String> = paths.iter().map(|p| tilde(p)).collect();
    println!("{}: {} · {}", item.name.get(), size(item), shown.join(", "));
    let failures = cleaner::clean(item, &paths, false);
    for failure in &failures {
        println!("{}: {failure}", l("Hata", "Error"));
    }
    println!("{}: {}", l("Kalan", "Remaining"), size(item));
    i32::from(!failures.is_empty())
}

fn size(item: &CacheItem) -> String {
    fmt::file_size(disk_usage::measure(&item.locate()).iter().sum())
}

#[cfg(test)]
mod tests {
    #[test]
    fn refuses_unknown_items() {
        assert_eq!(super::clean("no.such.item"), 2);
    }
}
