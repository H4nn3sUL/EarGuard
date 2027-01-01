use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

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
pub struct AppPrefs {
    pub remember_mode: bool,
    pub always_on_top: bool,
    pub start_in_tray: bool,
    pub remember_device: bool,
    pub last_device_id: String,
    pub alerts: bool,
    pub alert_cooldown_secs: u32,
    pub peak_hold_secs: u32,
    pub night_enabled: bool,
    pub night_start: u8,
    pub night_end: u8,
    pub night_profile: String,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            remember_mode: false,
            always_on_top: false,
            start_in_tray: false,
            remember_device: true,
            last_device_id: String::new(),
            alerts: true,
            alert_cooldown_secs: 20,
            peak_hold_secs: 3,
            night_enabled: false,
            night_start: 22,
            night_end: 7,
            night_profile: "Nachtmodus".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub active: String,
    pub profiles: BTreeMap<String, Profile>,
    pub mode: Mode,
    #[serde(default)]
    pub app: AppPrefs,
}

#[derive(Clone, Debug)]
pub struct Mark {
    pub at: String,
    pub lufs: f32,
    pub peak: f32,
    pub rms: f32,
    pub profile: String,
}

impl Config {
    pub fn bundled() -> Self {
        serde_json::from_str(include_str!("../profiles.json")).expect("profiles.json")
    }
    pub fn load(path: &Path) -> Self {
        let defaults = Self::bundled();
        let local_defaults = fs::read_to_string("profiles.json")
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_else(|| defaults.clone());
        let mut cfg = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or(local_defaults);
        let builtin = defaults.profiles.clone();
        cfg.profiles.retain(|name, _| valid_name(name));
        for p in cfg.profiles.values_mut() {
            clamp_profile(p);
        }
        for (name, p) in builtin {
            cfg.profiles.entry(name).or_insert(p);
        }
        if !cfg.profiles.contains_key(&cfg.active) {
            cfg.active = "Gaming".into();
        }
        cfg.app.alert_cooldown_secs = snap_cooldown(cfg.app.alert_cooldown_secs);
        cfg.app.peak_hold_secs = snap_hold(cfg.app.peak_hold_secs);
        cfg.app.night_start %= 24;
        cfg.app.night_end %= 24;
        if !cfg.profiles.contains_key(&cfg.app.night_profile) {
            cfg.app.night_profile = "Nachtmodus".into();
        }
        if !cfg.app.remember_mode {
            cfg.mode = Mode::Monitor;
        }
        cfg
    }
    pub fn profile(&self) -> &Profile {
        &self.profiles[&self.active]
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let mut copy = self.clone();
        if !copy.app.remember_mode {
            copy.mode = Mode::Monitor;
        }
        let data = serde_json::to_string_pretty(&copy).map_err(|e| e.to_string())?;
        fs::write(path, data).map_err(|e| e.to_string())
    }
    pub fn reset_active_to_bundled(&mut self) {
        let defaults = Self::bundled();
        if let Some(p) = defaults.profiles.get(&self.active) {
            self.profiles.insert(self.active.clone(), p.clone());
        } else if let Some(p) = defaults.profiles.get("Gaming") {
            if let Some(slot) = self.profiles.get_mut(&self.active) {
                *slot = p.clone();
            }
        }
    }
    pub fn duplicate_active(&mut self) -> String {
        let mut name = format!("{} Kopie", self.active);
        let mut n = 2u32;
        while self.profiles.contains_key(&name) || !valid_name(&name) {
            name = format!("{} Kopie {n}", self.active);
            n += 1;
            if n > 40 {
                name = format!("Profil {n}");
                break;
            }
        }
        let profile = self.profile().clone();
        self.profiles.insert(name.clone(), profile);
        self.active = name.clone();
        name
    }
    pub fn delete_active(&mut self) -> Result<(), String> {
        let defaults = Self::bundled();
        if defaults.profiles.contains_key(&self.active) {
            return Err("Standardprofile bleiben erhalten.".into());
        }
        if self.profiles.len() <= 1 {
            return Err("Das letzte Profil kann nicht gelöscht werden.".into());
        }
        self.profiles.remove(&self.active);
        self.active = "Gaming".into();
        if !self.profiles.contains_key(&self.active) {
            self.active = self
                .profiles
                .keys()
                .next()
                .cloned()
                .unwrap_or_else(|| "Gaming".into());
        }
        Ok(())
    }
}

