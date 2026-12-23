//! Developer caches that can be deleted and come back on their own (or, marked "caution", don't).

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use crate::core::{disk_usage, home, shell};
use crate::i18n::{Text, l};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ecosystem {
    Xcode,
    Android,
    Flutter,
    Node,
    Python,
    Php,
    Rust,
    Homebrew,
    Apps,
}

impl Ecosystem {
    pub const ALL: [Ecosystem; 9] = [
        Ecosystem::Xcode,
        Ecosystem::Android,
        Ecosystem::Flutter,
        Ecosystem::Node,
        Ecosystem::Python,
        Ecosystem::Php,
        Ecosystem::Rust,
        Ecosystem::Homebrew,
        Ecosystem::Apps,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Ecosystem::Xcode => "Xcode & iOS",
            Ecosystem::Android => "Android & Gradle",
            Ecosystem::Flutter => "Flutter & Dart",
            Ecosystem::Node => "Node.js / TypeScript",
            Ecosystem::Python => "Python",
            Ecosystem::Php => "PHP",
            Ecosystem::Rust => "Rust",
            Ecosystem::Homebrew => "Homebrew",
            Ecosystem::Apps => l("Editörler & Tarayıcılar", "Editors & Browsers"),
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Ecosystem::Xcode => "hammer",
            Ecosystem::Android => "apps.iphone",
            Ecosystem::Flutter => "bird",
            Ecosystem::Node => "curlybraces",
            Ecosystem::Python => "chevron.left.forwardslash.chevron.right",
            Ecosystem::Php => "server.rack",
            Ecosystem::Rust => "gearshape.2",
            Ecosystem::Homebrew => "mug",
            Ecosystem::Apps => "macwindow",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Safety {
    /// Tools regenerate it automatically or on the next build/install.
    Safe,
    /// Deleting it loses something you may have to recreate by hand.
    Caution,
}

#[derive(Clone, Copy)]
enum Source {
    /// Folders under the home folder.
    Paths(&'static [&'static str]),
    /// Every version folder except the newest.
    OlderVersions(&'static str),
    UnavailableSimulators,
}

pub struct CacheItem {
    pub id: &'static str,
    pub name: Text,
    pub detail: Text,
    pub ecosystem: Ecosystem,
    pub safety: Safety,
    source: Source,
    /// When set, cleanup runs this instead of deleting the folders directly.
    pub command: Option<(&'static str, &'static [&'static str])>,
}

impl CacheItem {
    const fn new(
        id: &'static str,
        ecosystem: Ecosystem,
        safety: Safety,
        name: (&'static str, &'static str),
        detail: (&'static str, &'static str),
        source: Source,
    ) -> CacheItem {
        CacheItem {
            id,
            name: Text::new(name.0, name.1),
            detail: Text::new(detail.0, detail.1),
            ecosystem,
            safety,
            source,
            command: None,
        }
    }

    const fn with_command(mut self, program: &'static str, args: &'static [&'static str]) -> CacheItem {
        self.command = Some((program, args));
        self
    }

    pub fn locate(&self) -> Vec<PathBuf> {
        match self.source {
            Source::Paths(paths) => paths.iter().map(|p| home().join(p)).filter(|p| disk_usage::exists(p)).collect(),
            Source::OlderVersions(dir) => older_versions(&home().join(dir)),
            Source::UnavailableSimulators => unavailable_simulators(),
        }
    }
}

use Ecosystem::*;
use Safety::*;
use Source::*;

pub static CATALOG: &[CacheItem] = &[
    // Xcode & iOS
    CacheItem::new("xcode.derived", Xcode, Safe, ("DerivedData", "DerivedData"),
        ("Xcode build çıktıları. Bir sonraki derlemede yeniden oluşur.",
         "Xcode build output. Recreated on the next build."),
        Paths(&["Library/Developer/Xcode/DerivedData"])),
    CacheItem::new("xcode.devicesupport", Xcode, Safe, ("Cihaz destek dosyaları", "Device support files"),
        ("Bağladığın iPhone/Watch sürümleri için semboller. Cihaz tekrar bağlanınca iner.",
         "Symbols for the iPhone/Watch versions you connected. Downloaded again when the device reconnects."),
        Paths(&["Library/Developer/Xcode/iOS DeviceSupport", "Library/Developer/Xcode/watchOS DeviceSupport",
                "Library/Developer/Xcode/tvOS DeviceSupport"])),
    CacheItem::new("xcode.simcaches", Xcode, Safe, ("Simülatör önbelleği", "Simulator cache"),
        ("CoreSimulator dyld ve runtime önbellekleri. Simülatör açılınca yeniden oluşur.",
         "CoreSimulator dyld and runtime caches. Recreated when a simulator starts."),
        Paths(&["Library/Developer/CoreSimulator/Caches"])),
    CacheItem::new("xcode.unavailablesims", Xcode, Safe, ("Kullanılamayan simülatörler", "Unavailable simulators"),
        ("Runtime'ı silinmiş, artık açılamayan simülatör cihazları.",
         "Simulator devices whose runtime was removed and that can no longer start."),
        UnavailableSimulators).with_command("/usr/bin/xcrun", &["simctl", "delete", "unavailable"]),
    CacheItem::new("xcode.cache", Xcode, Safe, ("Xcode önbelleği", "Xcode cache"),
        ("Xcode'un genel önbelleği.", "Xcode's general cache."),
        Paths(&["Library/Caches/com.apple.dt.Xcode"])),
    CacheItem::new("xcode.cocoapods", Xcode, Safe, ("CocoaPods önbelleği", "CocoaPods cache"),
        ("İndirilmiş pod'lar. `pod install` tekrar indirir.", "Downloaded pods. `pod install` downloads them again."),
        Paths(&["Library/Caches/CocoaPods"])),
    CacheItem::new("xcode.archives", Xcode, Caution, ("Xcode arşivleri", "Xcode archives"),
        ("Yayınladığın sürümlerin arşivleri. Crash loglarını çözmek için dSYM içerir.",
         "Archives of the builds you shipped. They contain the dSYMs needed to symbolicate crash logs."),
        Paths(&["Library/Developer/Xcode/Archives"])),
    // Android & Gradle
    CacheItem::new("gradle.caches", Android, Safe, ("Gradle önbelleği", "Gradle cache"),
        ("İndirilen bağımlılıklar ve build önbelleği. Android Studio kapalıyken temizle.",
         "Downloaded dependencies and build cache. Clean it while Android Studio is closed."),
        Paths(&[".gradle/caches"])),
    CacheItem::new("gradle.wrapper", Android, Safe, ("Gradle sürümleri", "Gradle distributions"),
        ("Wrapper ile inen Gradle dağıtımları. Projede kullanılan sürüm tekrar iner.",
         "Gradle distributions downloaded by the wrapper. The version a project uses is downloaded again."),
        Paths(&[".gradle/wrapper/dists"])),
    CacheItem::new("gradle.daemon", Android, Safe, ("Gradle daemon logları", "Gradle daemon logs"),
        ("Eski daemon log dosyaları.", "Old daemon log files."),
        Paths(&[".gradle/daemon"])),
    CacheItem::new("android.cache", Android, Safe, ("Android önbelleği", "Android cache"),
        ("SDK manager önbelleği.", "SDK manager cache."),
        Paths(&[".android/cache"])),
    CacheItem::new("android.oldndk", Android, Safe, ("Eski NDK sürümleri", "Old NDK versions"),
        ("En yeni NDK dışındaki sürümler. Eski bir proje bunu isterse tekrar iner.",
         "Every NDK version except the newest. Downloaded again if an older project needs it."),
        OlderVersions("Library/Android/sdk/ndk")),
    CacheItem::new("android.oldbuildtools", Android, Safe, ("Eski build-tools sürümleri", "Old build-tools versions"),
        ("En yeni build-tools dışındaki sürümler.", "Every build-tools version except the newest."),
        OlderVersions("Library/Android/sdk/build-tools")),
    CacheItem::new("android.avd", Android, Caution, ("Android emülatörleri", "Android emulators"),
        ("Emülatör cihazları ve içlerindeki veriler. Device Manager'dan yeniden oluşturman gerekir.",
         "Emulator devices and the data inside them. You have to recreate them in Device Manager."),
        Paths(&[".android/avd"])),
    CacheItem::new("android.systemimages", Android, Caution, ("Emülatör sistem imajları", "Emulator system images"),
        ("Emülatörlerin kullandığı Android imajları. Emülatör kullanmıyorsan silinebilir.",
         "Android images used by emulators. Safe to remove if you don't use emulators."),
        Paths(&["Library/Android/sdk/system-images"])),
    // Flutter & Dart
    CacheItem::new("pub.hosted", Flutter, Safe, ("Pub paket önbelleği", "Pub package cache"),
        ("pub.dev'den inen paketler. `flutter pub get` tekrar indirir.",
         "Packages downloaded from pub.dev. `flutter pub get` downloads them again."),
        Paths(&[".pub-cache/hosted", ".pub-cache/git", ".pub-cache/_temp"])),
    // Node.js
    CacheItem::new("node.npm", Node, Safe, ("npm önbelleği", "npm cache"),
        ("npm'in indirme önbelleği. `npm install` tekrar indirir.",
         "npm's download cache. `npm install` downloads packages again."),
        Paths(&[".npm/_cacache", ".npm/_npx", ".npm/_logs"])),
    CacheItem::new("node.yarn", Node, Safe, ("Yarn önbelleği", "Yarn cache"),
        ("Yarn'ın paket önbelleği.", "Yarn's package cache."),
        Paths(&["Library/Caches/Yarn", ".yarn/berry/cache"])),
    CacheItem::new("node.pnpm", Node, Safe, ("pnpm deposu", "pnpm store"),
        ("pnpm'in paylaşılan paket deposu.", "pnpm's shared package store."),
        Paths(&["Library/pnpm/store", "Library/Caches/pnpm"])),
    CacheItem::new("node.bun", Node, Safe, ("Bun önbelleği", "Bun cache"),
        ("Bun'ın paket önbelleği.", "Bun's package cache."),
        Paths(&[".bun/install/cache"])),
    CacheItem::new("node.browsers", Node, Safe, ("Puppeteer / Playwright tarayıcıları", "Puppeteer / Playwright browsers"),
        ("Test için indirilen Chromium sürümleri. Gerektiğinde tekrar iner.",
         "Chromium builds downloaded for testing. Downloaded again when needed."),
        Paths(&[".cache/puppeteer", "Library/Caches/ms-playwright"])),
    // Python
    CacheItem::new("python.pip", Python, Safe, ("pip önbelleği", "pip cache"),
        ("pip'in indirme ve wheel önbelleği.", "pip's download and wheel cache."),
        Paths(&["Library/Caches/pip", ".cache/pip"])),
    CacheItem::new("python.uv", Python, Safe, ("uv önbelleği", "uv cache"),
        ("uv'nin paket önbelleği.", "uv's package cache."),
        Paths(&[".cache/uv", "Library/Caches/uv"])),
    CacheItem::new("python.poetry", Python, Safe, ("Poetry önbelleği", "Poetry cache"),
        ("Poetry'nin paket önbelleği.", "Poetry's package cache."),
        Paths(&["Library/Caches/pypoetry"])),
    // PHP
    CacheItem::new("php.composer", Php, Safe, ("Composer önbelleği", "Composer cache"),
        ("Composer'ın paket önbelleği. `composer install` tekrar indirir.",
         "Composer's package cache. `composer install` downloads packages again."),
        Paths(&["Library/Caches/composer", ".composer/cache", ".cache/composer"])),
    // Rust
    CacheItem::new("rust.cargo", Rust, Safe, ("Cargo önbelleği", "Cargo cache"),
        ("İndirilmiş crate'ler. `cargo build` tekrar indirir.", "Downloaded crates. `cargo build` downloads them again."),
        Paths(&[".cargo/registry/cache", ".cargo/registry/src", ".cargo/git/db", ".cargo/git/checkouts"])),
    // Homebrew
    CacheItem::new("brew.cache", Homebrew, Safe, ("Homebrew indirmeleri", "Homebrew downloads"),
        ("Kurulumdan sonra kalan indirme dosyaları.", "Download files left over after installs."),
        Paths(&["Library/Caches/Homebrew"])),
    // Editors & browsers
    CacheItem::new("apps.vscode", Apps, Safe, ("VS Code önbelleği", "VS Code cache"),
        ("VS Code'un önbellek ve log klasörleri. Ayarların ve eklentilerin silinmez.",
         "VS Code's cache and log folders. Your settings and extensions are kept."),
        Paths(&["Library/Application Support/Code/Cache", "Library/Application Support/Code/CachedData",
                "Library/Application Support/Code/CachedExtensionVSIXs", "Library/Application Support/Code/logs"])),
    CacheItem::new("apps.cursor", Apps, Safe, ("Cursor önbelleği", "Cursor cache"),
        ("Cursor'ın önbellek ve log klasörleri.", "Cursor's cache and log folders."),
        Paths(&["Library/Application Support/Cursor/Cache", "Library/Application Support/Cursor/CachedData",
                "Library/Application Support/Cursor/logs"])),
    CacheItem::new("apps.chrome", Apps, Safe, ("Chrome önbelleği", "Chrome cache"),
        ("Chrome'un sayfa önbelleği. Chrome kapalıyken temizle; geçmiş ve şifreler silinmez.",
         "Chrome's page cache. Clean it while Chrome is closed; history and passwords are kept."),
        Paths(&["Library/Caches/Google/Chrome"])),
];

/// Splits "34.0.0" / "27.0.12077973" into numbers so 9 sorts before 10.
fn version_order(a: &str, b: &str) -> Ordering {
    let parts = |s: &str| -> Vec<u64> { s.split(|c: char| !c.is_ascii_digit()).filter_map(|p| p.parse().ok()).collect() };
    parts(a).cmp(&parts(b)).then_with(|| a.cmp(b))
}

fn older_versions(dir: &Path) -> Vec<PathBuf> {
    let mut versions: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect();
    versions.sort_by(|a, b| version_order(&crate::core::file_name(a), &crate::core::file_name(b)));
    versions.pop();
    versions
}

fn unavailable_simulators() -> Vec<PathBuf> {
    // Without Xcode, xcrun would pop up the "install developer tools" dialog.
    if !Path::new("/Applications/Xcode.app").exists() {
        return Vec::new();
    }
    let out = shell::run("/usr/bin/xcrun", &["simctl", "list", "devices", "unavailable", "-j"]);
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&out.text) else { return Vec::new() };
    let devices = home().join("Library/Developer/CoreSimulator/Devices");
    json["devices"]
        .as_object()
        .into_iter()
        .flat_map(|runtimes| runtimes.values())
        .filter_map(|list| list.as_array())
        .flatten()
        .filter_map(|d| d["udid"].as_str())
        .map(|udid| devices.join(udid))
        .filter(|p| disk_usage::exists(p))
        .collect()
}

#[derive(Clone)]
pub struct Entry {
    pub item: &'static CacheItem,
    pub paths: Vec<PathBuf>,
    pub size: u64,
    /// The part of it on the startup disk; ~/.gradle and the like are often links to an external one.
    pub at_home: u64,
}

/// Finds and measures every catalog item. Anything under 1 MB is an empty folder, not worth a row.
pub fn scan() -> Vec<Entry> {
    // The simulator lookup runs a slow tool; the rest is instant.
    let located: Vec<Vec<PathBuf>> = std::thread::scope(|s| {
        let handles: Vec<_> = CATALOG.iter().map(|item| s.spawn(|| item.locate())).collect();
        handles.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    let all: Vec<PathBuf> = located.iter().flatten().cloned().collect();
    let mut sizes = disk_usage::measure(&all).into_iter();
    let home_device = disk_usage::device(&home());
    let entry = |(item, paths): (&'static CacheItem, Vec<PathBuf>)| {
        let (mut size, mut at_home) = (0, 0);
        for (path, bytes) in paths.iter().zip(sizes.by_ref()) {
            size += bytes;
            at_home += if disk_usage::device(path) == home_device { bytes } else { 0 };
        }
        Entry { item, paths, size, at_home }
    };
    CATALOG.iter().zip(located).map(entry).filter(|e| e.size >= 1_000_000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_version() {
        let dir = std::env::temp_dir().join(format!("zym-ver-{}", std::process::id()));
        for v in ["9.0.0", "34.0.0", "35.0.1", "35.0.0", ".hidden"] {
            std::fs::create_dir_all(dir.join(v)).unwrap();
        }
        let old: Vec<String> = older_versions(&dir).iter().map(|p| crate::core::file_name(p)).collect();
        assert_eq!(old, ["9.0.0", "34.0.0", "35.0.0"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn catalog_is_consistent() {
        let mut ids: Vec<_> = CATALOG.iter().map(|i| i.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), CATALOG.len(), "duplicate id");
        for item in CATALOG {
            if let Paths(paths) = item.source {
                for p in paths {
                    assert!(crate::core::cleaner::is_removable_from(&home(), &home().join(p)), "{p} can't be cleaned");
                    assert!(!crate::core::permissions::is_protected(&home().join(p)), "{p} would trigger a prompt");
                }
            }
        }
    }
}
