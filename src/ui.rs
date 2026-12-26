use crate::{
    audio::{Controls, Device, Session},
    config::{Config, Mode},
    dsp::{self, Reading},
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::Arc,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
        Shell::{
            Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
        },
        WindowsAndMessaging::*,
    },
};

const TRAY: u32 = WM_APP + 1;
const BG: u32 = 0x10151e;
const CARD: u32 = 0x192230;
const EDGE: u32 = 0x2a3748;
const TEXT: u32 = 0xe7edf5;
const MUTED: u32 = 0x9aabc0;
const ACCENT: u32 = 0x55d6c2;
const BLUE: u32 = 0x7ca8ff;
const WARN: u32 = 0xf2bc68;
const RED: u32 = 0xf27983;
fn rgb(c: u32) -> u32 {
    ((c >> 16) & 255) | (c & 0xff00) | ((c & 255) << 16)
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn profile_mut(c: &mut Config) -> &mut crate::config::Profile {
    c.profiles.get_mut(&c.active).unwrap()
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
}
impl State {
    fn restart(&mut self) {
        self.session.take();
        self.history.clear();
        self.reading = Reading {
            lufs: -100.,
            rms: -100.,
            peak: -100.,
            ..Reading::default()
        };
        self.controls.update(self.cfg.mode, self.cfg.profile());
        self.session = Some(Session::start(
            self.devices[self.source].id.clone(),
            self.route.clone(),
            self.endpoint,
            self.controls.clone(),
        ));
        self.message = "Audio wird verbunden …".into();
    }
    fn save(&mut self) {
        self.controls.update(self.cfg.mode, self.cfg.profile());
        if let Err(e) = self.cfg.save(&self.path) {
            self.message = format!("Speichern fehlgeschlagen: {e}");
        }
    }
    fn tick(&mut self) {
        if let Some(s) = &mut self.session {
            while let Ok(r) = s.readings.pop() {
                self.reading = r;
                if self.history.len() == 180 {
                    self.history.pop_front();
                }
                self.history.push_back(r);
            }
            while let Ok(e) = s.events.try_recv() {
                self.message = e;
            }
        }
    }
    fn select_mode(&mut self, mode: Mode) {
        if self.cfg.mode == mode {
            if self.message.starts_with("Audiofehler") {
                self.restart();
            }
            return;
        }
        let endpoint = self.route.is_none() && mode != Mode::Monitor;
        self.cfg.mode = mode;
        if endpoint != self.endpoint {
            self.endpoint = endpoint;
            self.restart();
        }
        self.save();
    }
    fn slider(&mut self, which: i32, x: i32) {
        let t = ((x - 292) as f32 / 390.).clamp(0., 1.);
        let p = profile_mut(&mut self.cfg);
        match which {
            1 => p.target = (-36. + 26. * t).round(),
            2 => p.ceiling = ((-12. + 11.5 * t) * 2.).round() / 2.,
            3 => p.offset = (-30. + 60. * t).round(),
            _ => (),
        }
        self.controls.update(self.cfg.mode, self.cfg.profile());
    }
}

struct Canvas {
    dc: HDC,
    sx: f64,
    sy: f64,
    fonts: [HFONT; 5],
}
impl Canvas {
    unsafe fn new(dc: HDC, w: i32, h: i32) -> Self {
        let sx = w as f64 / 860.;
        let sy = h as f64 / 720.;
        let scale = sx.min(sy);
        let sizes = [(12, 400), (14, 400), (16, 500), (20, 600), (29, 650)];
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
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts {
                DeleteObject(f);
            }
        }
    }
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
        c.text(24, 12, "EarGuard", 4, TEXT);
        c.text(186, 25, "LOCAL AUDIO MONITOR", 0, MUTED);
        let failed = s.message.starts_with("Audiofehler");
        let status_color = if failed {
            RED
        } else {
            match s.reading.status {
                0 => ACCENT,
                1 => WARN,
                _ => RED,
            }
        };
        c.box_(650, 17, 836, 53, CARD, status_color, 20);
        c.text(
            665,
            23,
            if failed {
                "Audiofehler"
            } else {
                dsp::status_name(s.reading.status)
            },
            2,
            status_color,
        );
        c.text(24, 65, "Ausgabegerät · Quelle", 0, MUTED);
        c.text(641, 65, "Profil", 0, MUTED);
        c.box_(24, 84, 626, 119, CARD, EDGE, 10);
        let name: String = s.devices[s.source].name.chars().take(58).collect();
        c.text(36, 90, &name, 2, TEXT);
        c.text(605, 90, "⌄", 2, MUTED);
        c.box_(641, 84, 836, 119, CARD, EDGE, 10);
        c.text(652, 90, &s.cfg.active, 2, TEXT);
        c.text(811, 90, "⌄", 2, MUTED);
        c.box_(24, 135, 836, 345, CARD, EDGE, 16);
        c.text(40, 145, "Pegelverlauf", 3, TEXT);
        c.text(550, 152, "● LUFS", 1, ACCENT);
        c.text(650, 152, "● Peak", 1, BLUE);
        let top = 190;
        let bottom = 327;
        let left = 84;
        let right = 817;
        for db in [-60, -40, -20, 0] {
            let y = bottom - (db + 60) * (bottom - top) / 60;
            c.text(39, y - 8, &format!("{db}"), 0, MUTED);
            c.line(left, y, right, y, EDGE);
        }
        let py = |v: f32| bottom - ((v.clamp(-60., 0.) + 60.) / 60. * (bottom - top) as f32) as i32;
        let mut lufs_points = [POINT { x: 0, y: 0 }; 180];
        let mut peak_points = [POINT { x: 0, y: 0 }; 180];
        for (i, r) in s.history.iter().enumerate() {
            let x = right - ((s.history.len() - 1 - i) as i32 * (right - left) / 179);
            lufs_points[i] = POINT {
                x: c.x(x),
                y: c.y(py(r.lufs)),
            };
            peak_points[i] = POINT {
                x: c.x(x),
                y: c.y(py(r.peak)),
            };
        }
        if s.history.len() > 1 {
            for (points, color) in [(&lufs_points, ACCENT), (&peak_points, BLUE)] {
                let pen = CreatePen(PS_SOLID, 1, rgb(color));
                let old = SelectObject(dc, pen);
                Polyline(dc, points.as_ptr(), s.history.len() as i32);
                SelectObject(dc, old);
                DeleteObject(pen);
            }
        }
        for (i, (label, value, color)) in [
            ("KURZZEIT", format!("{:.1} LUFS", s.reading.lufs), ACCENT),
            ("RMS", format!("{:.1} dBFS", s.reading.rms), TEXT),
            ("TRUE PEAK", format!("{:.1} dBTP", s.reading.peak), BLUE),
            ("DOSIS*", format!("{:.1} %", s.reading.dose), TEXT),
        ]
        .iter()
        .enumerate()
        {
            let x = 24 + i as i32 * 205;
            c.box_(x, 359, x + 196, 426, CARD, EDGE, 12);
            c.text(x + 12, 365, label, 0, MUTED);
            c.text(x + 12, 386, value, 3, *color);
        }
        c.text(24, 441, "Regelung", 2, TEXT);
        for (i, (label, mode)) in [
            ("Monitor Only", Mode::Monitor),
            ("Peak Guard", Mode::PeakGuard),
            ("Smart Auto-Gain", Mode::Smart),
        ]
        .iter()
        .enumerate()
        {
            let x = 180 + i as i32 * 219;
            let selected = s.cfg.mode == *mode;
            c.box_(
                x,
                438,
                x + 209,
                477,
                if selected { 0x21413f } else { CARD },
                if selected { ACCENT } else { EDGE },
                12,
            );
            c.text(x + 14, 446, label, 2, if selected { ACCENT } else { TEXT });
        }
        let p = s.cfg.profile();
        for (i, (label, v, min, max, unit)) in [
            ("Ziel-Lautheit", p.target, -36., -10., "LUFS"),
            ("Max-Ceiling", p.ceiling, -12., -0.5, "dB"),
            ("Kopfhörer-Offset", p.offset, -30., 30., "dB"),
        ]
        .iter()
        .enumerate()
        {
            let y = 493 + i as i32 * 48;
            c.text(24, y + 2, label, 2, TEXT);
            c.box_(292, y + 10, 682, y + 16, EDGE, EDGE, 6);
            let knob = 292 + ((v - min) / (max - min) * 390.) as i32;
            c.box_(292, y + 10, knob.max(294), y + 16, ACCENT, ACCENT, 6);
            c.box_(knob - 7, y + 6, knob + 7, y + 20, ACCENT, ACCENT, 14);
            c.text(705, y + 2, &format!("{v:.1} {unit}"), 2, TEXT);
        }
        c.box_(
            24,
            643,
            43,
            662,
            if p.context { ACCENT } else { CARD },
            EDGE,
            5,
        );
        c.text(51, 640, "Kontextregeln (Sprache / Musik / Impuls)", 1, TEXT);
        c.text(
            510,
            640,
            if p.context {
                dsp::context_name(s.reading.context)
            } else {
                "Kontext aus"
            },
            1,
            MUTED,
        );
        let spl = if s.reading.rms < -80. {
            "—".into()
        } else {
            format!("~{:.0} dB", 100. + s.reading.rms + p.offset)
        };
        c.text(
            24,
            667,
            &format!("* Relative Digitaldosis · SPL grob {spl} (100 + RMS + Offset, unkalibriert)"),
            0,
            MUTED,
        );
        let info = if s.route.is_some() {
            "Routing aktiv · Quelle separat stummschalten, falls nötig."
        } else {
            "Regelung verändert die Windows-Gerätelautstärke. Keine Inline-Begrenzung."
        };
        c.text(24, 685, info, 0, MUTED);
        let msg: String = s.message.chars().take(110).collect();
        c.text(
            24,
            702,
            &msg,
            0,
            if msg.starts_with("Audiofehler") {
                RED
            } else {
                MUTED
            },
        );
    }
    BitBlt(screen, 0, 0, s.width, s.height, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    EndPaint(hwnd, &ps);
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
unsafe fn tray_icon(hwnd: HWND, add: bool) -> bool {
    let mut n = NOTIFYICONDATAW::default();
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = TRAY;
    n.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
    let tip = wide("EarGuard · Lokaler Audio-Monitor");
    n.szTip[..tip.len()].copy_from_slice(&tip);
    Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &n) != 0
}
fn pos(s: &State, lp: LPARAM) -> (i32, i32) {
    let x = (lp as u16 as i16) as i32;
    let y = ((lp >> 16) as u16 as i16) as i32;
    (x * 860 / s.width.max(1), y * 720 / s.height.max(1))
}
unsafe fn click(hwnd: HWND, s: &mut State, x: i32, y: i32) {
    if (84..=119).contains(&y) && (24..=626).contains(&x) {
        let items: Vec<_> = s
            .devices
            .iter()
            .enumerate()
            .map(|(i, d)| (i + 1, d.name.clone(), i == s.source))
            .collect();
        let choice = popup(hwnd, &items);
        if choice > 0 && choice <= s.devices.len() {
            let i = choice - 1;
            if s.route.as_ref() == Some(&s.devices[i].id) {
                s.message = "Quelle und Routing-Ziel müssen verschieden sein.".into();
            } else {
                s.source = i;
                s.cfg.mode = Mode::Monitor;
                s.endpoint = false;
                s.restart();
            }
        }
    } else if (84..=119).contains(&y) && (641..=836).contains(&x) {
        let items: Vec<_> = s
            .cfg
            .profiles
            .keys()
            .enumerate()
            .map(|(i, k)| (i + 1, k.clone(), *k == s.cfg.active))
            .collect();
        let choice = popup(hwnd, &items);
        if let Some((_, name, _)) = items.iter().find(|(i, _, _)| *i == choice) {
            s.cfg.active = name.clone();
            s.save();
        }
    } else if (438..=477).contains(&y) {
        for (i, mode) in [Mode::Monitor, Mode::PeakGuard, Mode::Smart]
            .iter()
            .enumerate()
        {
            let left = 180 + i as i32 * 219;
            if (left..=left + 209).contains(&x) {
                s.select_mode(*mode);
            }
        }
    } else if (292..=690).contains(&x) && (493..=629).contains(&y) {
        let which = (y - 493) / 48 + 1;
        if which <= 3 {
            s.drag = which;
            s.slider(which, x);
            SetCapture(hwnd);
        }
    } else if (24..=480).contains(&x) && (638..=665).contains(&y) {
        let p = profile_mut(&mut s.cfg);
        p.context = !p.context;
        s.save();
    }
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
            info.ptMinTrackSize.x = 720;
            info.ptMinTrackSize.y = 620;
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd, s);
            0
        }
        WM_TIMER => {
            s.tick();
            if IsWindowVisible(hwnd) != 0 {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = pos(s, lp);
            click(hwnd, s, x, y);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            if s.drag != 0 {
                let (x, _) = pos(s, lp);
                s.slider(s.drag, x);
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            if s.drag != 0 {
                s.drag = 0;
                ReleaseCapture();
                s.save();
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_CAPTURECHANGED => {
            if s.drag != 0 {
                s.drag = 0;
                s.save();
            }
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
                        &[(1, "Öffnen".into(), false), (2, "Beenden".into(), false)],
                    );
                    if id == 1 {
                        ShowWindow(hwnd, SW_RESTORE);
                        SetForegroundWindow(hwnd);
                    }
                    if id == 2 {
                        DestroyWindow(hwnd);
                    }
                }
                _ => (),
            }
            0
        }
        WM_DESTROY => {
            if s.tray {
                tray_icon(hwnd, false);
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
    endpoint: bool,
    cfg: Config,
    path: PathBuf,
    controls: Arc<Controls>,
) -> Result<(), String> {
    unsafe {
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
            0,
            class.as_ptr(),
            wide("EarGuard").as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            900,
            770,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err("Fenster konnte nicht erstellt werden".into());
        }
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
            history: VecDeque::with_capacity(180),
            message: String::new(),
            drag: 0,
            tray: false,
            width: 860,
            height: 720,
        });
        // Explicit command-line endpoint permission only enables the capability. The mode still starts in Monitor.
        let _ = endpoint;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut State) as isize);
        state.tray = tray_icon(hwnd, true);
        state.restart();
        SetTimer(hwnd, 1, 100, None);
        ShowWindow(hwnd, SW_SHOW);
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
