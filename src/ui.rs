use crate::{
    audio::{Controls, Device, Session},
    config::{self, Config, Mark, Mode},
    dsp::{self, Reading},
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::Arc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SYSTEMTIME, WPARAM},
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetLocalTime},
    UI::{
        HiDpi::SetProcessDpiAwarenessContext,
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
        Shell::{
            ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
            NIM_MODIFY, NOTIFYICONDATAW,
        },
        WindowsAndMessaging::*,
    },
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const TRAY: u32 = WM_APP + 1;
const LW: i32 = 1000;
const LH: i32 = 820;
const BG: u32 = 0x0b0e14;
const CARD: u32 = 0x141a24;
const EDGE: u32 = 0x2c3848;
const TEXT: u32 = 0xf4f7fb;
const MUTED: u32 = 0x93a4b8;
const ACCENT: u32 = 0x3ddec0;
const ACCENT_DIM: u32 = 0x163832;
const BLUE: u32 = 0x8eb6ff;
const WARN: u32 = 0xf0b45a;
const RED: u32 = 0xff6d7d;
const TRACK: u32 = 0x243041;

fn rgb(c: u32) -> u32 {
    ((c >> 16) & 255) | (c & 0xff00) | ((c & 255) << 16)
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn profile_mut(c: &mut Config) -> &mut crate::config::Profile {
    c.profiles.get_mut(&c.active).expect("active profile")
}
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}
fn clip<'a>(s: &'a str, n: usize) -> String {
    s.chars().take(n).collect()
}
unsafe fn stamp() -> (String, u8) {
    let mut st = SYSTEMTIME::default();
    GetLocalTime(&mut st);
    (
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        ),
        st.wHour as u8,
    )
}

