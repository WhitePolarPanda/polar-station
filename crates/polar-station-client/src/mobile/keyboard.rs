//! Shared logical key validation. The wire protocol owns the tmux mapping.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
#[path = "keyboard_pack.rs"]
pub mod pack;

pub const DEFAULT: &str = include_str!("keyboard.toml");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    version: u8,
    name: Option<String>,
    toolbar: Panel,
    reading: Option<Panel>,
    typing: Option<Panel>,
    #[serde(default)]
    panels: Vec<Panel>,
    #[serde(default)]
    keys: BTreeMap<String, Value>,
    scroll: Option<Value>,
    portrait: Option<Orientation>,
    landscape: Option<Orientation>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Orientation {
    toolbar: Option<Panel>,
    panels: Option<Vec<Panel>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Panel {
    name: Option<String>,
    columns: Option<usize>,
    rows: Vec<Vec<Value>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Style {
    key: String,
    width: Option<usize>,
    color: Option<String>,
}

pub fn valid_key(name: &str) -> bool {
    matches!(
        name,
        "Shift" | "Alt" | "Ctrl" | "Mouse" | "Keyboard" | "More" | "Enter" | "Hide" | "Layout"
    ) || (name.len() == 1 && "0123456789/@!#?".contains(name))
        || polar_station_protocol::mobile_wire::terminal_chord(name).is_some()
}

#[derive(Default)]
struct Normalizer {
    legacy: Option<BTreeMap<String, Value>>,
    styles: BTreeMap<String, Value>,
    warnings: Vec<String>,
}
fn title(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 64 && !name.chars().any(char::is_control)
}
impl Normalizer {
    fn panel(&mut self, p: Panel) -> Result<Value> {
        let cols = p.columns.unwrap_or(64);
        ensure!(
            (1..=64).contains(&cols)
                && (1..=32).contains(&p.rows.len())
                && p.name.as_deref().is_none_or(title),
            "Invalid panel"
        );
        let mut rows = vec![];
        for (i, row) in p.rows.into_iter().enumerate() {
            let mut width = 0;
            let mut out = vec![];
            for (j, cell) in row.into_iter().enumerate() {
                let styled = if let Some(id) = cell.as_str() {
                    if let Some(old) = self.legacy.as_ref().and_then(|k| k.get(id)) {
                        let Some(key) = old["key"].as_str().filter(|s| valid_key(s)) else {
                            self.warnings.push(format!(
                                "Removed {id} (row {}, column {})",
                                i + 1,
                                j + 1
                            ));
                            out.push(String::new());
                            width += 1;
                            continue;
                        };
                        Style {
                            key: key.into(),
                            width: old["width"].as_u64().map(|v| v as usize),
                            color: old["color"].as_str().map(str::to_owned),
                        }
                    } else {
                        ensure!(
                            id.is_empty() || valid_key(id),
                            "Unknown key {id} in row {}",
                            i + 1
                        );
                        out.push(id.into());
                        width += 1;
                        continue;
                    }
                } else {
                    serde_json::from_value::<Style>(cell)?
                };
                let w = styled.width.unwrap_or(1);
                ensure!(
                    valid_key(&styled.key)
                        && (1..=cols).contains(&w)
                        && matches!(
                            styled.color.as_deref(),
                            None | Some("blue" | "red" | "green" | "orange" | "purple")
                        ),
                    "Invalid key style in row {}",
                    i + 1
                );
                width += w;
                let alias = format!("_{}", self.styles.len());
                self.styles.insert(
                    alias.clone(),
                    json!({"key":styled.key,"width":w,"color":styled.color}),
                );
                out.push(alias);
            }
            ensure!(
                width > 0 && width <= cols,
                "Invalid row width at row {}",
                i + 1
            );
            rows.push(out);
        }
        Ok(json!({"name":p.name,"columns":p.columns,"rows":rows}))
    }
    fn panels(&mut self, panels: Vec<Panel>) -> Result<Vec<Value>> {
        ensure!(panels.len() <= 16, "Too many panels");
        panels.into_iter().map(|p| self.panel(p)).collect()
    }
}
pub fn layout(source: Option<&str>) -> Result<Value> {
    normalize(source.unwrap_or(DEFAULT), true)
}
pub(super) fn normalize(source: &str, local: bool) -> Result<Value> {
    ensure!(source.len() <= 131072, "Keyboard file exceeds 128 KiB");
    let cfg: Layout = toml::from_str(source)?;
    let mut n = Normalizer::default();
    match cfg.version {
        1 if local => n.legacy = Some(cfg.keys),
        2 => ensure!(
            cfg.keys.is_empty() && cfg.name.as_deref().is_none_or(title),
            "Use built-in key IDs only"
        ),
        _ => anyhow::bail!("Expected keyboard version 2"),
    }
    let mut v = json!({"toolbar":n.panel(cfg.toolbar)?,"panels":n.panels(cfg.panels)?});
    // Keep the default wire pack readable by older clients. Absent compact
    // rows are filled here, including for user layouts from earlier versions.
    for (name, panel, defaults) in [
        (
            "reading",
            cfg.reading,
            [
                "Esc",
                "PageUp",
                "PageDown",
                "Shift+Tab",
                "Shift+Left",
                "Up",
                "Down",
                "Enter",
                "More",
                "Keyboard",
            ],
        ),
        (
            "typing",
            cfg.typing,
            [
                "Esc",
                "Tab",
                "Ctrl",
                "Shift+Tab",
                "Shift+Left",
                "Up",
                "Down",
                "Enter",
                "More",
                "Keyboard",
            ],
        ),
    ] {
        if let Some(panel) = panel {
            ensure!(
                panel.rows.len() == 1 && !panel.rows[0].is_empty(),
                "Expected one compact row"
            );
            v[name] = n.panel(panel)?;
        } else {
            v[name] = json!({"rows":[defaults]});
        }
    }
    for (name, orient) in [("portrait", cfg.portrait), ("landscape", cfg.landscape)] {
        if let Some(o) = orient {
            v[name] = json!({"toolbar":o.toolbar.map(|p|n.panel(p)).transpose()?,"panels":o.panels.map(|p|n.panels(p)).transpose()?});
        }
    }
    v["keys"] = json!(n.styles);
    v["warnings"] = json!(n.warnings);
    if let Some(s) = cfg.scroll {
        ensure!(local, "Scrolling is a local preference");
        let map = s.as_object().context("Invalid scroll settings")?;
        for (key, value) in map {
            ensure!(
                match key.as_str() {
                    "sensitivity" => value.as_f64().is_some_and(|x| (0.05..=10.).contains(&x)),
                    "page_threshold" => value.as_f64().is_some_and(|x| (0.1..=1.).contains(&x)),
                    "max_inertia_pages" => value.as_u64().is_some_and(|x| x <= 100),
                    "inertia" => value.is_boolean(),
                    "deceleration" => matches!(value.as_str(), Some("normal" | "fast")),
                    _ => false,
                },
                "Invalid scroll setting {key}"
            );
        }
        v["scroll"] = s;
    }
    Ok(v)
}


