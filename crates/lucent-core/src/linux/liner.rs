//! Liner (tryliner.fun): the user's own player when it is there.

use super::{apps_enum, desktop};

pub const APP_NAME: &str = "Liner";

/// True when an SMTC `SourceAppUserModelId` belongs to Liner (`Liner.exe`, `com.liner.desktop`,
/// `Liner`, `com.squirrel.liner.Liner`, …). Matching is per token so unrelated ids that merely
/// contain the letters (e.g. `Streamliner.exe`) are not mistaken for it.
pub fn is_liner_aumid(aumid: &str) -> bool {
    aumid
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| (token.len() >= 5 && token[..5].eq_ignore_ascii_case("liner")) || token.eq_ignore_ascii_case("tryliner"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenOutcome {
    Focused,
    Launched,
}

pub fn focus_or_launch() -> Result<OpenOutcome, String> {
    let e = desktop::all().iter().find(|e| e.name == APP_NAME).cloned().ok_or("Liner is not installed")?;
    let open = apps_enum::enumerate_windows().iter().any(|w| w.entry.as_ref().is_some_and(|x| x.path == e.path));
    apps_enum::launch(&e.path)?;
    Ok(if open { OpenOutcome::Focused } else { OpenOutcome::Launched })
}