struct State {
    devices: Vec<Device>,
    source: usize,
    route: Option<String>,
    endpoint: bool,
    cfg: Config,
    path: PathBuf,
    controls: Arc<Controls>,
    session: Option<Session>,
    reading: Reading,
    history: VecDeque<Reading>,
    message: String,
    drag: i32,
    tray: bool,
    width: i32,
    height: i32,
    page: u8,
    paused: bool,
    started: Instant,
    paused_accum: Duration,
    pause_began: Option<Instant>,
    hold_peak: f32,
    hold_until: Instant,
    hot: Duration,
    last_status: u8,
    last_alert: Instant,
    last_mark: Instant,
    events: VecDeque<Mark>,
    day_profile: String,
    in_night: bool,
    night_override: bool,
    ticks: u32,
}
impl State {
    fn elapsed(&self) -> Duration {
        let extra = self.pause_began.map(|t| t.elapsed()).unwrap_or_default();
        self.started
            .elapsed()
            .saturating_sub(self.paused_accum)
            .saturating_sub(extra)
    }
    fn failed(&self) -> bool {
        self.message.starts_with("Audiofehler")
    }
    fn restart(&mut self) {
        self.session.take();
        self.history.clear();
        self.reading = Reading {
            lufs: -100.,
            rms: -100.,
            peak: -100.,
            ..Reading::default()
        };
        self.endpoint = self.route.is_none() && self.cfg.mode != Mode::Monitor;
        self.controls.update(self.cfg.mode, self.cfg.profile());
        if self.paused {
            self.message = "Pausiert.".into();
            return;
        }
        if self.devices.is_empty() {
            self.message = "Kein Ausgabegerät.".into();
            return;
        }
        self.source = self.source.min(self.devices.len() - 1);
        self.session = Some(Session::start(
            self.devices[self.source].id.clone(),
            self.route.clone(),
            self.endpoint,
            self.controls.clone(),
        ));
        self.message = "Audio wird verbunden …".into();
    }
    fn persist(&mut self) {
        if self.cfg.app.remember_device {
            if let Some(d) = self.devices.get(self.source) {
                self.cfg.app.last_device_id = d.id.clone();
            }
        }
        let shown = self.cfg.active.clone();
        if self.in_night && self.cfg.profiles.contains_key(&self.day_profile) {
            self.cfg.active = self.day_profile.clone();
        }
        if let Err(e) = self.cfg.save(&self.path) {
            self.message = format!("Speichern fehlgeschlagen: {e}");
        }
        self.cfg.active = shown;
    }
    fn commit(&mut self) {
        self.controls.update(self.cfg.mode, self.cfg.profile());
        self.persist();
    }
    fn pause_toggle(&mut self) {
        if self.paused {
            if let Some(t) = self.pause_began.take() {
                self.paused_accum += t.elapsed();
            }
            self.paused = false;
            self.restart();
        } else {
            self.paused = true;
            self.pause_began = Some(Instant::now());
            self.session.take();
            self.message = "Pausiert. Messung und Regelung sind aus.".into();
        }
    }
    fn refresh_devices(&mut self) {
        match crate::audio::devices() {
            Ok(list) if !list.is_empty() => {
                let id = self.devices.get(self.source).map(|d| d.id.clone());
                let route = self.route.clone();
                self.devices = list;
                self.source = id
                    .and_then(|id| self.devices.iter().position(|d| d.id == id))
                    .unwrap_or(0);
                if route.as_ref() == Some(&self.devices[self.source].id) {
                    self.route = None;
                    self.cfg.mode = Mode::Monitor;
                }
                self.restart();
                self.persist();
                self.message = format!("{} Geräte · neu gelesen", self.devices.len());
            }
            Ok(_) => self.message = "Kein aktives Ausgabegerät.".into(),
            Err(e) => self.message = e,
        }
    }
    fn select_mode(&mut self, hwnd: HWND, mode: Mode) {
        if self.cfg.mode == mode {
            if !self.paused && self.failed() {
                self.restart();
            }
            return;
        }
        if mode != Mode::Monitor
            && self.route.is_none()
            && self.cfg.mode == Mode::Monitor
            && !confirm_volume(hwnd)
        {
            self.message = "Systemlautstärke bleibt unverändert.".into();
            return;
        }
        let endpoint = self.route.is_none() && mode != Mode::Monitor;
        self.cfg.mode = mode;
        self.commit();
        if self.paused {
            self.endpoint = endpoint;
            return;
        }
        if endpoint != self.endpoint {
            self.endpoint = endpoint;
            self.restart();
        }
    }
    fn apply_slider(&mut self, which: i32, x: i32) {
        let t = ((x - 48) as f32 / 360.).clamp(0., 1.);
        let p = profile_mut(&mut self.cfg);
        match which {
            1 => p.target = ((-36. + 26. * t) * 2.).round() / 2.,
            2 => p.ceiling = ((-12. + 11.5 * t) * 2.).round() / 2.,
            3 => p.warning = ((-18. + 18. * t) * 2.).round() / 2.,
            4 => p.offset = (-30. + 60. * t).round(),
            _ => return,
        }
        self.controls.update(self.cfg.mode, self.cfg.profile());
    }
    fn tick(&mut self, hwnd: HWND) {
        self.ticks = self.ticks.wrapping_add(1);
        if let Some(s) = &mut self.session {
            while let Ok(r) = s.readings.pop() {
                if r.peak > self.hold_peak || Instant::now() >= self.hold_until {
                    self.hold_peak = r.peak;
                    self.hold_until =
                        Instant::now() + Duration::from_secs(self.cfg.app.peak_hold_secs as u64);
                }
                if r.status == 2 {
                    self.hot += Duration::from_millis(100);
                }
                let rising = r.status == 2 && self.last_status != 2;
                self.last_status = r.status;
                self.reading = r;
                if self.history.len() == 360 {
                    self.history.pop_front();
                }
                self.history.push_back(r);
                if rising && self.last_mark.elapsed() >= Duration::from_secs(2) {
                    self.last_mark = Instant::now();
                    let (at, _) = unsafe { stamp() };
                    let mark = Mark {
                        at,
                        lufs: r.lufs,
                        peak: r.peak,
                        rms: r.rms,
                        profile: self.cfg.active.clone(),
                    };
                    config::append_mark(&mark);
                    self.events.push_front(mark);
                    while self.events.len() > 200 {
                        self.events.pop_back();
                    }
                    if self.cfg.app.alerts
                        && self.last_alert.elapsed()
                            >= Duration::from_secs(self.cfg.app.alert_cooldown_secs as u64)
                    {
                        self.last_alert = Instant::now();
                        flash(hwnd);
                    }
                }
            }
            while let Ok(e) = s.events.try_recv() {
                self.message = e;
            }
        }
        if self.ticks % 10 == 0 {
            self.night_tick();
            if self.tray {
                let tip = if self.paused {
                    "EarGuard · pausiert".into()
                } else {
                    format!("EarGuard · {:.1} LUFS", self.reading.lufs)
                };
                unsafe { tray_icon(hwnd, NIM_MODIFY, &tip) };
            }
        }
    }
    fn night_tick(&mut self) {
        if self.drag != 0 {
            return;
        }
        let (_, hour) = unsafe { stamp() };
        let in_night = self.cfg.app.night_enabled
            && config::in_night_window(hour, self.cfg.app.night_start, self.cfg.app.night_end);
        if !in_night {
            self.night_override = false;
            if self.in_night {
                self.in_night = false;
                if self.cfg.profiles.contains_key(&self.day_profile) {
                    self.cfg.active = self.day_profile.clone();
                    self.commit();
                    self.message = format!("Tagprofil: {}", self.cfg.active);
                }
            }
            return;
        }
        if self.night_override {
            return;
        }
        let night = self.cfg.app.night_profile.clone();
        if self.cfg.active != night && self.cfg.profiles.contains_key(&night) {
            if !self.in_night {
                self.day_profile = self.cfg.active.clone();
            }
            self.in_night = true;
            self.cfg.active = night;
            self.commit();
            self.message = format!("Nachtprofil: {}", self.cfg.active);
        }
    }
}

