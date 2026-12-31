//! Uninstalling an app: the package that brought it is shown in the software manager, which asks for the password.

use super::{apps_enum, desktop, proc};

/// What happened, for the UI's message.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The app's own uninstaller is running (it asks its own questions).
    Started,
    /// The packaged app was removed.
    Removed,
    /// No uninstaller found: Windows' installed-apps page is open.
    Settings,
}

pub fn uninstall(target: &str, _name: &str) -> Result<Outcome, String> {
    use std::process::Command;
    let e = desktop::of_target(target).ok_or("this app is no longer installed")?;
    if e.path.contains("/flatpak/exports/") {
        return proc::start(Command::new("plasma-discover").args(["--application", &e.id])).map(|()| Outcome::Started);
    }
    let package = proc::output("pacman", &["-Qqo", &e.path]).map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    match package {
        // Said in words in a terminal: what goes with it is the user's to accept.
        Some(p) if proc::which("konsole").is_some() => proc::start(Command::new("konsole").args(["--hold", "-e", "sudo", "pacman", "-Rs", &p])).map(|()| Outcome::Started),
        _ => apps_enum::show_properties(&e.path).map(|()| Outcome::Settings),
    }
}
