//! Stored companion bars. A bar's ID survives changes to its display, edge and widgets.
use crate::widgets::{self, Item, Span};
use serde::{Deserialize, Serialize};

pub const KEY: &str = "companion_bars";
pub const MAX_BARS: usize = 8;
pub const MAX_WIDGETS: usize = 16;
pub const PRIMARY: &str = "primary";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Document {
    pub version: u8,
    pub bars: Vec<Spec>,
}

/// The two affected layouts are written in one transaction. Keep the original
/// primary layout so an open editor cannot overwrite edits from another panel.
pub struct PrimaryChange {
    pub key: String,
    pub before: Vec<Item>,
    pub after: Vec<Item>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: 1,
            bars: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Spec {
    pub id: String,
    pub display: String,
    pub edge: Edge,
    #[serde(default = "default_size")]
    pub size: String,
    #[serde(default = "default_glass")]
    pub liquid_glass: bool,
    #[serde(default)]
    pub full_width: bool,
    #[serde(default)]
    pub hide: lucent_core::storage::settings::ScreenHide,
    pub widgets: Vec<Widget>,
}

fn default_size() -> String {
    "medium".into()
}
fn default_glass() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Edge {
    Top,
    Bottom,
}

impl Edge {
    pub fn key(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Widget {
    pub instance_id: String,
    pub widget_id: String,
    pub span: String,
}

pub fn allowed(widget: &str) -> bool {
    widgets::KNOWN.iter().any(|&(id, _)| widget == id) && !matches!(widget, "hidden-tray" | "tray")
}

impl Widget {
    pub fn new(widget: &str, instance_id: String) -> Self {
        let span = widgets::KNOWN.iter().find(|(id, _)| *id == widget).map_or("1x1", |(_, span)| span);
        Self {
            widget_id: widget.into(),
            instance_id,
            span: span.into(),
        }
    }

    pub fn item(&self) -> Option<Item> {
        Some(Item {
            instance: self.instance_id.clone(),
            widget: self.widget_id.clone(),
            span: Span::parse(&self.span)?,
        })
    }
}

impl Document {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > 256 * 1024 {
            return Err("Maximum 256 KiB".into());
        }
        let doc: Self = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
        doc.validate()?;
        Ok(doc)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err(format!("Unknown bar layout version {}", self.version));
        }
        if self.bars.len() > MAX_BARS {
            return Err(format!("Maximum {MAX_BARS} extra bars"));
        }
        let mut ids = std::collections::HashSet::new();
        let mut displays = std::collections::HashSet::new();
        let mut instances = std::collections::HashSet::new();
        for bar in &self.bars {
            if !valid_id(&bar.id) || !ids.insert(bar.id.as_str()) {
                return Err(format!("Invalid or duplicate bar ID: {}", bar.id));
            }
            if bar.display.trim().is_empty() || bar.display.len() > 256 || !displays.insert(bar.display.to_lowercase()) {
                return Err(format!("Invalid or duplicate display: {}", bar.display));
            }
            if !matches!(bar.size.as_str(), "xs" | "compact" | "medium" | "large") {
                return Err(format!("Unknown bar size: {}", bar.size));
            }
            if bar.widgets.len() > MAX_WIDGETS {
                return Err(format!("Maximum {MAX_WIDGETS} widgets per extra bar"));
            }
            for w in &bar.widgets {
                if !valid_id(&w.instance_id) || !instances.insert(w.instance_id.as_str()) || !allowed(&w.widget_id) || w.item().is_none() {
                    return Err(format!("Invalid or duplicate widget: {}", w.instance_id));
                }
            }
        }
        Ok(())
    }
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn file_dialog(owner: isize, lang: lucent_core::i18n::Lang, export: Option<Document>) -> Result<Option<Document>, String> {
    use lucent_core::i18n::bi;
    use std::io::Read;
    if let Some(doc) = export {
        let title = bi(lang, "Exporter les barres", "Export bars");
        if let Some(path) = crate::overlay::pick_save(owner, title, "lucent-bars.json")? {
            crate::workspaces::write_rules(&path, &doc)?;
        }
        Ok(None)
    } else {
        let title = bi(lang, "Importer les barres", "Import bars");
        let Some(path) = crate::overlay::pick_rules(owner, title)? else {
            return Ok(None);
        };
        let mut json = String::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(256 * 1024 + 1).read_to_string(&mut json))
            .map_err(|e| e.to_string())?;
        Document::parse(&json).map(Some)
    }
}

pub fn next_id(prefix: &str) -> String {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    format!(
        "{prefix}-{}-{}",
        chrono::Utc::now().timestamp_micros(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

impl Spec {
    pub fn layout(&self, disabled: &[String]) -> Vec<Item> {
        self.widgets
            .iter()
            .filter(|w| !disabled.contains(&w.widget_id))
            .filter_map(Widget::item)
            .collect()
    }

    pub fn apply(&self, settings: &mut lucent_core::storage::settings::Settings) {
        settings.position = if settings.position == self.edge.key() {
            match self.edge {
                Edge::Top => "bottom",
                Edge::Bottom => "top",
            }
        } else {
            self.edge.key()
        }
        .into();
        settings.dock_offset = 0.0;
        settings.size = self.size.clone();
        settings.set_dock_extra_height(0.0);
        settings.screen_hide = self.hide;
        settings.full_width = self.full_width;
        settings.adaptive_bar = false;
        settings.lock_bar_size = true;
        if !self.liquid_glass {
            settings.clear_mode = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_json_rejects_duplicates_and_tray_takeover() {
        let mut doc = Document::parse(r#"{"version":1,"bars":[{"id":"status","display":"primary","edge":"top","widgets":[{"instanceId":"status-clock","widgetId":"clock","span":"1x1"}]}]}"#).unwrap();
        assert!(doc.bars[0].liquid_glass);
        doc.bars[0].widgets[0].widget_id = "hidden-tray".into();
        assert!(doc.validate().is_err());
        doc.bars[0].widgets[0].widget_id = "clock".into();
        doc.bars.push(doc.bars[0].clone());
        assert!(doc.validate().is_err());
    }
}
