//! Running command-line tools.

use std::process::{Command, Stdio};

use crate::core::home;

pub struct Output {
    pub ok: bool,
    pub text: String,
}

/// Apps opened from Finder don't get the login shell's PATH, so Homebrew and Flutter are added.
fn path() -> String {
    let base = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".into());
    let flutter = home().join("development/flutter/bin");
    let cargo = home().join(".cargo/bin");
    format!("/opt/homebrew/bin:/usr/local/bin:{}:{}:{base}", flutter.display(), cargo.display())
}

pub fn run(program: &str, args: &[&str]) -> Output {
    match Command::new(program).args(args).env("PATH", path()).stdin(Stdio::null()).output() {
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            if !o.status.success() || text.is_empty() {
                text.push_str(&String::from_utf8_lossy(&o.stderr));
            }
            Output { ok: o.status.success(), text }
        }
        Err(e) => Output { ok: false, text: e.to_string() },
    }
}

/// Starts a program and doesn't wait for it.
pub fn spawn(program: &str, args: &[&str]) -> std::io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .env("PATH", path())
        .current_dir(home())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// Runs a shell command as administrator. macOS shows its own password dialog; the app never sees the password.
/// Returns `None` when the user cancels that dialog.
pub fn run_as_admin(command: &str) -> Option<Output> {
    let script = format!(
        "do shell script \"{}\" with administrator privileges",
        command.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let out = run("/usr/bin/osascript", &["-e", &script]);
    if !out.ok && out.text.contains("-128") { None } else { Some(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_and_quotes() {
        let out = run("/bin/echo", &["merhaba"]);
        assert!(out.ok && out.text.trim() == "merhaba");
        assert!(!run("/no/such/tool", &[]).ok);
        assert_eq!(quote("it's"), "'it'\\''s'");
        let echoed = run("/bin/zsh", &["-c", &format!("echo {}", quote("a 'b' $c"))]);
        assert_eq!(echoed.text.trim(), "a 'b' $c");
    }
}
