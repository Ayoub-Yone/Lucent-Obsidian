//! KDE's colours: dark or light, and the accent.

use super::proc;

fn rgb(v: &str) -> Option<[u8; 3]> {
    let mut p = v.split(',').map(|s| s.trim().parse::<u8>());
    Some([p.next()?.ok()?, p.next()?.ok()?, p.next()?.ok()?])
}

/// The window colour of the current scheme is a dark one.
pub fn dark() -> Option<bool> {
    let [r, g, b] = rgb(&proc::kde("kdeglobals", "Colors:Window", "BackgroundNormal")?)?;
    Some(f32::from(r) * 0.299 + f32::from(g) * 0.587 + f32::from(b) * 0.114 < 128.0)
}

/// `#RRGGBB`
pub fn accent() -> Option<String> {
    let v = proc::kde("kdeglobals", "General", "AccentColor").or_else(|| proc::kde("kdeglobals", "Colors:Selection", "BackgroundNormal"))?;
    rgb(&v).map(|[r, g, b]| format!("#{r:02X}{g:02X}{b:02X}"))
}

/// KDE's own tool changes the scheme. The user's own scheme comes back when they return to its side.
pub fn set_dark(on: bool) -> Result<(), String> {
    if dark() == Some(on) {
        return Ok(());
    }
    let now = proc::kde("kdeglobals", "General", "ColorScheme").unwrap_or_default();
    let file = proc::data().join("lucent/color-scheme");
    let last = std::fs::read_to_string(&file).unwrap_or_default();
    let (left_dark, name) = last.split_once('\n').map_or((false, ""), |(d, n)| (d == "dark", n));
    let to = if !name.is_empty() && left_dark == on { name.to_string() } else if on { "BreezeDark".into() } else { "BreezeLight".into() };
    let _ = std::fs::create_dir_all(proc::data().join("lucent"));
    let _ = std::fs::write(&file, format!("{}\n{now}", if on { "light" } else { "dark" }));
    proc::output("plasma-apply-colorscheme", &[&to]).map(drop).ok_or_else(|| "KDE did not change its colours".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_kde_colour_is_three_numbers() {
        assert_eq!(super::rgb("35, 38,41"), Some([35, 38, 41]));
        assert_eq!(super::rgb("35,38"), None);
    }
}