pub fn settings_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("EarGuard")
}
pub fn settings_path() -> PathBuf {
    settings_dir().join("settings.json")
}
pub fn journal_path() -> PathBuf {
    settings_dir().join("verlauf.tsv")
}
pub fn load_or_migrate() -> (Config, PathBuf) {
    let path = settings_path();
    if !path.exists() {
        let legacy = PathBuf::from("earguard-settings.json");
        if legacy.exists() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::copy(&legacy, &path);
        }
    }
    (Config::load(&path), path)
}

pub fn in_night_window(hour: u8, start: u8, end: u8) -> bool {
    let hour = hour % 24;
    let start = start % 24;
    let end = end % 24;
    if start == end {
        false
    } else if start < end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    }
}
pub fn snap_cooldown(v: u32) -> u32 {
    [10u32, 20, 30, 60]
        .into_iter()
        .min_by_key(|x| x.abs_diff(v))
        .unwrap_or(20)
}
pub fn next_cooldown(v: u32) -> u32 {
    match snap_cooldown(v) {
        10 => 20,
        20 => 30,
        30 => 60,
        _ => 10,
    }
}
pub fn snap_hold(v: u32) -> u32 {
    [1u32, 2, 3, 5, 8]
        .into_iter()
        .min_by_key(|x| x.abs_diff(v))
        .unwrap_or(3)
}
pub fn next_hold(v: u32) -> u32 {
    match snap_hold(v) {
        1 => 2,
        2 => 3,
        3 => 5,
        5 => 8,
        _ => 1,
    }
}

pub fn load_journal() -> VecDeque<Mark> {
    let mut out = VecDeque::new();
    let Ok(text) = fs::read_to_string(journal_path()) else {
        return out;
    };
    for line in text.lines().rev().take(200) {
        let mut p = line.split('\t');
        let Some(at) = p.next() else { continue };
        let Ok(lufs) = p.next().unwrap_or("").parse::<f32>() else {
            continue;
        };
        let Ok(peak) = p.next().unwrap_or("").parse::<f32>() else {
            continue;
        };
        let Ok(rms) = p.next().unwrap_or("").parse::<f32>() else {
            continue;
        };
        let profile = p.next().unwrap_or("").to_string();
        if at.len() < 8 || !lufs.is_finite() || !peak.is_finite() {
            continue;
        }
        out.push_back(Mark {
            at: at.to_string(),
            lufs,
            peak,
            rms,
            profile,
        });
    }
    out
}
pub fn append_mark(m: &Mark) {
    let path = journal_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let profile = m.profile.replace(['\t', '\r', '\n'], " ");
    let line = format!(
        "{}\t{:.1}\t{:.1}\t{:.1}\t{profile}\n",
        m.at, m.lufs, m.peak, m.rms
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}
pub fn clear_journal() {
    let _ = fs::remove_file(journal_path());
}

fn valid_name(name: &str) -> bool {
    let n = name.trim();
    (1..=40).contains(&n.chars().count())
        && !n
            .chars()
            .any(|c| c.is_control() || c == '\t' || c == '"' || c == '\\')
}
fn clamp_profile(p: &mut Profile) {
    p.target = finite(p.target, -36., -10., -18.);
    p.ceiling = finite(p.ceiling, -12., -0.5, -1.5);
    p.warning = finite(p.warning, -18., 0., -3.);
    p.offset = finite(p.offset, -30., 30., 0.);
}
fn finite(x: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn night_window_wraps_past_midnight() {
        assert!(in_night_window(23, 22, 7));
        assert!(in_night_window(6, 22, 7));
        assert!(!in_night_window(7, 22, 7));
        assert!(!in_night_window(12, 22, 7));
        assert!(in_night_window(15, 9, 17));
        assert!(!in_night_window(8, 9, 17));
        assert!(!in_night_window(12, 8, 8));
    }
    #[test]
    fn roundtrip_keeps_custom_profile_and_does_not_arm_volume() {
        let path = Path::new("target/earguard-test-settings.json");
        let _ = fs::create_dir_all("target");
        let mut cfg = Config::load(Path::new("__earguard_missing_settings__.json"));
        assert_eq!(cfg.mode, Mode::Monitor);
        assert!(cfg.profiles.contains_key("Podcast"));
        assert!((cfg.profile().target + 18.).abs() < 0.01);
        cfg.duplicate_active();
        cfg.mode = Mode::Smart;
        cfg.app.remember_mode = false;
        cfg.app.alert_cooldown_secs = 99;
        cfg.save(path).unwrap();
        let loaded = Config::load(path);
        assert_eq!(loaded.mode, Mode::Monitor);
        assert!(loaded.profiles.keys().any(|k| k.contains("Kopie")));
        assert_eq!(loaded.app.alert_cooldown_secs, 60);
        let _ = fs::remove_file(path);
    }
}
