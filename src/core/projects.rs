//! Dependency and build folders inside the user's projects.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::core::caches::{Ecosystem, Safety};
use crate::core::{disk_usage, file_name, home, permissions};
use crate::settings;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    NodeModules,
    NextBuild,
    DartTool,
    FlutterBuild,
    Gradle,
    Pods,
    ComposerVendor,
    PythonVenv,
    CargoTarget,
    SwiftBuild,
    UnityLibrary,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::NodeModules => "node_modules",
            Kind::NextBuild => ".next",
            Kind::DartTool => ".dart_tool",
            Kind::FlutterBuild => "Flutter build",
            Kind::Gradle => ".gradle",
            Kind::Pods => "Pods",
            Kind::ComposerVendor => "vendor",
            Kind::PythonVenv => "venv",
            Kind::CargoTarget => "Rust target",
            Kind::SwiftBuild => "Swift .build",
            Kind::UnityLibrary => "Unity Library",
        }
    }

    /// What brings the folder back.
    pub fn restore(self) -> &'static str {
        match self {
            Kind::NodeModules => "npm install",
            Kind::NextBuild => "next build",
            Kind::DartTool => "flutter pub get",
            Kind::FlutterBuild => "flutter run / build",
            Kind::Gradle => "Gradle sync",
            Kind::Pods => "pod install",
            Kind::ComposerVendor => "composer install",
            Kind::PythonVenv => "python -m venv + pip install",
            Kind::CargoTarget => "cargo build",
            Kind::SwiftBuild => "swift build",
            Kind::UnityLibrary => crate::i18n::l("Unity yeniden içe aktarır (uzun sürer)", "Unity reimports (slow)"),
        }
    }

    pub fn safety(self) -> Safety {
        match self {
            // A venv needs its package list; a Unity reimport can take a long time on big projects.
            Kind::PythonVenv | Kind::UnityLibrary => Safety::Caution,
            _ => Safety::Safe,
        }
    }

    pub fn ecosystem(self) -> Ecosystem {
        match self {
            Kind::NodeModules | Kind::NextBuild => Ecosystem::Node,
            Kind::DartTool | Kind::FlutterBuild => Ecosystem::Flutter,
            Kind::Gradle => Ecosystem::Android,
            Kind::Pods | Kind::SwiftBuild => Ecosystem::Xcode,
            Kind::ComposerVendor => Ecosystem::Php,
            Kind::PythonVenv => Ecosystem::Python,
            Kind::CargoTarget => Ecosystem::Rust,
            Kind::UnityLibrary => Ecosystem::Apps,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Kind::NodeModules | Kind::NextBuild => "shippingbox",
            Kind::UnityLibrary => "cube",
            _ => self.ecosystem().symbol(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Artifact {
    pub path: PathBuf,
    pub kind: Kind,
    pub project: PathBuf,
    pub last_activity: Option<SystemTime>,
    pub size: u64,
    /// On the startup disk; folders on an external disk don't count towards its free space.
    pub on_home_volume: bool,
}

impl Artifact {
    pub fn project_name(&self) -> String {
        file_name(&self.project)
    }

    /// Not worked on for that long. A project whose activity is unknown doesn't count.
    pub fn is_stale(&self, days: i64) -> bool {
        let limit = Duration::from_secs(days as u64 * 86_400);
        self.last_activity.is_some_and(|d| d.elapsed().is_ok_and(|e| e > limit))
    }

    /// Whether what the scan said still holds: it's the same kind of folder, and an old project hasn't been
    /// worked on since. Looked up again right before deleting.
    pub fn still_holds(&self, days: i64) -> bool {
        let Some(parent) = self.path.parent() else { return false };
        let same = classify(&file_name(&self.path), &self.path, parent) == Some(self.kind);
        same && (!self.is_stale(days) || Artifact { last_activity: activity_of(parent), ..self.clone() }.is_stale(days))
    }
}

const MAX_DEPTH: usize = 7;
/// Folders never walked into while looking for projects.
const SKIPPED: [&str; 8] = [".git", ".svn", ".hg", "Library", ".Trash", ".idea", ".vscode", "DerivedData"];
/// Folders Finder shows as single files.
const PACKAGES: [&str; 9] =
    ["app", "framework", "bundle", "xcodeproj", "xcworkspace", "photoslibrary", "xcarchive", "playground", "plugin"];

pub fn default_roots() -> Vec<PathBuf> {
    ["Desktop", "Documents", "Developer", "Projects", "Code"]
        .iter()
        .map(|d| home().join(d))
        // Only names are checked; nothing inside is opened, so this never prompts.
        .filter(|p| disk_usage::exists(p))
        .collect()
}

pub fn roots() -> Vec<PathBuf> {
    match settings::strings(settings::PROJECT_ROOTS) {
        Some(saved) => saved.into_iter().map(PathBuf::from).collect(),
        None => default_roots(),
    }
}

pub fn set_roots(roots: &[PathBuf]) {
    let paths: Vec<String> = roots.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    settings::set_strings(settings::PROJECT_ROOTS, &paths);
}

/// Whether a folder can be read without macOS asking: with Full Disk Access everything, otherwise what isn't
/// protected and what the user picked by hand.
pub fn is_readable(root: &Path, full_access: bool, picked: &[PathBuf]) -> bool {
    full_access || !permissions::is_protected(root) || picked.iter().any(|p| root.starts_with(p))
}

/// Finds and measures dependency folders, biggest first. Roots that would make macOS ask are left out.
pub fn scan(roots: &[PathBuf], full_access: bool, picked: &[PathBuf]) -> Vec<Artifact> {
    let mut found = Vec::new();
    for root in roots {
        if is_readable(root, full_access, picked) {
            find(&home(), root, &mut found);
        }
    }
    found.sort_by(|a: &Artifact, b| a.path.cmp(&b.path));
    found.dedup_by(|a, b| a.path == b.path); // overlapping roots
    let sizes = disk_usage::measure(&found.iter().map(|a| a.path.clone()).collect::<Vec<_>>());
    for (artifact, size) in found.iter_mut().zip(sizes) {
        artifact.size = size;
    }
    found.sort_by(|a, b| b.size.cmp(&a.size));
    found
}

fn find(home: &Path, root: &Path, found: &mut Vec<Artifact>) {
    // A root may itself be a shortcut to another disk; follow that one, but none below it.
    let Ok(start) = std::fs::canonicalize(root) else { return };
    let home = std::fs::canonicalize(home).unwrap_or_default();
    let on_home_volume = disk_usage::device(&start) == disk_usage::device(&home);
    let mut queue = VecDeque::from([(start, 1)]);
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if dir == home && name.starts_with('.') {
                continue; // tools keep their own things there (.nvm, .cursor…)
            }
            let path = entry.path();
            if let Some(kind) = classify(&name, &path, &dir) {
                found.push(Artifact {
                    project: project_root(&dir),
                    last_activity: activity_of(&dir),
                    path,
                    kind,
                    size: 0,
                    on_home_volume,
                });
                continue;
            }
            let is_package = Path::new(&name).extension().is_some_and(|e| PACKAGES.iter().any(|p| e == *p));
            if depth < MAX_DEPTH && !is_package && !SKIPPED.contains(&name.as_str()) {
                queue.push_back((path, depth + 1));
            }
        }
    }
}

fn classify(name: &str, path: &Path, parent: &Path) -> Option<Kind> {
    let beside = |file: &str| parent.join(file).exists();
    match name {
        // Without one it isn't a project's: npm keeps globally installed tools in "lib/node_modules".
        "node_modules" => beside("package.json").then_some(Kind::NodeModules),
        ".dart_tool" => beside("pubspec.yaml").then_some(Kind::DartTool),
        ".next" => beside("package.json").then_some(Kind::NextBuild),
        "build" => beside("pubspec.yaml").then_some(Kind::FlutterBuild),
        ".gradle" => ["settings.gradle", "settings.gradle.kts", "build.gradle"].iter().any(|f| beside(f)).then_some(Kind::Gradle),
        "Pods" => beside("Podfile").then_some(Kind::Pods),
        "vendor" => beside("composer.json").then_some(Kind::ComposerVendor),
        "venv" | ".venv" | "env" => path.join("pyvenv.cfg").exists().then_some(Kind::PythonVenv),
        "target" => beside("Cargo.toml").then_some(Kind::CargoTarget),
        ".build" => beside("Package.swift").then_some(Kind::SwiftBuild),
        "Library" => (beside("ProjectSettings/ProjectVersion.txt") && beside("Assets")).then_some(Kind::UnityLibrary),
        _ => None,
    }
}

/// Flutter keeps Pods and .gradle in ios/ and android/; report them under the app's own name.
fn project_root(parent: &Path) -> PathBuf {
    let platform = matches!(file_name(parent).as_str(), "ios" | "android" | "macos");
    match parent.parent() {
        Some(up) if platform && (up.join("pubspec.yaml").exists() || up.join("package.json").exists()) => up.to_path_buf(),
        _ => parent.to_path_buf(),
    }
}

/// When the project was last worked on that keeps a dependency folder in `dir`. Work on a Flutter app's Dart
/// code counts for ios/Pods too.
fn activity_of(dir: &Path) -> Option<SystemTime> {
    last_activity(dir).max(last_activity(&project_root(dir)))
}

/// Roughly when a folder was last worked on: the newest change among its top level and usual source folders,
/// ignoring generated ones.
fn last_activity(project: &Path) -> Option<SystemTime> {
    const GENERATED: [&str; 13] = ["node_modules", ".dart_tool", "build", ".gradle", "Pods", "vendor", ".next", ".venv", "venv",
        "target", ".build", "Library", ".DS_Store"];
    let mut newest = None;
    for dir in ["", "lib", "src", "app", "pages", "components", "test", "Assets"] {
        for entry in std::fs::read_dir(project.join(dir)).into_iter().flatten().flatten() {
            if GENERATED.contains(&entry.file_name().to_string_lossy().as_ref()) {
                continue;
            }
            newest = newest.max(entry.metadata().and_then(|m| m.modified()).ok());
        }
    }
    newest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_dependency_folders_only_where_they_belong() {
        let root = std::env::temp_dir().join(format!("zym-proj-{}", std::process::id()));
        let make = |p: &str| std::fs::create_dir_all(root.join(p)).unwrap();
        let touch = |p: &str| std::fs::write(root.join(p), vec![0u8; 5000]).unwrap();
        make("web/node_modules/dep/node_modules");
        touch("web/node_modules/dep/index.js");
        touch("web/package.json");
        make("node/lib/node_modules/npm"); // globally installed tools
        make("cache/.dart_tool"); // no pubspec.yaml
        make("flutter/build");
        make("flutter/ios/Pods");
        touch("flutter/pubspec.yaml");
        touch("flutter/ios/Podfile");
        make("notes/build"); // no pubspec.yaml: not a build folder
        make("notes/Library/node_modules"); // Library is never entered
        touch("notes/Library/package.json");
        make("rs/target");
        touch("rs/Cargo.toml");
        make("game/Library");
        make("game/Assets");
        make("game/ProjectSettings");
        touch("game/ProjectSettings/ProjectVersion.txt");
        make("Tool.app/Contents/node_modules"); // inside a package
        touch("Tool.app/Contents/package.json");
        make("a/b/c/d/e/f/g/node_modules"); // deeper than the limit
        touch("a/b/c/d/e/f/g/package.json");

        let mut names: Vec<(String, Kind)> =
            scan(&[root.clone(), root.join("web")], true, &[]).iter().map(|a| (a.project_name(), a.kind)).collect();
        names.sort_by_key(|(n, k)| (n.clone(), k.title()));
        assert_eq!(names, [
            ("flutter".into(), Kind::FlutterBuild),
            ("flutter".into(), Kind::Pods),
            ("game".into(), Kind::UnityLibrary),
            ("rs".into(), Kind::CargoTarget),
            ("web".into(), Kind::NodeModules),
        ]);

        // With the home folder itself as a root, tools' hidden folders stay out, but not hidden ones in a project.
        make(".editor/extension/node_modules");
        touch(".editor/extension/package.json");
        make("web/.storybook/node_modules");
        touch("web/.storybook/package.json");
        let hidden = |home: &Path| {
            let mut found = Vec::new();
            find(home, &root, &mut found);
            let mut names: Vec<String> = found.iter().map(Artifact::project_name).filter(|n| n == "extension" || n == ".storybook").collect();
            names.sort();
            names
        };
        assert_eq!(hidden(&root), [".storybook"]);
        assert_eq!(hidden(Path::new("/nowhere")), [".storybook", "extension"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// What was old at the scan may have been worked on, or replaced, by the time the user presses "Clean".
    #[test]
    fn checks_again_before_deleting() {
        let root = std::env::temp_dir().join(format!("zym-again-{}", std::process::id()));
        std::fs::create_dir_all(root.join("app/ios/Pods")).unwrap();
        std::fs::create_dir_all(root.join("app/lib")).unwrap();
        for file in ["app/pubspec.yaml", "app/ios/Podfile", "app/lib/main.dart"] {
            std::fs::write(root.join(file), "x").unwrap();
        }
        let set_age = |days: u64| {
            let when = SystemTime::now() - Duration::from_secs(days * 86_400);
            for path in ["app/pubspec.yaml", "app/ios/Podfile", "app/lib/main.dart", "app/lib", "app/ios"] {
                std::fs::File::open(root.join(path)).unwrap().set_modified(when).unwrap();
            }
        };
        set_age(60);
        let find = || scan(std::slice::from_ref(&root), true, &[]).pop().unwrap();
        let old = find();
        assert!(old.kind == Kind::Pods && old.is_stale(30) && !old.is_stale(90) && old.still_holds(30));
        assert!(!Artifact { last_activity: None, ..old.clone() }.is_stale(30), "unknown isn't old");
        // Only the Dart code was edited, not the ios folder the Pods are in.
        std::fs::write(root.join("app/lib/main.dart"), "y").unwrap();
        assert!(!old.still_holds(30) && !find().is_stale(30));
        // Somebody who picks a project in use by hand means it.
        assert!(find().still_holds(30));
        std::fs::remove_file(root.join("app/ios/Podfile")).unwrap();
        assert!(!old.still_holds(90), "not a Pods folder any more");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn protected_roots_are_skipped_without_access() {
        assert!(scan(&[home().join("Desktop")], false, &[]).is_empty());
    }
}
