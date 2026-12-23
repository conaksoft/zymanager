//! What the user can do to processes: end, suspend, prioritise, inspect.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use objc2_app_kit::NSRunningApplication;

use crate::core::{home, shell, tilde};
use crate::i18n::l;
use crate::monitor::groups::display_name;
use crate::monitor::processes::{self, Process};
use crate::{fmt, settings, t};
use crate::ui::app::{app, background, open_file, reveal};
use crate::ui::dialogs::{self, Ask};
use crate::ui::state::{Notice, running_app};

/// Ending these logs the user out or isn't possible at all.
const VITAL: [&str; 4] = ["kernel_task", "launchd", "WindowServer", "loginwindow"];

fn own(p: &Process) -> bool {
    p.info.uid == crate::core::launch::uid()
}

/// A process to act on. The start time tells it apart from a new process that got the same number while a
/// menu or question was open.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Target {
    pid: i32,
    started: Option<SystemTime>,
}

impl Target {
    pub fn of(p: &Process) -> Target {
        Target { pid: p.pid, started: p.info.started }
    }

    pub fn is_there(&self) -> bool {
        processes::is_same(self.pid, self.started)
    }
}

/// Ends a process, and with `tree` everything it started. Apps are asked to quit so they can save;
/// other programs get a moment to finish and are then stopped.
pub fn end(pid: i32, tree: bool) {
    let app = app();
    let live = app.live.borrow();
    let Some(p) = live.process(pid).cloned() else { return };
    let name = live.group(pid).map(|g| g.name.clone()).unwrap_or_else(|| display_name(&p));
    if pid <= 1 {
        app.notify(Notice::failed(t!("{name} macOS'un kendisi; sonlandırılamaz.", "{name} is macOS itself and can't be ended.")));
        return;
    }
    let mut pids = if tree { processes::descendants(&live.processes, pid) } else { vec![pid] };
    pids.retain(|p| *p != std::process::id() as i32 && *p > 1);
    pids.reverse(); // children first
    let targets: Vec<Target> = pids.iter().filter_map(|&pid| live.process(pid).map(Target::of)).collect();
    drop(live);

    let is_app = running_app(pid).is_some_and(|a| a.activationPolicy() == objc2_app_kit::NSApplicationActivationPolicy::Regular);
    let foreign = !own(&p);
    let run = {
        let (targets, name) = (targets.clone(), name.clone());
        move || stop(targets.clone(), name.clone(), is_app && !tree, foreign)
    };
    let vital = VITAL.contains(&p.info.name.as_str());
    if is_app && !tree {
        run(); // the app itself asks about unsaved work
    } else if vital || foreign || p.is_system() || settings::bool(settings::CONFIRM_END, true) {
        let mut text = match (vital, foreign || p.is_system()) {
            (true, _) => l("Bu işlem macOS için gerekli. Sonlandırırsan oturumun kapanır ve kaydedilmemiş işlerin kaybolur.",
                           "macOS needs this process. Ending it logs you out and unsaved work is lost.").to_string(),
            (_, true) => l("Bu bir sistem işlemi. macOS çoğunu hemen yeniden başlatır; bazı özellikler o ana kadar çalışmayabilir.",
                           "This is a system process. macOS restarts most of them right away; some features may stop working until then.").to_string(),
            _ => l("Kaydedilmemiş verisi varsa kaybolur.", "Any unsaved data it has will be lost.").to_string(),
        };
        if targets.len() > 1 {
            let n = targets.len();
            text.push_str(&t!(" Başlattıklarıyla birlikte {n} işlem kapanır.", " {n} processes will be closed, including the ones it started."));
        }
        if foreign {
            text.push_str(l(" macOS yönetici parolanı soracak.", " macOS will ask for your administrator password."));
        }
        dialogs::confirm(Ask {
            title: t!("{name} sonlandırılsın mı?", "End {name}?"),
            text,
            button: l("Sonlandır", "End task").into(),
            destructive: true,
            remember: (!vital && !foreign && !p.is_system()).then_some(settings::CONFIRM_END),
        }, run);
    } else {
        run();
    }
}

