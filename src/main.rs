#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod audio;
mod config;
mod dsp;
mod ui;
use audio::{Controls, Session};
use config::{Config, Mode};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let console = std::env::args().skip(1).any(|a| {
        matches!(
            a.as_str(),
            "--cli" | "--list" | "--simulate" | "--help" | "-h" | "--version" | "-V"
        )
    });
    #[cfg(not(debug_assertions))]
    if console {
        unsafe {
            use windows_sys::Win32::System::Console::{
                AllocConsole, AttachConsole, ATTACH_PARENT_PROCESS,
            };
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                AllocConsole();
            }
        }
    }
    if let Err(e) = entry() {
        if console {
            eprintln!("EarGuard: {e}");
        } else {
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    MessageBoxW, MB_ICONERROR, MB_OK,
                };
                let text: Vec<u16> = e.encode_utf16().chain(Some(0)).collect();
                let title: Vec<u16> = "EarGuard".encode_utf16().chain(Some(0)).collect();
                MessageBoxW(
                    std::ptr::null_mut(),
                    text.as_ptr(),
                    title.as_ptr(),
                    MB_OK | MB_ICONERROR,
                );
            }
        }
        std::process::exit(1);
    }
}
fn entry() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "EarGuard {VERSION}\n\
             earguard [--list | --simulate | --cli | --version]\n\
             [--source INDEX] [--route INDEX | --endpoint-control] [--profile NAME]\n\
             [--smart] [--seconds N]\n\
             Ohne --cli startet die Oberfläche. Einstellungen: %APPDATA%\\EarGuard\\settings.json\n\
             --route braucht ein separates Ausgabegerät. Systemlautstärke nur mit --endpoint-control."
        );
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("EarGuard {VERSION}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--simulate") {
        return simulate();
    }
    let devices = audio::devices()?;
    if args.iter().any(|a| a == "--list") {
        for (i, d) in devices.iter().enumerate() {
            println!("{i}: {} [{}]", d.name, d.id);
        }
        return Ok(());
    }
    let value = |key: &str| -> Result<Option<usize>, String> {
        if let Some(i) = args.iter().position(|a| a == key) {
            let v = args
                .get(i + 1)
                .ok_or_else(|| format!("{key} benötigt eine Zahl"))?;
            Ok(Some(
                v.parse()
                    .map_err(|_| format!("Ungültiger Wert für {key}"))?,
            ))
        } else {
            Ok(None)
        }
    };
    let text = |key: &str| -> Result<Option<String>, String> {
        if let Some(i) = args.iter().position(|a| a == key) {
            args.get(i + 1)
                .cloned()
                .map(Some)
                .ok_or_else(|| format!("{key} benötigt einen Namen"))
        } else {
            Ok(None)
        }
    };
    if devices.is_empty() {
        return Err("Kein aktives Ausgabegerät gefunden".into());
    }
    let (mut cfg, path) = config::load_or_migrate();
    if let Some(name) = text("--profile")? {
        if !cfg.profiles.contains_key(&name) {
            return Err(format!("Unbekanntes Profil: {name}"));
        }
        cfg.active = name;
    }
    let source = if let Some(i) = value("--source")? {
        i
    } else if cfg.app.remember_device {
        devices
            .iter()
            .position(|d| d.id == cfg.app.last_device_id)
            .unwrap_or(0)
    } else {
        0
    };
    if source >= devices.len() {
        return Err("Unbekannter Quellindex".into());
    }
    let route = value("--route")?
        .map(|i| {
            devices
                .get(i)
                .map(|d| d.id.clone())
                .ok_or("Unbekannter Zielindex")
        })
        .transpose()?;
    if route.as_ref() == Some(&devices[source].id) {
        return Err("Quelle und Ziel sind identisch".into());
    }
    let endpoint = args.iter().any(|a| a == "--endpoint-control");
    if endpoint && route.is_some() {
        return Err("Nur eine Regelungsart gleichzeitig".into());
    }
    let controls = Arc::new(Controls::new(cfg.profile()));
    if args.iter().any(|a| a == "--cli") {
        if route.is_some() || endpoint {
            cfg.mode = if args.iter().any(|a| a == "--smart") {
                Mode::Smart
            } else {
                Mode::PeakGuard
            };
        }
        controls.update(cfg.mode, cfg.profile());
        let mut session = Session::start(devices[source].id.clone(), route, endpoint, controls);
        let seconds = value("--seconds")?.unwrap_or(0);
        let start = Instant::now();
        let mut last = Instant::now();
        install_console_handler();
        loop {
            while let Ok(e) = session.events.try_recv() {
                eprintln!("{e}");
                if e.starts_with("Audiofehler") {
                    return Err(e);
                }
            }
            let mut latest = None;
            while let Ok(r) = session.readings.pop() {
                latest = Some(r);
            }
            if let Some(r) = latest {
                if last.elapsed() >= Duration::from_millis(500) {
                    println!(
                        "LUFS {:6.1}  RMS {:6.1}  dBTP {:5.1}  {}  Dosis* {:.1}%",
                        r.lufs,
                        r.rms,
                        r.peak,
                        dsp::status_name(r.status),
                        r.dose
                    );
                    last = Instant::now();
                }
            }
            if STOP.load(std::sync::atomic::Ordering::Acquire)
                || (seconds > 0 && start.elapsed() >= Duration::from_secs(seconds as u64))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        return Ok(());
    }
    if cfg.app.remember_device {
        cfg.app.last_device_id = devices[source].id.clone();
        let _ = cfg.save(&path);
    }
    ui::run(devices, source, route, cfg, path, controls)
}

static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
extern "system" fn console_handler(_: u32) -> i32 {
    STOP.store(true, std::sync::atomic::Ordering::Release);
    1
}
fn install_console_handler() {
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_handler), 1);
    }
}
fn simulate() -> Result<(), String> {
    let cfg = Config::load(std::path::Path::new(
        "__nonexistent_earguard_simulation__.json",
    ));
    let p = cfg.profile();
    let fs = 48000;
    let mut meter = dsp::Meter::new(fs, 2, 0);
    let mut proc = dsp::Processor::new(fs);
    let mut peak = 0.0_f32;
    let mut raw_peak = 0.0_f32;
    let mut latest = dsp::Reading::default();
    let mut warnings = 0;
    for i in 0..fs * 6 {
        let t = i as f32 / fs as f32;
        let envelope = 0.5 + 0.5 * (2. * std::f32::consts::PI * 3.1 * t).sin();
        let mut x = 0.035 * envelope * (2. * std::f32::consts::PI * 220. * t).sin();
        if i == fs * 4 {
            x = 0.98;
        }
        raw_peak = raw_peak.max(x.abs());
        let mut frame = [x, x];
        if let Some(r) = meter.push(&frame, p.warning) {
            latest = r;
            if r.status == 2 {
                warnings += 1;
            }
        }
        proc.process(&mut frame, Mode::Smart, p, latest);
        peak = peak.max(frame[0].abs());
    }
    if warnings == 0 || peak > dsp::amp(p.ceiling) + 0.0001 || !latest.lufs.is_finite() {
        return Err("Simulation fehlgeschlagen".into());
    }
    println!(
        "Simulation OK · Eingangspeak {:.1} dBFS · Ausgangspeak {:.1} dBFS · Warnungen {warnings} · LUFS {:.1}",
        dsp::db(raw_peak as f64),
        dsp::db(peak as f64),
        latest.lufs
    );
    Ok(())
}
