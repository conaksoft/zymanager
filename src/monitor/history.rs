//! App history: what each app has used since recording began. macOS keeps no such list for apps to read,
//! so ZyManager records it while it is open (the menu bar icon counts as open).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::core::{file_name, home};
use crate::monitor::groups::friendly_name;
use crate::monitor::processes::{Process, Usage};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppUsage {
    pub name: String,
    /// The .app, when it is one.
    pub bundle: Option<PathBuf>,
    pub usage: Usage,
}

pub struct History {
    pub since: SystemTime,
    pub apps: HashMap<String, AppUsage>,
    file: PathBuf,
    saved: Instant,
    dirty: bool,
}

const SAVE_EVERY: Duration = Duration::from_secs(60);

impl History {
    pub fn load() -> History {
        History::from_file(home().join("Library/Application Support/ZyManager/history.json"))
    }

    fn from_file(file: PathBuf) -> History {
        let mut history = History { since: SystemTime::now(), apps: HashMap::new(), file, saved: Instant::now(), dirty: false };
        let json = std::fs::read(&history.file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        if let Some(json) = json {
            history.since = UNIX_EPOCH + Duration::from_secs(json["since"].as_u64().unwrap_or(0));
            for (key, v) in json["apps"].as_object().into_iter().flatten() {
                // Far above anything real, but sums of a damaged file's figures still fit.
                let n = |k: &str| v[k].as_u64().unwrap_or(0).min(1 << 50);
                let app = AppUsage {
                    name: v["name"].as_str().unwrap_or(key).to_string(),
                    bundle: v["app"].as_bool().unwrap_or(false).then(|| PathBuf::from(key)),
                    usage: Usage { cpu: n("cpu"), gpu: n("gpu"), disk: n("disk"), received: n("received"), sent: n("sent") },
                };
                history.apps.insert(key.clone(), app);
            }
        }
        history
    }

    pub fn add(&mut self, processes: &[Process]) {
        let by_pid: HashMap<i32, &Process> = processes.iter().map(|p| (p.pid, p)).collect();
        for p in processes.iter().filter(|p| p.used != Usage::default()) {
            // Helpers count towards their app.
            let owner = by_pid.get(&p.info.responsible).copied().unwrap_or(p);
            let (key, name) = match &owner.info.bundle {
                Some(bundle) => (bundle.to_string_lossy().into_owned(), file_name(&bundle.with_extension(""))),
                None => (owner.info.name.clone(), friendly_name(&owner.info.name)),
            };
            let app = self.apps.entry(key).or_insert_with(|| AppUsage { name, bundle: owner.info.bundle.clone(), ..Default::default() });
            app.usage.cpu += p.used.cpu;
            app.usage.gpu += p.used.gpu;
            app.usage.disk += p.used.disk;
            app.usage.received += p.used.received;
            app.usage.sent += p.used.sent;
            self.dirty = true;
        }
        if self.saved.elapsed() > SAVE_EVERY {
            self.save();
        }
    }

    pub fn clear(&mut self) {
        self.apps.clear();
        self.since = SystemTime::now();
        self.dirty = true;
        self.save();
    }

    pub fn save(&mut self) {
        self.saved = Instant::now();
        if !self.dirty {
            return;
        }
        // Thousands of short-lived command-line tools would bloat the file; keep the ones that mattered.
        if self.apps.len() > 600 {
            let mut keys: Vec<(u64, String)> = self.apps.iter().filter(|(_, a)| a.bundle.is_none()).map(|(k, a)| (a.usage.cpu, k.clone())).collect();
            keys.sort_unstable();
            let drop: HashSet<String> = keys.into_iter().take(self.apps.len() - 500).map(|(_, k)| k).collect();
            self.apps.retain(|k, _| !drop.contains(k));
        }
        let apps: serde_json::Map<String, Value> = self
            .apps
            .iter()
            .map(|(key, a)| {
                let u = &a.usage;
                (key.clone(), json!({ "name": a.name, "app": a.bundle.is_some(), "cpu": u.cpu, "gpu": u.gpu, "disk": u.disk, "received": u.received, "sent": u.sent }))
            })
            .collect();
        let since = self.since.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let text = json!({ "since": since, "apps": apps }).to_string();
        // Written next to the old file and swapped in, so a crash can't leave half a file behind.
        let temporary = self.file.with_extension("tmp");
        let written = self.file.parent().map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&temporary, text))
            .and_then(|()| std::fs::rename(&temporary, &self.file));
        self.dirty = written.is_err();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::processes::ProcessInfo;
    use std::sync::Arc;

    #[test]
    fn sums_per_app_and_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("zym-hist-{}", std::process::id()));
        let file = dir.join("history.json");
        let process = |pid, responsible, name: &str, bundle: Option<&str>, cpu| Process {
            pid,
            info: Arc::new(ProcessInfo { name: name.into(), bundle: bundle.map(PathBuf::from), responsible, ..Default::default() }),
            used: Usage { cpu, received: 10, ..Default::default() },
            ..Default::default()
        };
        let list = [
            process(1, 1, "Foo", Some("/Applications/Foo.app"), 100),
            process(2, 1, "helper", None, 50),
            process(3, 3, "node", None, 7),
        ];
        let mut h = History::from_file(file.clone());
        h.add(&list);
        h.add(&list);
        h.save();
        let again = History::from_file(file);
        assert_eq!(again.apps["/Applications/Foo.app"].usage, Usage { cpu: 300, received: 40, ..Default::default() });
        assert_eq!(again.apps["/Applications/Foo.app"].bundle.as_deref(), Some(std::path::Path::new("/Applications/Foo.app")));
        assert_eq!(again.apps["node"].name, "Node.js (node)");
        assert_eq!(again.apps.len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