fn stop(mut targets: Vec<Target>, name: String, polite: bool, as_admin: bool) {
    targets.retain(Target::is_there);
    let pids: Vec<i32> = targets.iter().map(|t| t.pid).collect();
    if polite {
        let Some(&target) = targets.first() else { return };
        if let Some(running) = running_app(target.pid) {
            running.terminate();
        }
        background(move || wait_gone(&pids, Duration::from_secs(8)).is_empty(), move |app, gone| {
            app.monitor.refresh();
            if !gone {
                // Probably showing a "save changes?" question. Not a dialog, which would come up in front of that
                // one with "Force quit" on the Return key.
                app.notify(Notice {
                    still_open: Some(target),
                    ..Notice::failed(t!("{name} hâlâ açık; bir soru soruyor olabilir (ör. değişiklikleri kaydetmek için). Zorla kapatırsan kaydedilmemiş işler kaybolur.",
                                        "{name} is still open. It may be asking something, such as whether to save changes. Forcing it to quit loses unsaved work."))
                });
            }
        });
        return;
    }
    background(
        move || {
            if as_admin {
                let targets: Vec<(i32, String)> = pids.iter().map(|&pid| (pid, start_text(pid))).collect();
                return match shell::run_as_admin(&kill_line(&targets)) {
                    None => Outcome::Cancelled,
                    Some(out) if out.ok => Outcome::check(&pids),
                    Some(out) => Outcome::Failed(out.text.trim().to_string()),
                };
            }
            for pid in &pids {
                unsafe { libc::kill(*pid, libc::SIGTERM) };
            }
            for pid in wait_gone(&pids, Duration::from_millis(2500)) {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            Outcome::check(&pids)
        },
        move |app, outcome| {
            app.monitor.refresh();
            match outcome {
                Outcome::Done => app.notify(Notice::done(t!("{name} sonlandırıldı.", "{name} was ended."))),
                Outcome::Cancelled => {}
                Outcome::Failed(why) => app.notify(Notice::failed(t!("{name} sonlandırılamadı. {why}", "{name} couldn't be ended. {why}"))),
            }
        },
    );
}

/// When a process started, in the words of `ps`.
fn start_text(pid: i32) -> String {
    let out = shell::run("/usr/bin/env", &["LC_ALL=C", "/bin/ps", "-o", "lstart=", "-p", &pid.to_string()]);
    out.text.trim_end_matches('\n').to_string()
}

/// A shell command that ends the processes. The password question may stay open for minutes, so the command
/// itself checks once more that each number still belongs to the process that started then.
fn kill_line(targets: &[(i32, String)]) -> String {
    let send = |signal: &str| -> String {
        let one = |(pid, started): &(i32, String)| {
            let started = shell::quote(started);
            format!("[ \"$(LC_ALL=C /bin/ps -o lstart= -p {pid})\" = {started} ] && /bin/kill -{signal} {pid}; ")
        };
        targets.iter().map(one).collect()
    };
    format!("{}/bin/sleep 1; {}true", send("TERM"), send("KILL"))
}

enum Outcome {
    Done,
    Cancelled,
    Failed(String),
}

impl Outcome {
    fn check(pids: &[i32]) -> Outcome {
        if wait_gone(pids, Duration::from_millis(1500)).is_empty() {
            Outcome::Done
        } else {
            Outcome::Failed(l("İşlem kapanmıyor ya da macOS izin vermiyor.", "It won't close, or macOS doesn't allow it.").into())
        }
    }
}

fn is_running(pid: i32) -> bool {
    let sent = unsafe { libc::kill(pid, 0) } == 0;
    sent || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Waits until the processes are gone; returns the ones that aren't.
fn wait_gone(pids: &[i32], limit: Duration) -> Vec<i32> {
    let start = Instant::now();
    loop {
        let left: Vec<i32> = pids.iter().copied().filter(|p| is_running(*p)).collect();
        if left.is_empty() || start.elapsed() > limit {
            return left;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn force(target: Target) {
    if target.is_there() {
        if let Some(running) = NSRunningApplication::runningApplicationWithProcessIdentifier(target.pid) {
            running.forceTerminate();
        } else {
            unsafe { libc::kill(target.pid, libc::SIGKILL) };
        }
    }
    app().monitor.refresh();
}

/// Not part of macOS and not ZyManager: the Mac may freeze while the Dock or the window server is paused, and
/// a paused ZyManager can't undo it.
pub fn can_suspend(p: &Process) -> bool {
    own(p) && !p.is_system() && !VITAL.contains(&p.info.name.as_str()) && p.pid != std::process::id() as i32
}

/// Pauses processes or lets them go on.
pub fn suspend(targets: &[Target], on: bool) {
    let allowed: Vec<Target> = {
        let app = app();
        let live = app.live.borrow();
        targets.iter().copied().filter(|t| !on || live.process(t.pid).is_some_and(can_suspend)).collect()
    };
    each(&allowed, |pid| pause(pid, on));
}

/// Does something to every process that's still there, and says how many macOS refused it for.
fn each(targets: &[Target], act: impl Fn(i32) -> bool) {
    let app = app();
    let refused = targets.iter().filter(|t| t.is_there() && !act(t.pid)).count();
    if refused > 0 {
        let n = fmt::items(refused, "işlem", "process", "processes");
        app.notify(Notice::failed(t!("macOS buna {n} için izin vermedi.", "macOS didn't allow this for {n}.")));
    }
    app.monitor.refresh();
}

fn pause(pid: i32, on: bool) -> bool {
    unsafe { libc::kill(pid, if on { libc::SIGSTOP } else { libc::SIGCONT }) == 0 }
}

/// Efficiency mode: macOS moves the process to the efficiency cores and gives it less disk time.
pub fn set_efficient(targets: &[Target], on: bool) {
    each(targets, |pid| slow_down(pid, on));
}

fn slow_down(pid: i32, on: bool) -> bool {
    const PRIO_DARWIN_PROCESS: i32 = 4;
    const PRIO_DARWIN_BG: i32 = 0x1000;
    unsafe { libc::setpriority(PRIO_DARWIN_PROCESS, pid as u32, if on { PRIO_DARWIN_BG } else { 0 }) == 0 }
}

/// Task Manager's priority classes as Unix "nice" values.
pub const PRIORITIES: [(i32, &str, &str); 5] =
    [(-10, "Yüksek", "High"), (-5, "Normalin üstü", "Above normal"), (0, "Normal", "Normal"), (8, "Normalin altı", "Below normal"), (19, "Düşük", "Low")];

pub fn priority_title(nice: i32) -> &'static str {
    let (_, tr, en) = match nice {
        ..=-8 => PRIORITIES[0],
        -7..=-1 => PRIORITIES[1],
        0..=3 => PRIORITIES[2],
        4..=13 => PRIORITIES[3],
        _ => PRIORITIES[4],
    };
    l(tr, en)
}

pub fn set_priority(pid: i32, nice: i32) {
    let app = app();
    let Some(p) = app.live.borrow().process(pid).cloned() else { return };
    // Anyone may lower a priority; raising one takes an administrator.
    if own(&p) && nice >= p.nice {
        unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as u32, nice) };
        app.monitor.refresh();
        return;
    }
    background(move || shell::run_as_admin(&format!("/usr/bin/renice {nice} -p {pid}")), |app, out| {
        if let Some(out) = out.filter(|o| !o.ok) {
            app.notify(Notice::failed(out.text.trim().to_string()));
        }
        app.monitor.refresh();
    });
}

/// "Create dump file": a report of what the process is doing, made by macOS's own `sample` tool.
pub fn create_report(pid: i32, name: String) {
    app().notify(Notice::done(t!("{name} 3 saniye boyunca inceleniyor…", "Sampling {name} for 3 seconds…")));
    let file = std::env::temp_dir().join(format!("{}-{pid}.sample.txt", name.replace('/', "-")));
    background(
        move || {
            let out = shell::run("/usr/bin/sample", &[&pid.to_string(), "3", "-file", &file.to_string_lossy()]);
            if file.exists() { Ok(file) } else { Err(out.text.lines().last().unwrap_or_default().to_string()) }
        },
        |app, result| match result {
            Ok(file) => {
                open_file(&file);
                let place = tilde(&file);
                app.notify(Notice::done(t!("Rapor hazır: {place}", "Report ready: {place}")));
            }
            Err(why) => app.notify(Notice::failed(t!("Rapor oluşturulamadı; macOS bu işlemin incelenmesine izin vermiyor olabilir. {why}",
                                                      "The report couldn't be made; macOS may not allow inspecting this process. {why}"))),
        },
    );
}

pub fn show_file(path: PathBuf) {
    if path.as_os_str().is_empty() || !path.exists() {
        app().notify(Notice::failed(l("Dosya konumu bilinmiyor.", "The file location is unknown.").into()));
    } else {
        reveal(&[path]);
    }
}

/// Task Manager's "Run new task": opens apps, files, folders and web addresses, or runs a command.
pub fn run_new_task() {
    app().open_window();
    dialogs::run_task(|text, as_admin| {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        background(move || launch(&text, as_admin).map_err(|why| (text, why)), |app, result| {
            match result {
                Ok(what) => app.notify(Notice::done(what)),
                Err((text, why)) => app.notify(Notice::failed(t!("“{text}” çalıştırılamadı. {why}", "“{text}” couldn't be run. {why}"))),
            }
            app.monitor.refresh();
        });
    });
}

fn launch(text: &str, as_admin: bool) -> Result<String, String> {
    let started = || t!("“{text}” başlatıldı.", "Started “{text}”.");
    // The whole text may be a path, with spaces in it.
    let path = if text == "~" { home() } else { text.strip_prefix("~/").map_or_else(|| PathBuf::from(text), |rest| home().join(rest)) };
    let path = Some(path).filter(|p| p.is_absolute() && p.exists());
    let program = path.as_deref().filter(|p| is_program(p)).map(|p| shell::quote(&p.to_string_lossy()));
    // Folders, documents, apps and web addresses are opened.
    let to_open = match &path {
        Some(p) => program.is_none().then(|| p.to_string_lossy().into_owned()),
        None => (text.contains("://") && !text.contains(char::is_whitespace)).then(|| text.to_string()),
    };
    if !as_admin {
        if let Some(what) = to_open {
            let out = shell::run("/usr/bin/open", &[&what]);
            return if out.ok { Ok(started()) } else { Err(out.text.trim().into()) };
        }
        // "Safari" or "Hesap Makinesi": the name of an app.
        if path.is_none() && !text.contains('/') && shell::run("/usr/bin/open", &["-a", text]).ok {
            return Ok(started());
        }
    } else if to_open.is_some() {
        return Err(l("Yalnızca programlar ve terminal komutları yönetici olarak çalıştırılabilir.", "Only programs and terminal commands can be run as administrator.").into());
    }
    // Anything else is a command line. Check the program exists before running it out of sight.
    let command = program.unwrap_or_else(|| text.to_string());
    let Some(search_path) = find_program(&command) else {
        return Err(if as_admin {
            l("Böyle bir komut bulunamadı. Uygulamalar yönetici olarak açılamaz.", "No such command was found. Apps can't be opened as administrator.")
        } else {
            l("Böyle bir uygulama, dosya ya da komut bulunamadı.", "No such app, file or command was found.")
        }.into());
    };
    let line = background_line(&command, as_admin.then_some(&search_path));
    let out = if as_admin {
        match shell::run_as_admin(&line) {
            None => return Ok(l("Vazgeçildi.", "Cancelled.").into()),
            Some(out) => out,
        }
    } else {
        shell::run("/bin/sh", &["-c", &line])
    };
    match out.text.trim() {
        "" | "0" if out.ok => Ok(started()),
        code if out.ok => Err(t!("Komut hemen bitti ve hata verdi (kod {code}).", "The command ended right away with an error (code {code}).")),
        why => Err(why.into()),
    }
}

/// A program or script, not a document. On disks without Unix permissions every file counts as executable, so
/// that alone doesn't tell; running a text file would execute its lines.
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if !path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) || path.extension().is_some_and(|e| e == "command") {
        return false; // .command files open in Terminal
    }
    let mut start = [0; 4];
    let read = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut start)).is_ok();
    read && (start.starts_with(b"#!") || [0xfeedfacf, 0xcffaedfe, 0xcafebabe, 0xfeedface, 0xcefaedfe].contains(&u32::from_be_bytes(start)))
}

