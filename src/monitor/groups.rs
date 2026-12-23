//! Processes gathered under the app they work for, the way Task Manager's Processes page shows them.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::core::file_name;
use crate::i18n::l;
use crate::monitor::processes::{Process, State};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Section {
    Apps,
    Background,
    System,
}

impl Section {
    pub const ALL: [Section; 3] = [Section::Apps, Section::Background, Section::System];

    pub fn title(self) -> &'static str {
        match self {
            Section::Apps => l("Uygulamalar", "Apps"),
            Section::Background => l("Arka plan işlemleri", "Background processes"),
            Section::System => l("macOS işlemleri", "macOS processes"),
        }
    }
}

/// What the workspace knows about an app with a window, by process id.
#[derive(Clone, Debug)]
pub struct RunningApp {
    pub name: String,
    pub path: Option<PathBuf>,
    pub not_responding: bool,
}

/// Sums over a group, or one process' own figures.
#[derive(Clone, Copy, Debug, Default)]
pub struct Load {
    pub cpu: f32,
    pub memory: u64,
    pub disk: f64,
    pub network: f64,
    pub gpu: f32,
    pub watts: f32,
}

impl Load {
    pub fn of(p: &Process) -> Load {
        Load { cpu: p.cpu, memory: p.memory, disk: p.disk(), network: p.network(), gpu: p.gpu, watts: p.watts }
    }

    pub fn add(&mut self, other: Load) {
        self.cpu += other.cpu;
        self.memory += other.memory;
        self.disk += other.disk;
        self.network += other.network;
        self.gpu += other.gpu;
        self.watts += other.watts;
    }
}

#[derive(Clone, Debug)]
pub struct Group {
    /// The process that leads the group; its pid identifies the group.
    pub leader: i32,
    pub name: String,
    pub bundle: Option<PathBuf>,
    pub section: Section,
    pub load: Load,
    /// Indexes into the process list, the leader first.
    pub members: Vec<usize>,
    pub not_responding: bool,
    pub suspended: bool,
    pub efficient: bool,
}

/// Names people recognise for common developer tools.
pub fn friendly_name(executable: &str) -> String {
    if executable.starts_with("qemu-system") {
        return format!("{} ({executable})", l("Android Emülatörü", "Android Emulator"));
    }
    match executable {
        "node" => "Node.js (node)".into(),
        "dart" | "dartaotruntime" | "dartvm" => format!("Dart / Flutter ({executable})"),
        "java" => "Java (Gradle / Android Studio)".into(),
        "php" | "php-fpm" => format!("PHP ({executable})"),
        "Python" | "python3" => format!("Python ({executable})"),
        _ => executable.into(),
    }
}

/// The name shown for a process: its app's name for the app's main program, its own otherwise.
pub fn display_name(p: &Process) -> String {
    match &p.info.bundle {
        Some(bundle) if p.info.path.parent().is_some_and(|dir| dir == bundle.join("Contents/MacOS")) => file_name(&bundle.with_extension("")),
        _ => friendly_name(&p.info.name),
    }
}

/// The process whose group `p` belongs to.
fn leader_of(p: &Process, processes: &[Process], index: &HashMap<i32, usize>, apps: &HashMap<i32, RunningApp>) -> i32 {
    let mut current = p;
    for _ in 0..8 {
        // An app with its own window stays on its own even if another app started it.
        if apps.contains_key(&current.pid) {
            break;
        }
        let responsible = current.info.responsible;
        let next = if responsible != current.pid {
            index.get(&responsible)
        } else if current.info.bundle.is_some() {
            // Some apps start helpers that macOS lists as their own owner; the same .app gives them away.
            index.get(&current.parent).filter(|&&i| processes[i].info.bundle == current.info.bundle)
        } else {
            None
        };
        match next {
            Some(&i) if processes[i].pid != current.pid => current = &processes[i],
            _ => break,
        }
    }
    current.pid
}

/// Sorted by the leader's pid.
pub fn build(processes: &[Process], apps: &HashMap<i32, RunningApp>) -> Vec<Group> {
    let index: HashMap<i32, usize> = processes.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    let mut members: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, p) in processes.iter().enumerate() {
        members.entry(leader_of(p, processes, &index, apps)).or_default().push(i);
    }
    let mut groups: Vec<Group> = members
        .into_iter()
        .map(|(leader, mut members)| {
            let main = &processes[index[&leader]];
            // Heaviest helpers first, after the leader.
            members.sort_by_key(|&i| (processes[i].pid != leader, std::cmp::Reverse(processes[i].memory)));
            let app = apps.get(&leader);
            let mut load = Load::default();
            members.iter().for_each(|&i| load.add(Load::of(&processes[i])));
            Group {
                leader,
                name: app.map(|a| a.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| display_name(main)),
                bundle: app.and_then(|a| a.path.clone()).or_else(|| main.info.bundle.clone()),
                section: if app.is_some() {
                    Section::Apps
                } else if main.is_system() {
                    Section::System
                } else {
                    Section::Background
                },
                load,
                not_responding: app.is_some_and(|a| a.not_responding),
                suspended: main.state == State::Suspended,
                efficient: main.efficient,
                members,
            }
        })
        .collect();
    groups.sort_by_key(|g| g.leader);
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::processes::ProcessInfo;
    use std::sync::Arc;

    fn process(pid: i32, responsible: i32, path: &str, memory: u64) -> Process {
        let path = PathBuf::from(path);
        let info = ProcessInfo {
            name: file_name(&path),
            bundle: crate::core::launch::enclosing_app(&path),
            path,
            uid: 501,
            responsible,
            ..Default::default()
        };
        Process { pid, memory, cpu: 1.0, info: Arc::new(info), ..Default::default() }
    }

    #[test]
    fn groups_helpers_under_their_app() {
        let chrome = "/Applications/Google Chrome.app/Contents";
        let list = [
            process(10, 10, &format!("{chrome}/MacOS/Google Chrome"), 100),
            process(11, 10, &format!("{chrome}/Frameworks/X.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper"), 50),
            process(12, 10, &format!("{chrome}/Frameworks/X.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper"), 70),
            process(20, 20, "/usr/libexec/trustd", 5),
            process(30, 99, "/opt/homebrew/bin/node", 40), // its app is gone
            process(40, 10, "/Applications/Other.app/Contents/MacOS/Other", 9), // started by Chrome, but has a window
            Process { parent: 12, ..process(13, 13, &format!("{chrome}/Frameworks/X.framework/Helpers/GPU.app/Contents/MacOS/GPU"), 3) },
        ];
        let app = |name: &str| RunningApp { name: name.into(), path: None, not_responding: false };
        let apps = HashMap::from([(10, app("Google Chrome")), (40, app("Other"))]);
        let groups = build(&list, &apps);
        let find = |pid| groups.iter().find(|g| g.leader == pid).unwrap();
        assert_eq!(groups.len(), 4);
        assert_eq!((find(10).members.clone(), find(10).load.memory, find(10).section), (vec![0, 2, 1, 6], 223, Section::Apps));
        assert_eq!(find(20).section, Section::System);
        assert_eq!((find(30).section, find(30).name.as_str()), (Section::Background, "Node.js (node)"));
        assert_eq!(find(40).members.len(), 1);
        assert_eq!(display_name(&list[0]), "Google Chrome");
        assert_eq!(display_name(&list[1]), "Google Chrome Helper");
    }
}