struct Canvas {
    dc: HDC,
    sx: f64,
    sy: f64,
    fonts: [HFONT; 6],
}
impl Canvas {
    unsafe fn new(dc: HDC, w: i32, h: i32) -> Self {
        let sx = w as f64 / LW as f64;
        let sy = h as f64 / LH as f64;
        let scale = sx.min(sy);
        let sizes = [
            (11, 400),
            (13, 400),
            (15, 550),
            (20, 650),
            (28, 650),
            (44, 700),
        ];
        let fonts = sizes.map(|(size, weight)| {
            CreateFontW(
                -(size as f64 * scale).round().max(8.) as i32,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            )
        });
        Self { dc, sx, sy, fonts }
    }
    fn x(&self, x: i32) -> i32 {
        (x as f64 * self.sx).round() as i32
    }
    fn y(&self, y: i32) -> i32 {
        (y as f64 * self.sy).round() as i32
    }
    unsafe fn box_(&self, x: i32, y: i32, r: i32, b: i32, color: u32, border: u32, radius: i32) {
        let brush = CreateSolidBrush(rgb(color));
        let pen = CreatePen(PS_SOLID, 1, rgb(border));
        let ob = SelectObject(self.dc, brush);
        let op = SelectObject(self.dc, pen);
        RoundRect(
            self.dc,
            self.x(x),
            self.y(y),
            self.x(r),
            self.y(b),
            self.x(radius),
            self.y(radius),
        );
        SelectObject(self.dc, ob);
        SelectObject(self.dc, op);
        DeleteObject(brush);
        DeleteObject(pen);
    }
    unsafe fn text(&self, x: i32, y: i32, s: &str, size: usize, color: u32) {
        let old = SelectObject(self.dc, self.fonts[size]);
        SetBkMode(self.dc, TRANSPARENT as i32);
        SetTextColor(self.dc, rgb(color));
        let w = wide(s);
        TextOutW(
            self.dc,
            self.x(x),
            self.y(y),
            w.as_ptr(),
            (w.len() - 1) as i32,
        );
        SelectObject(self.dc, old);
    }
    unsafe fn line(&self, x1: i32, y1: i32, x2: i32, y2: i32, color: u32) {
        let pen = CreatePen(PS_SOLID, 1, rgb(color));
        let old = SelectObject(self.dc, pen);
        MoveToEx(self.dc, self.x(x1), self.y(y1), null_mut());
        LineTo(self.dc, self.x(x2), self.y(y2));
        SelectObject(self.dc, old);
        DeleteObject(pen);
    }
    unsafe fn bar(&self, x: i32, y: i32, w: i32, h: i32, frac: f32, color: u32) {
        self.box_(x, y, x + w, y + h, TRACK, TRACK, h);
        let fw = (w as f32 * frac.clamp(0., 1.)).round() as i32;
        if fw > 3 {
            self.box_(x, y, x + fw, y + h, color, color, h);
        }
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
        }
    }
}

fn zone(v: f32, warn_at: f32) -> u32 {
    if v >= warn_at {
        RED
    } else if v >= warn_at - 6. {
        WARN
    } else {
        ACCENT
    }
}
fn frac(v: f32) -> f32 {
    (v.clamp(-60., 0.) + 60.) / 60.
}