/// Whether a login shell knows a command line's program, and that shell's PATH if so.
fn find_program(command: &str) -> Option<String> {
    // The first word after any NAME=value, without its quotes.
    const LOOK: &str = r#"w=(${(z)1}); while [[ $w[1] == [A-Za-z_]*=* ]]; do shift w; done
        p=${(Q)w[1]}; [[ $p == '~/'* ]] && p=$HOME${p#'~'}; whence -- "$p" >/dev/null && print -r -- "$PATH""#;
    let out = shell::run("/bin/zsh", &["-lc", LOOK, "zsh", command]);
    out.ok.then(|| out.text.lines().last().unwrap_or_default().to_string())
}

/// Starts a command line in the background, in the home folder, and prints its exit code if it ends within a
/// moment. As administrator it only gets the user's PATH: root shouldn't run the shell's startup files.
fn background_line(command: &str, admin_path: Option<&String>) -> String {
    let shell = admin_path.map_or("/bin/zsh -lc".into(), |path| format!("PATH={} /bin/zsh -fc", shell::quote(path)));
    let (home, command) = (shell::quote(&home().to_string_lossy()), shell::quote(command));
    format!("cd {home}; {shell} {command} </dev/null >/dev/null 2>&1 & p=$!; for i in 1 2 3 4 5 6 7 8 9 10; do \
        /bin/sleep 0.1; kill -0 $p 2>/dev/null || {{ wait $p; echo $?; break; }}; done")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_a_real_process_to_end() {
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        assert!(is_running(pid));
        assert_eq!(wait_gone(&[pid], Duration::from_millis(200)), [pid]);
        unsafe { libc::kill(pid, libc::SIGTERM) };
        child.wait().unwrap();
        assert!(wait_gone(&[pid], Duration::from_secs(1)).is_empty());
    }

    #[test]
    fn pauses_and_slows_down_a_real_process() {
        use crate::monitor::processes::{ProcessReader, State};
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        let mut reader = ProcessReader::new();
        let mut look = || reader.read().into_iter().find(|p| p.pid == pid).unwrap();

        let target = Target::of(&look());
        assert!(target.started.is_some() && target.is_there());
        assert!(!Target { started: target.started.map(|s| s - Duration::from_secs(5)), ..target }.is_there());

        assert!(pause(pid, true) && slow_down(pid, true));
        unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as u32, 8) };
        let p = look();
        assert_eq!((p.state, p.efficient, p.nice), (State::Suspended, true, 8));
        assert!(pause(pid, false) && slow_down(pid, false));
        let p = look();
        assert_eq!((p.state, p.efficient), (State::Running, false));

        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!target.is_there());
    }

    #[test]
    fn names_priorities() {
        for (nice, tr, en) in PRIORITIES {
            assert!([tr, en].contains(&priority_title(nice)));
        }
    }

    #[test]
    fn rejects_unknown_commands() {
        assert!(launch("zym-no-such-program --x", false).is_err());
    }

    /// The same command the administrator gets, run without a password on programs started here.
    #[test]
    fn ends_only_the_process_it_was_asked_about() {
        let mut sleepers = [(); 2].map(|()| std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap());
        let [wanted, other] = sleepers.each_ref().map(|c| c.id() as i32);
        // The other one stands for a new process that got the number of an ended one.
        let targets = [(wanted, start_text(wanted)), (other, "Mon Jan  1 00:00:00 2024".into())];
        assert!(shell::run("/bin/sh", &["-c", &kill_line(&targets)]).ok);
        assert!(sleepers[0].try_wait().unwrap().is_some());
        assert!(sleepers[1].try_wait().unwrap().is_none());
        sleepers[1].kill().unwrap();
        sleepers[1].wait().unwrap();
    }

    #[test]
    fn runs_programs_and_command_lines() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("zym run {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, text: &str| {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.to_string_lossy().into_owned()
        };
        let script = file("my tool", "#!/bin/sh\necho \"$1\" >> \"$(dirname \"$0\")/ran\"\n");
        let document = file("notes.txt", "rm something\n");
        assert!(is_program(Path::new(&script)) && is_program(Path::new("/bin/ls")));
        assert!(!is_program(Path::new(&document)) && !is_program(Path::new("/bin")));

        // A path with spaces on its own, and as the first word of a command line.
        assert!(launch(&script, false).is_ok());
        assert!(launch(&format!("X=1 '{script}' 'a b'"), false).is_ok());
        assert_eq!(std::fs::read_to_string(dir.join("ran")).unwrap(), "\na b\n");
        // Failures are told apart from commands that go on running.
        assert!(launch(&format!("'{script}'; exit 3"), false).unwrap_err().contains('3'));
        assert!(launch("sleep 2", false).is_ok());
        let path = find_program("sleep 2").unwrap();
        assert!(path.contains("/usr/bin"));
        let run = |command| shell::run("/bin/sh", &["-c", &background_line(command, Some(&path))]).text;
        assert_eq!([run("exit 4"), run("sleep 2")], ["4\n", ""]);
        // Only programs run as administrator; this must not even ask for the password.
        assert!(launch(&document, true).is_err() && launch("zym-no-such-program", true).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
