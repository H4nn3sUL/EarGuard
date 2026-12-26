use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub target: f32,
    pub ceiling: f32,
    pub warning: f32,
    pub offset: f32,
    pub context: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Mode {
    Monitor,
    PeakGuard,
    Smart,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub active: String,
    pub profiles: BTreeMap<String, Profile>,
    pub mode: Mode,
}

impl Config {
    pub fn load(path: &Path) -> Self {
        let defaults: Self = serde_json::from_str(include_str!("../profiles.json")).unwrap();
        let local_defaults = std::fs::read_to_string("profiles.json")
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or(defaults.clone());
        let mut cfg = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or(local_defaults);
        for (name, p) in &mut cfg.profiles {
            if !defaults.profiles.contains_key(name) {
                continue;
            }
            p.target = finite(p.target, -36., -10., -18.);
            p.ceiling = finite(p.ceiling, -12., -0.5, -1.5);
            p.warning = finite(p.warning, -18., 0., -3.);
            p.offset = finite(p.offset, -30., 30., 0.);
        }
        cfg.profiles
            .retain(|name, _| defaults.profiles.contains_key(name));
        for (name, p) in defaults.profiles {
            cfg.profiles.entry(name).or_insert(p);
        }
        if !cfg.profiles.contains_key(&cfg.active) {
            cfg.active = "Gaming".into();
        }
        // Never re-enable system volume control automatically on startup.
        cfg.mode = Mode::Monitor;
        cfg
    }
    pub fn profile(&self) -> &Profile {
        &self.profiles[&self.active]
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut copy = self.clone();
        copy.mode = Mode::Monitor;
        let data = serde_json::to_string_pretty(&copy).map_err(|e| e.to_string())?;
        std::fs::write(path, data).map_err(|e| e.to_string())
    }
}
fn finite(x: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        fallback
    }
}