unsafe fn paint(hwnd: HWND, s: &State) {
    let mut ps = PAINTSTRUCT::default();
    let screen = BeginPaint(hwnd, &mut ps);
    let dc = CreateCompatibleDC(screen);
    let bmp = CreateCompatibleBitmap(screen, s.width.max(1), s.height.max(1));
    let old = SelectObject(dc, bmp);
    let rect = RECT {
        left: 0,
        top: 0,
        right: s.width,
        bottom: s.height,
    };
    let bg = CreateSolidBrush(rgb(BG));
    FillRect(dc, &rect, bg);
    DeleteObject(bg);
    {
        let c = Canvas::new(dc, s.width, s.height);
        paint_header(&c, s);
        match s.page {
            1 => paint_settings(&c, s),
            2 => paint_journal(&c, s),
            _ => paint_monitor(&c, dc, s),
        }
        let msg = clip(&s.message, 120);
        c.text(24, 786, &msg, 0, if s.failed() { RED } else { MUTED });
    }
    BitBlt(screen, 0, 0, s.width, s.height, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    EndPaint(hwnd, &ps);
}
unsafe fn paint_header(c: &Canvas, s: &State) {
    c.text(24, 18, "EarGuard", 4, TEXT);
    c.text(168, 28, &format!("v{VERSION}"), 0, MUTED);
    for (i, label, x, r) in [
        (0u8, "Monitor", 300, 430),
        (1, "Einstellungen", 442, 610),
        (2, "Verlauf", 622, 742),
    ] {
        let on = s.page == i;
        c.box_(
            x,
            16,
            r,
            52,
            if on { ACCENT_DIM } else { CARD },
            if on { ACCENT } else { EDGE },
            16,
        );
        c.text(x + 16, 24, label, 1, if on { ACCENT } else { TEXT });
    }
    c.box_(756, 16, 860, 52, CARD, EDGE, 16);
    c.text(774, 24, if s.paused { "Weiter" } else { "Pause" }, 1, TEXT);
    let pin = s.cfg.app.always_on_top;
    c.box_(
        872,
        16,
        976,
        52,
        if pin { ACCENT_DIM } else { CARD },
        if pin { ACCENT } else { EDGE },
        16,
    );
    c.text(
        888,
        24,
        if pin { "Fixiert" } else { "Frei" },
        1,
        if pin { ACCENT } else { TEXT },
    );
}
unsafe fn paint_monitor(c: &Canvas, dc: HDC, s: &State) {
    c.box_(20, 76, 688, 122, CARD, EDGE, 12);
    let name = clip(
        &s.devices
            .get(s.source)
            .map(|d| d.name.as_str())
            .unwrap_or("kein Gerät"),
        62,
    );
    c.text(34, 90, &name, 2, TEXT);
    c.text(656, 90, "⌄", 2, MUTED);
    c.box_(700, 76, 888, 122, CARD, EDGE, 12);
    c.text(714, 90, &clip(&s.cfg.active, 16), 2, TEXT);
    c.text(856, 90, "⌄", 2, MUTED);
    c.box_(900, 76, 980, 122, CARD, EDGE, 12);
    c.text(922, 90, "Neu", 2, ACCENT);

    c.box_(20, 134, 980, 312, CARD, EDGE, 16);
    let color = if s.paused {
        MUTED
    } else if s.failed() {
        RED
    } else {
        match s.reading.status {
            0 => ACCENT,
            1 => WARN,
            _ => RED,
        }
    };
    let big = if s.paused {
        "Pause".into()
    } else {
        format!("{:.1}", s.reading.lufs)
    };
    c.text(40, 150, &big, 5, color);
    c.text(
        40,
        214,
        if s.paused {
            "MESSUNG AUS"
        } else {
            "LUFS KURZZEIT"
        },
        0,
        MUTED,
    );
    c.text(
        40,
        248,
        if s.failed() {
            "Audiofehler"
        } else {
            dsp::status_name(s.reading.status)
        },
        3,
        color,
    );
    if s.failed() {
        c.box_(250, 242, 430, 276, BG, RED, 10);
        c.text(268, 250, "Erneut verbinden", 1, RED);
    }
    let warn_at = s.cfg.profile().warning;
    for (i, (label, value, col)) in [
        ("LUFS", s.reading.lufs, ACCENT),
        ("RMS", s.reading.rms, BLUE),
        ("PEAK", s.reading.peak, zone(s.reading.peak, warn_at)),
    ]
    .iter()
    .enumerate()
    {
        let y = 158 + i as i32 * 44;
        c.text(360, y, label, 0, MUTED);
        c.bar(430, y + 4, 390, 12, frac(*value), *col);
        if *label == "PEAK" {
            let hx = 430 + (390. * frac(s.hold_peak)) as i32;
            c.line(hx, y, hx, y + 20, WARN);
        }
        c.text(834, y - 2, &format!("{value:.1}"), 2, TEXT);
    }

    c.box_(20, 324, 980, 546, CARD, EDGE, 16);
    c.text(36, 336, "Verlauf · 36 Sekunden", 2, TEXT);
    c.text(700, 340, "LUFS", 0, ACCENT);
    c.text(770, 340, "Peak", 0, BLUE);
    c.text(840, 340, "Warnung", 0, WARN);
    let top = 378;
    let bottom = 524;
    let left = 78;
    let right = 956;
    for db in [-60, -40, -20, 0] {
        let y = bottom - (db + 60) * (bottom - top) / 60;
        c.text(28, y - 8, &format!("{db}"), 0, MUTED);
        c.line(left, y, right, y, EDGE);
    }
    let wy = bottom - ((warn_at.clamp(-60., 0.) + 60.) / 60. * (bottom - top) as f32) as i32;
    c.line(left, wy, right, wy, WARN);
    let py = |v: f32| bottom - ((v.clamp(-60., 0.) + 60.) / 60. * (bottom - top) as f32) as i32;
    if s.history.len() > 1 {
        let mut lufs_points = vec![POINT { x: 0, y: 0 }; s.history.len()];
        let mut peak_points = vec![POINT { x: 0, y: 0 }; s.history.len()];
        let n = s.history.len() as i32;
        for (i, r) in s.history.iter().enumerate() {
            let x = left + (i as i32 * (right - left) / (n - 1).max(1));
            lufs_points[i] = POINT {
                x: c.x(x),
                y: c.y(py(r.lufs)),
            };
            peak_points[i] = POINT {
                x: c.x(x),
                y: c.y(py(r.peak)),
            };
        }
        for (points, color) in [(&lufs_points, ACCENT), (&peak_points, BLUE)] {
            let pen = CreatePen(PS_SOLID, 2, rgb(color));
            let oldp = SelectObject(dc, pen);
            Polyline(dc, points.as_ptr(), points.len() as i32);
            SelectObject(dc, oldp);
            DeleteObject(pen);
        }
    }

    for (i, (label, mode)) in [
        ("Monitor", Mode::Monitor),
        ("Peak Guard", Mode::PeakGuard),
        ("Smart", Mode::Smart),
    ]
    .iter()
    .enumerate()
    {
        let x = 20 + i as i32 * 324;
        let on = s.cfg.mode == *mode;
        c.box_(
            x,
            558,
            x + 312,
            604,
            if on { ACCENT_DIM } else { CARD },
            if on { ACCENT } else { EDGE },
            12,
        );
        c.text(x + 18, 570, label, 2, if on { ACCENT } else { TEXT });
    }
    let cards = [
        ("ÜBER SCHWELLE", clock(s.hot), WARN),
        ("DOSIS*", format!("{:.1} %", s.reading.dose), TEXT),
        ("SITZUNG", clock(s.elapsed()), TEXT),
        (
            "KONTEXT",
            if s.cfg.profile().context {
                dsp::context_name(s.reading.context).to_string()
            } else {
                "aus".into()
            },
            MUTED,
        ),
    ];
    for (i, (label, value, col)) in cards.iter().enumerate() {
        let x = 20 + i as i32 * 242;
        c.box_(x, 616, x + 230, 686, CARD, EDGE, 12);
        c.text(x + 14, 626, label, 0, MUTED);
        c.text(x + 14, 648, value, 2, *col);
    }
    let p = s.cfg.profile();
    let spl = if s.reading.rms < -80. {
        "—".into()
    } else {
        format!("~{:.0} dB", 100. + s.reading.rms + p.offset)
    };
    let guard = if s.route.is_some() {
        "Routing aktiv. Direkten Wiedergabepfad der Quelle stummschalten, sonst hörst du doppelt."
    } else if s.cfg.mode == Mode::Monitor {
        "Monitor. Das Signal bleibt unverändert. SPL ist unkalibriert."
    } else {
        "Regelt die Windows-Lautstärke dieses Geräts. Keine Sample-Begrenzung ohne Routing."
    };
    c.text(24, 700, &format!("{guard}  ·  SPL grob {spl}"), 0, MUTED);
    c.text(
        24,
        742,
        "Leertaste Pause  ·  1–3 Modus  ·  F5 Geräte  ·  Esc in den Tray",
        0,
        MUTED,
    );
}
unsafe fn paint_settings(c: &Canvas, s: &State) {
    c.box_(16, 72, 492, 748, CARD, EDGE, 16);
    c.box_(508, 72, 984, 748, CARD, EDGE, 16);
    c.text(32, 86, "DIESES PROFIL", 0, MUTED);
    c.text(524, 86, "DIESES PROGRAMM", 0, MUTED);
    let p = s.cfg.profile();
    let sliders = [
        (1, 118, "Ziel-Lautheit", p.target, -36., -10., "LUFS"),
        (2, 176, "Ceiling", p.ceiling, -12., -0.5, "dB"),
        (3, 234, "Warnschwelle", p.warning, -18., 0., "dBTP"),
        (4, 292, "Anzeige-Offset", p.offset, -30., 30., "dB"),
    ];
    for (_, y, label, v, min, max, unit) in sliders {
        c.text(32, y, label, 1, TEXT);
        c.text(360, y, &format!("{v:.1} {unit}"), 1, ACCENT);
        c.box_(48, y + 26, 408, y + 34, TRACK, TRACK, 8);
        let knob = 48 + ((v - min) / (max - min) * 360.) as i32;
        c.box_(48, y + 26, knob.max(52), y + 34, ACCENT, ACCENT, 8);
        c.box_(knob - 7, y + 20, knob + 7, y + 40, ACCENT, ACCENT, 14);
    }
    c.text(
        32,
        360,
        "Offset ändert nur die grobe SPL-Anzeige, nicht das Signal.",
        0,
        MUTED,
    );
    for (i, label) in [
        "Profil zurücksetzen",
        "Profil kopieren",
        "Profil löschen",
        "Dosis zurücksetzen",
        "Ordner öffnen",
    ]
    .iter()
    .enumerate()
    {
        let y = 392 + i as i32 * 52;
        c.box_(32, y, 460, y + 40, BG, EDGE, 10);
        c.text(48, y + 10, label, 1, TEXT);
    }
    let rows = toggle_rows(s);
    for (i, row) in rows.iter().enumerate() {
        let y = 118 + i as i32 * 46;
        c.box_(
            528,
            y,
            548,
            y + 20,
            if row.on { ACCENT } else { BG },
            EDGE,
            5,
        );
        if row.on {
            c.text(531, y - 1, "✓", 1, BG);
        }
        c.text(560, y, &row.label, 1, TEXT);
        if !row.detail.is_empty() {
            c.box_(860, y - 4, 960, y + 24, BG, EDGE, 8);
            c.text(874, y, &row.detail, 0, ACCENT);
        }
    }
    c.text(528, 500, "Nachtfenster", 1, TEXT);
    let a = &s.cfg.app;
    c.text(528, 528, &format!("{:02}:00", a.night_start), 2, TEXT);
    c.box_(610, 524, 642, 556, BG, EDGE, 8);
    c.text(620, 530, "−", 2, TEXT);
    c.box_(650, 524, 682, 556, BG, EDGE, 8);
    c.text(660, 530, "+", 2, TEXT);
    c.text(704, 528, &format!("{:02}:00", a.night_end), 2, TEXT);
    c.box_(786, 524, 818, 556, BG, EDGE, 8);
    c.text(796, 530, "−", 2, TEXT);
    c.box_(826, 524, 858, 556, BG, EDGE, 8);
    c.text(836, 530, "+", 2, TEXT);
    c.text(528, 576, "Nachtprofil", 0, MUTED);
    c.box_(528, 598, 820, 636, BG, EDGE, 10);
    c.text(542, 608, &clip(&a.night_profile, 24), 1, TEXT);
    c.text(
        528,
        660,
        "Modus merken startet die Regelung ohne neue Rückfrage.",
        0,
        MUTED,
    );
    c.text(
        528,
        682,
        "Warnblinken nutzt das Fenster, keinen Ton.",
        0,
        MUTED,
    );
    c.text(528, 708, &clip(&s.path.display().to_string(), 62), 0, MUTED);
}
struct ToggleRow {
    on: bool,
    label: String,
    detail: String,
}
fn toggle_rows(s: &State) -> [ToggleRow; 8] {
    let p = s.cfg.profile();
    let a = &s.cfg.app;
    [
        ToggleRow {
            on: p.context,
            label: "Kontext-Erkennung".into(),
            detail: String::new(),
        },
        ToggleRow {
            on: a.alerts,
            label: "Warnblinken".into(),
            detail: format!("{}s", a.alert_cooldown_secs),
        },
        ToggleRow {
            on: a.always_on_top,
            label: "Immer im Vordergrund".into(),
            detail: String::new(),
        },
        ToggleRow {
            on: a.start_in_tray,
            label: "Start im Infobereich".into(),
            detail: String::new(),
        },
        ToggleRow {
            on: a.remember_device,
            label: "Letztes Gerät merken".into(),
            detail: String::new(),
        },
        ToggleRow {
            on: a.remember_mode,
            label: "Modus merken".into(),
            detail: String::new(),
        },
        ToggleRow {
            on: a.night_enabled,
            label: "Nachtprofil automatisch".into(),
            detail: String::new(),
        },
        ToggleRow {
            on: false,
            label: "Peak-Hold".into(),
            detail: format!("{}s", a.peak_hold_secs),
        },
    ]
}
unsafe fn paint_journal(c: &Canvas, s: &State) {
    c.text(
        24,
        84,
        &format!("{} Ereignisse · neueste oben", s.events.len()),
        2,
        TEXT,
    );
    c.box_(760, 76, 900, 114, CARD, EDGE, 10);
    c.text(784, 86, "Ordner", 1, TEXT);
    c.box_(912, 76, 980, 114, CARD, RED, 10);
    c.text(928, 86, "Leer", 1, RED);
    c.box_(20, 128, 980, 760, CARD, EDGE, 16);
    if s.events.is_empty() {
        c.text(
            40,
            160,
            "Noch kein Ausschlag über der Warnschwelle in dieser Datei.",
            1,
            MUTED,
        );
        c.text(
            40,
            188,
            "Der Verlauf bleibt lokal unter %APPDATA%\\EarGuard\\verlauf.tsv.",
            0,
            MUTED,
        );
        return;
    }
    c.text(40, 142, "ZEIT", 0, MUTED);
    c.text(250, 142, "LUFS", 0, MUTED);
    c.text(360, 142, "PEAK", 0, MUTED);
    c.text(480, 142, "RMS", 0, MUTED);
    c.text(600, 142, "PROFIL", 0, MUTED);
    for (i, m) in s.events.iter().take(16).enumerate() {
        let y = 172 + i as i32 * 34;
        if i % 2 == 0 {
            c.box_(32, y - 4, 968, y + 26, BG, BG, 6);
        }
        c.text(40, y, &m.at, 1, TEXT);
        c.text(250, y, &format!("{:.1}", m.lufs), 1, ACCENT);
        c.text(
            360,
            y,
            &format!("{:.1}", m.peak),
            1,
            if m.peak >= -3. { RED } else { BLUE },
        );
        c.text(480, y, &format!("{:.1}", m.rms), 1, MUTED);
        c.text(600, y, &clip(&m.profile, 28), 1, TEXT);
    }
}

enum Hit {
    None,
    Tab(u8),
    Pause,
    Pin,
    Device,
    Profile,
    Refresh,
    Mode(Mode),
    Slider(i32),
    Toggle(u8),
    Chip,
    Night(i8),
    NightProfile,
    Action(u8),
}
fn hit(s: &State, x: i32, y: i32) -> Hit {
    if (16..=52).contains(&y) {
        if (300..=430).contains(&x) {
            return Hit::Tab(0);
        }
        if (442..=610).contains(&x) {
            return Hit::Tab(1);
        }
        if (622..=742).contains(&x) {
            return Hit::Tab(2);
        }
        if (756..=860).contains(&x) {
            return Hit::Pause;
        }
        if (872..=976).contains(&x) {
            return Hit::Pin;
        }
    }
    match s.page {
        1 => hit_settings(x, y),
        2 => hit_journal(x, y),
        _ => hit_monitor(s, x, y),
    }
}
fn hit_monitor(s: &State, x: i32, y: i32) -> Hit {
    if (76..=122).contains(&y) {
        if (20..=688).contains(&x) {
            return Hit::Device;
        }
        if (700..=888).contains(&x) {
            return Hit::Profile;
        }
        if (900..=980).contains(&x) {
            return Hit::Refresh;
        }
    }
    if (558..=604).contains(&y) {
        if (20..=332).contains(&x) {
            return Hit::Mode(Mode::Monitor);
        }
        if (344..=656).contains(&x) {
            return Hit::Mode(Mode::PeakGuard);
        }
        if (668..=980).contains(&x) {
            return Hit::Mode(Mode::Smart);
        }
    }
    if s.failed() && (242..=276).contains(&y) && (250..=430).contains(&x) {
        return Hit::Action(8);
    }
    Hit::None
}
fn hit_settings(x: i32, y: i32) -> Hit {
    for (id, sy) in [(1, 118), (2, 176), (3, 234), (4, 292)] {
        if (sy + 12..=sy + 48).contains(&y) && (40..=420).contains(&x) {
            return Hit::Slider(id);
        }
    }
    for i in 0..5 {
        let sy = 392 + i * 52;
        if (sy..=sy + 40).contains(&y) && (32..=460).contains(&x) {
            return Hit::Action(i as u8 + 1);
        }
    }
    for i in 0..8 {
        let sy = 118 + i * 46;
        if (sy - 6..=sy + 28).contains(&y) && (520..=968).contains(&x) {
            if i == 1 && x >= 850 {
                return Hit::Chip;
            }
            return Hit::Toggle(i as u8);
        }
    }
    if (524..=556).contains(&y) {
        if (610..=642).contains(&x) {
            return Hit::Night(-1);
        }
        if (650..=682).contains(&x) {
            return Hit::Night(1);
        }
        if (786..=818).contains(&x) {
            return Hit::Night(-2);
        }
        if (826..=858).contains(&x) {
            return Hit::Night(2);
        }
    }
    if (598..=636).contains(&y) && (528..=820).contains(&x) {
        return Hit::NightProfile;
    }
    Hit::None
}
fn hit_journal(x: i32, y: i32) -> Hit {
    if (76..=114).contains(&y) {
        if (760..=900).contains(&x) {
            return Hit::Action(5);
        }
        if (912..=980).contains(&x) {
            return Hit::Action(7);
        }
    }
    Hit::None
}

fn pos(s: &State, lp: LPARAM) -> (i32, i32) {
    let x = (lp as u16 as i16) as i32;
    let y = ((lp >> 16) as u16 as i16) as i32;
    (x * LW / s.width.max(1), y * LH / s.height.max(1))
}
fn confirm_volume(hwnd: HWND) -> bool {
    let text = wide("Peak Guard und Smart ändern die Windows-Lautstärke dieses Geräts für alle Programme. Sehr kurze Spitzen können trotzdem durchkommen.\n\nFortfahren?");
    let title = wide("Systemlautstärke regeln?");
    unsafe {
        MessageBoxW(
            hwnd,
            text.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) == IDYES
    }
}
fn flash(hwnd: HWND) {
    unsafe {
        let mut info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_ALL,
            uCount: 3,
            dwTimeout: 0,
        };
        FlashWindowEx(&mut info);
    }
}
fn apply_top(hwnd: HWND, on: bool) {
    unsafe {
        SetWindowPos(
            hwnd,
            if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}
fn open_dir(path: &std::path::Path) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        let w = wide(&parent.display().to_string());
        let op = wide("open");
        unsafe {
            ShellExecuteW(
                null_mut(),
                op.as_ptr(),
                w.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
    }
}
unsafe fn popup(hwnd: HWND, items: &[(usize, String, bool)]) -> usize {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return 0;
    }
    for (id, label, checked) in items {
        AppendMenuW(
            menu,
            MF_STRING | if *checked { MF_CHECKED } else { MF_UNCHECKED },
            *id,
            wide(label).as_ptr(),
        );
    }
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let id = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    ) as usize;
    DestroyMenu(menu);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    id
}
unsafe fn tray_icon(hwnd: HWND, action: u32, tip: &str) -> bool {
    let mut n = NOTIFYICONDATAW::default();
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = TRAY;
    n.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
    let text: Vec<u16> = tip.encode_utf16().take(127).chain(Some(0)).collect();
    n.szTip[..text.len()].copy_from_slice(&text);
    Shell_NotifyIconW(action, &n) != 0
}
fn act(hwnd: HWND, s: &mut State, hit: Hit) {
    match hit {
        Hit::None => {}
        Hit::Tab(p) => s.page = p,
        Hit::Pause => s.pause_toggle(),
        Hit::Pin => {
            s.cfg.app.always_on_top = !s.cfg.app.always_on_top;
            apply_top(hwnd, s.cfg.app.always_on_top);
            s.persist();
        }
        Hit::Device => {
            let items: Vec<_> = s
                .devices
                .iter()
                .enumerate()
                .map(|(i, d)| (i + 1, d.name.clone(), i == s.source))
                .collect();
            let choice = unsafe { popup(hwnd, &items) };
            if choice > 0 && choice <= s.devices.len() {
                let i = choice - 1;
                if s.route.as_ref() == Some(&s.devices[i].id) {
                    s.message = "Quelle und Routing-Ziel müssen verschieden sein.".into();
                } else if i != s.source {
                    s.source = i;
                    s.cfg.mode = Mode::Monitor;
                    s.endpoint = false;
                    s.restart();
                    s.persist();
                }
            }
        }
        Hit::Profile => {
            let items: Vec<_> = s
                .cfg
                .profiles
                .keys()
                .enumerate()
                .map(|(i, k)| (i + 1, k.clone(), *k == s.cfg.active))
                .collect();
            let choice = unsafe { popup(hwnd, &items) };
            if let Some((_, name, _)) = items.iter().find(|(i, _, _)| *i == choice) {
                s.night_override = true;
                s.in_night = false;
                s.day_profile = name.clone();
                s.cfg.active = name.clone();
                s.commit();
            }
        }
        Hit::Refresh | Hit::Action(8) => s.refresh_devices(),
        Hit::Mode(m) => s.select_mode(hwnd, m),
        Hit::Slider(_) => {}
        Hit::Toggle(i) => toggle(s, hwnd, i),
        Hit::Chip => {
            if s.page == 1 {
                // chip click is cooldown; peak-hold row also arrives as Toggle(7) except right side
                s.cfg.app.alert_cooldown_secs =
                    config::next_cooldown(s.cfg.app.alert_cooldown_secs);
                s.persist();
            }
        }
        Hit::Night(dir) => {
            if dir.abs() == 1 {
                s.cfg.app.night_start =
                    s.cfg
                        .app
                        .night_start
                        .wrapping_add(if dir > 0 { 1 } else { 23 })
                        % 24;
            } else {
                s.cfg.app.night_end =
                    s.cfg
                        .app
                        .night_end
                        .wrapping_add(if dir > 0 { 1 } else { 23 })
                        % 24;
            }
            s.persist();
        }
        Hit::NightProfile => {
            let keys: Vec<String> = s.cfg.profiles.keys().cloned().collect();
            if keys.is_empty() {
                return;
            }
            let i = keys
                .iter()
                .position(|k| k == &s.cfg.app.night_profile)
                .unwrap_or(0);
            s.cfg.app.night_profile = keys[(i + 1) % keys.len()].clone();
            s.persist();
        }
        Hit::Action(1) => {
            s.cfg.reset_active_to_bundled();
            s.commit();
            s.message = "Profil auf die mitgelieferten Werte gesetzt.".into();
        }
        Hit::Action(2) => {
            let name = s.cfg.duplicate_active();
            s.night_override = true;
            s.day_profile = name.clone();
            s.commit();
            s.message = format!("Profil kopiert: {name}");
        }
        Hit::Action(3) => match s.cfg.delete_active() {
            Ok(()) => {
                s.day_profile = s.cfg.active.clone();
                s.commit();
                s.message = "Eigenes Profil gelöscht.".into();
            }
            Err(e) => s.message = e,
        },
        Hit::Action(4) => {
            s.controls.request_dose_reset();
            s.reading.dose = 0.;
            s.message = "Digitale Dosis zurückgesetzt.".into();
        }
        Hit::Action(5) => open_dir(&s.path),
        Hit::Action(7) => {
            s.events.clear();
            config::clear_journal();
            s.message = "Verlauf geleert.".into();
        }
        Hit::Action(_) => {}
    }
    let _ = hwnd;
}
fn toggle(s: &mut State, hwnd: HWND, i: u8) {
    match i {
        0 => profile_mut(&mut s.cfg).context = !s.cfg.profile().context,
        1 => s.cfg.app.alerts = !s.cfg.app.alerts,
        2 => {
            s.cfg.app.always_on_top = !s.cfg.app.always_on_top;
            apply_top(hwnd, s.cfg.app.always_on_top);
        }
        3 => s.cfg.app.start_in_tray = !s.cfg.app.start_in_tray,
        4 => s.cfg.app.remember_device = !s.cfg.app.remember_device,
        5 => {
            s.cfg.app.remember_mode = !s.cfg.app.remember_mode;
            if s.cfg.app.remember_mode {
                s.message =
                    "Beim nächsten Start gilt der letzte Modus, auch die Lautstärkeregelung."
                        .into();
            }
        }
        6 => s.cfg.app.night_enabled = !s.cfg.app.night_enabled,
        7 => s.cfg.app.peak_hold_secs = config::next_hold(s.cfg.app.peak_hold_secs),
        _ => return,
    }
    s.commit();
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let s = &mut *ptr;
    match msg {
        WM_SIZE => {
            s.width = (lp as u16 as i32).max(1);
            s.height = ((lp >> 16) as u16 as i32).max(1);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lp as *mut MINMAXINFO);
            info.ptMinTrackSize.x = 860;
            info.ptMinTrackSize.y = 680;
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd, s);
            0
        }
        WM_TIMER => {
            s.tick(hwnd);
            if IsWindowVisible(hwnd) != 0 {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = pos(s, lp);
            let h = hit(s, x, y);
            if let Hit::Slider(id) = h {
                s.drag = id;
                s.apply_slider(id, x);
                SetCapture(hwnd);
            } else {
                act(hwnd, s, h);
            }
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            if s.drag != 0 {
                let (x, _) = pos(s, lp);
                s.apply_slider(s.drag, x);
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if s.drag != 0 {
                s.drag = 0;
                ReleaseCapture();
                s.persist();
            }
            0
        }
        WM_KEYDOWN => {
            match wp as u16 {
                0x20 => s.pause_toggle(),
                0x31 => s.select_mode(hwnd, Mode::Monitor),
                0x32 => s.select_mode(hwnd, Mode::PeakGuard),
                0x33 => s.select_mode(hwnd, Mode::Smart),
                0x74 => s.refresh_devices(),
                0x1B => {
                    if s.tray {
                        ShowWindow(hwnd, SW_HIDE);
                    }
                }
                _ => return DefWindowProcW(hwnd, msg, wp, lp),
            }
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_CLOSE => {
            if s.tray {
                ShowWindow(hwnd, SW_HIDE);
            } else {
                DestroyWindow(hwnd);
            }
            0
        }
        TRAY => {
            match lp as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
                WM_RBUTTONUP => {
                    let id = popup(
                        hwnd,
                        &[
                            (1, "Öffnen".into(), false),
                            (
                                2,
                                if s.paused {
                                    "Weiter".into()
                                } else {
                                    "Pause".into()
                                },
                                false,
                            ),
                            (3, "Beenden".into(), false),
                        ],
                    );
                    if id == 1 {
                        ShowWindow(hwnd, SW_RESTORE);
                        SetForegroundWindow(hwnd);
                    }
                    if id == 2 {
                        s.pause_toggle();
                    }
                    if id == 3 {
                        DestroyWindow(hwnd);
                    }
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            s.persist();
            if s.tray {
                tray_icon(hwnd, NIM_DELETE, "");
                s.tray = false;
            }
            s.session.take();
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn run(
    devices: Vec<Device>,
    source: usize,
    route: Option<String>,
    cfg: Config,
    path: PathBuf,
    controls: Arc<Controls>,
) -> Result<(), String> {
    unsafe {
        SetProcessDpiAwarenessContext(-4isize as _);
        let instance = GetModuleHandleW(null());
        let class = wide("EarGuardWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..WNDCLASSW::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err("Fensterklasse konnte nicht registriert werden".into());
        }
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class.as_ptr(),
            wide(&format!("EarGuard {VERSION}")).as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1060,
            900,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err("Fenster konnte nicht erstellt werden".into());
        }
        let events = config::load_journal();
        let day = cfg.active.clone();
        let mut state = Box::new(State {
            devices,
            source,
            route,
            endpoint: false,
            cfg,
            path,
            controls,
            session: None,
            reading: Reading {
                lufs: -100.,
                rms: -100.,
                peak: -100.,
                ..Reading::default()
            },
            history: VecDeque::with_capacity(360),
            message: "Bereit.".into(),
            drag: 0,
            tray: false,
            width: LW,
            height: LH,
            page: 0,
            paused: false,
            started: Instant::now(),
            paused_accum: Duration::ZERO,
            pause_began: None,
            hold_peak: -100.,
            hold_until: Instant::now(),
            hot: Duration::ZERO,
            last_status: 0,
            last_alert: Instant::now() - Duration::from_secs(60),
            last_mark: Instant::now() - Duration::from_secs(60),
            events,
            day_profile: day,
            in_night: false,
            night_override: false,
            ticks: 0,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut State) as isize);
        state.tray = tray_icon(hwnd, NIM_ADD, "EarGuard");
        if !state.tray {
            state.tray = tray_icon(hwnd, NIM_ADD, "EarGuard");
        }
        apply_top(hwnd, state.cfg.app.always_on_top);
        state.restart();
        SetTimer(hwnd, 1, 100, None);
        let hide = state.cfg.app.start_in_tray && state.tray;
        ShowWindow(hwnd, if hide { SW_HIDE } else { SW_SHOW });
        UpdateWindow(hwnd);
        let mut msg = MSG::default();
        loop {
            let result = GetMessageW(&mut msg, null_mut(), 0, 0);
            if result <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}
