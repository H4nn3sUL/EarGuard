use crate::{
    config::{Mode, Profile},
    dsp::{Meter, Processor, Reading},
};
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    collections::VecDeque,
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::{Endpoints::IAudioEndpointVolume, *},
        System::Com::{StructuredStorage::PropVariantToStringAlloc, *},
    },
};

type Result<T> = std::result::Result<T, String>;
fn err(e: windows::core::Error) -> String {
    e.to_string()
}
struct Com;
impl Com {
    fn init() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(err)?;
        }
        Ok(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}
unsafe fn take_string(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0.cast()));
    s
}
#[derive(Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
}
pub fn devices() -> Result<Vec<Device>> {
    let _com = Com::init()?;
    unsafe {
        let en: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err)?;
        let list = en
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(err)?;
        let n = list.GetCount().map_err(err)?;
        let default = en
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()
            .and_then(|d| d.GetId().ok())
            .map(|p| take_string(p));
        let mut out = Vec::new();
        for i in 0..n {
            let d = list.Item(i).map_err(err)?;
            let id = take_string(d.GetId().map_err(err)?);
            let name = (|| -> Result<String> {
                let store = d.OpenPropertyStore(STGM_READ).map_err(err)?;
                let v = store.GetValue(&PKEY_Device_FriendlyName).map_err(err)?;
                Ok(take_string(PropVariantToStringAlloc(&v).map_err(err)?))
            })()
            .unwrap_or_else(|_| id.clone());
            out.push(Device {
                name: if default.as_ref() == Some(&id) {
                    format!("{name} (Standard)")
                } else {
                    name
                },
                id,
            });
        }
        out.sort_by_key(|d| {
            if default.as_ref() == Some(&d.id) {
                0
            } else {
                1
            }
        });
        Ok(out)
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
unsafe fn device(en: &IMMDeviceEnumerator, id: &str) -> Result<IMMDevice> {
    let w = wide(id);
    en.GetDevice(PCWSTR(w.as_ptr())).map_err(err)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Encoding {
    Float,
    Pcm,
}
#[derive(Clone, Copy, Debug)]
struct Format {
    rate: usize,
    channels: usize,
    bits: usize,
    align: usize,
    mask: u32,
    encoding: Encoding,
}
unsafe fn parse_format(p: *const WAVEFORMATEX) -> Result<Format> {
    if p.is_null() {
        return Err("Leeres Audioformat".into());
    }
    let w = ptr::read_unaligned(p);
    let tag = w.wFormatTag;
    let mut mask = 0;
    let kind = if tag == 0xfffe && w.cbSize >= 22 {
        let b = p.cast::<u8>();
        mask = ptr::read_unaligned(b.add(20).cast::<u32>());
        ptr::read_unaligned(b.add(24).cast::<u32>())
    } else {
        tag as u32
    };
    let encoding = match kind {
        1 => Encoding::Pcm,
        3 => Encoding::Float,
        _ => return Err(format!("Audioformat {kind} wird nicht unterstützt")),
    };
    let f = Format {
        rate: w.nSamplesPerSec as usize,
        channels: w.nChannels as usize,
        bits: w.wBitsPerSample as usize,
        align: w.nBlockAlign as usize,
        mask,
        encoding,
    };
    if !(8000..=192000).contains(&f.rate)
        || !(1..=8).contains(&f.channels)
        || !matches!(
            (f.encoding, f.bits),
            (Encoding::Float, 32) | (Encoding::Pcm, 16 | 24 | 32)
        )
        || f.align != f.channels * (f.bits / 8)
    {
        return Err(format!("Nicht unterstütztes Format {f:?}"));
    }
    Ok(f)
}
fn decode(bytes: &[u8], f: Format, out: &mut [f32; 8]) {
    let size = f.bits / 8;
    for (i, dst) in out[..f.channels].iter_mut().enumerate() {
        let b = &bytes[i * size..(i + 1) * size];
        *dst = match (f.encoding, f.bits) {
            (Encoding::Float, 32) => f32::from_le_bytes(b.try_into().unwrap()),
            (_, 16) => i16::from_le_bytes(b.try_into().unwrap()) as f32 / 32768.,
            (_, 24) => {
                ((b[0] as i32 | (b[1] as i32) << 8 | (b[2] as i32) << 16) << 8 >> 8) as f32
                    / 8388608.
            }
            _ => i32::from_le_bytes(b.try_into().unwrap()) as f32 / 2147483648.,
        };
        if !dst.is_finite() {
            *dst = 0.;
        }
    }
}

pub struct Controls {
    mode: AtomicU32,
    target: AtomicU32,
    ceiling: AtomicU32,
    warning: AtomicU32,
    context: AtomicBool,
    reset_dose: AtomicBool,
}
impl Controls {
    pub fn new(p: &Profile) -> Self {
        Self {
            mode: AtomicU32::new(0),
            target: AtomicU32::new(p.target.to_bits()),
            ceiling: AtomicU32::new(p.ceiling.to_bits()),
            warning: AtomicU32::new(p.warning.to_bits()),
            context: AtomicBool::new(p.context),
            reset_dose: AtomicBool::new(false),
        }
    }
    pub fn request_dose_reset(&self) {
        self.reset_dose.store(true, Ordering::Release);
    }
    pub fn take_dose_reset(&self) -> bool {
        self.reset_dose.swap(false, Ordering::AcqRel)
    }
    pub fn update(&self, mode: Mode, p: &Profile) {
        self.target.store(p.target.to_bits(), Ordering::Relaxed);
        self.ceiling.store(p.ceiling.to_bits(), Ordering::Relaxed);
        self.warning.store(p.warning.to_bits(), Ordering::Relaxed);
        self.context.store(p.context, Ordering::Relaxed);
        self.mode.store(
            match mode {
                Mode::Monitor => 0,
                Mode::PeakGuard => 1,
                Mode::Smart => 2,
            },
            Ordering::Release,
        );
    }
    fn read(&self) -> (Mode, Profile) {
        let mode = match self.mode.load(Ordering::Acquire) {
            1 => Mode::PeakGuard,
            2 => Mode::Smart,
            _ => Mode::Monitor,
        };
        (
            mode,
            Profile {
                target: f32::from_bits(self.target.load(Ordering::Relaxed)),
                ceiling: f32::from_bits(self.ceiling.load(Ordering::Relaxed)),
                warning: f32::from_bits(self.warning.load(Ordering::Relaxed)),
                offset: 0.,
                context: self.context.load(Ordering::Relaxed),
            },
        )
    }
}
pub struct Session {
    stop: Arc<AtomicBool>,
    pub readings: Consumer<Reading>,
    pub events: mpsc::Receiver<String>,
    thread: Option<JoinHandle<()>>,
}
impl Session {
    pub fn start(
        source: String,
        route: Option<String>,
        endpoint_control: bool,
        controls: Arc<Controls>,
    ) -> Self {
        let (tx, rx) = RingBuffer::new(256);
        let (etx, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = thread::spawn(move || {
            if let Err(e) = unsafe {
                run(
                    &source,
                    route.as_deref(),
                    endpoint_control,
                    controls,
                    &flag,
                    tx,
                    &etx,
                )
            } {
                let _ = etx.send(format!("Audiofehler: {e}"));
            }
        });
        Self {
            stop,
            readings: rx,
            events,
            thread: Some(thread),
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct VolumeGuard {
    volume: IAudioEndpointVolume,
    base: f32,
    min: f32,
    last: f32,
    changed: bool,
}
impl Drop for VolumeGuard {
    fn drop(&mut self) {
        if self.changed {
            unsafe {
                // Preserve a volume change made by the user or another application.
                if self
                    .volume
                    .GetMasterVolumeLevel()
                    .map(|v| (v - self.last).abs() < 0.6)
                    .unwrap_or(false)
                {
                    let _ = self.volume.SetMasterVolumeLevel(self.base, ptr::null());
                }
            }
        }
    }
}
unsafe fn run(
    source: &str,
    route: Option<&str>,
    endpoint_control: bool,
    controls: Arc<Controls>,
    stop: &AtomicBool,
    mut tx: Producer<Reading>,
    events: &mpsc::Sender<String>,
) -> Result<()> {
    let _com = Com::init()?;
    let en: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err)?;
    let dev = device(&en, source)?;
    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(err)?;
    let fmt_ptr = client.GetMixFormat().map_err(err)?;
    let fmt_result = parse_format(fmt_ptr);
    if let Err(e) = fmt_result {
        CoTaskMemFree(Some(fmt_ptr.cast()));
        return Err(e);
    }
    let fmt = fmt_result.unwrap();
    let init = client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        1_000_000,
        0,
        fmt_ptr,
        None,
    );
    CoTaskMemFree(Some(fmt_ptr.cast()));
    init.map_err(err)?;
    let capture: IAudioCaptureClient = client.GetService().map_err(err)?;
    let mut volume = if endpoint_control && route.is_none() {
        let vol: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).map_err(err)?;
        let base = vol.GetMasterVolumeLevel().map_err(err)?;
        let (mut min, mut max, mut step) = (0., 0., 0.);
        vol.GetVolumeRange(&mut min, &mut max, &mut step)
            .map_err(err)?;
        Some(VolumeGuard {
            volume: vol,
            base,
            min,
            last: base,
            changed: false,
        })
    } else {
        None
    };
    let mut render_client = None;
    let mut render = None;
    let mut render_size = 0;
    if let Some(id) = route {
        if id == source {
            return Err("Quelle und Ausgabe müssen verschieden sein".into());
        }
        let dest = device(&en, id)?;
        let rc: IAudioClient = dest.Activate(CLSCTX_ALL, None).map_err(err)?;
        let rp = rc.GetMixFormat().map_err(err)?;
        let rf = parse_format(rp);
        let result = match rf {
            Ok(rf)
                if rf.rate == fmt.rate
                    && rf.channels == fmt.channels
                    && rf.encoding == Encoding::Float
                    && rf.bits == 32
                    && rf.mask == fmt.mask =>
            {
                rc.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, rp, None)
                    .map_err(err)
            }
            _ => Err(
                "Routing benötigt gleiche Abtastrate und Kanalbelegung sowie Float32 am Ziel"
                    .into(),
            ),
        };
        CoTaskMemFree(Some(rp.cast()));
        result?;
        render_size = rc.GetBufferSize().map_err(err)?;
        render = Some(rc.GetService::<IAudioRenderClient>().map_err(err)?);
        render_client = Some(rc);
    }
    let mut queue: VecDeque<[f32; 8]> = VecDeque::with_capacity(fmt.rate / 4);
    let mut meter = Meter::new(fmt.rate, fmt.channels, fmt.mask);
    let mut processor = Processor::new(fmt.rate);
    let mut frame = [0.; 8];
    let mut last_volume_update = std::time::Instant::now();
    let mut reading = Reading::default();
    client.Start().map_err(err)?;
    if let Some(rc) = &render_client {
        rc.Start().map_err(err)?;
    }
    let _ = events.send(format!(
        "Aktiv · {} Hz · {} Kanäle{}",
        fmt.rate,
        fmt.channels,
        if route.is_some() {
            " · Routing"
        } else if endpoint_control {
            " · Systemlautstärke"
        } else {
            " · Monitor"
        }
    ));
    let mut idle = 0usize;
    let mut last_tick = std::time::Instant::now();
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let (mode, profile) = controls.read();
        if controls.take_dose_reset() {
            meter.reset_dose();
            reading.dose = 0.;
            let _ = tx.push(reading);
        }
        let mut got = false;
        let mut pending = None;
        while capture.GetNextPacketSize().map_err(err)? > 0 {
            let (mut data, mut frames, mut flags) = (ptr::null_mut(), 0, 0);
            capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                .map_err(err)?;
            got = true;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
            for i in 0..frames as usize {
                if silent {
                    frame.fill(0.);
                } else {
                    let bytes = std::slice::from_raw_parts(data.add(i * fmt.align), fmt.align);
                    decode(bytes, fmt, &mut frame);
                }
                if let Some(r) = meter.push(&frame[..fmt.channels], profile.warning) {
                    reading = r;
                    let _ = tx.push(r);
                    pending = Some(r);
                }
                if route.is_some() {
                    processor.process(&mut frame[..fmt.channels], mode, &profile, reading);
                    if queue.len() == queue.capacity() {
                        queue.pop_front();
                    }
                    queue.push_back(frame);
                }
            }
            capture.ReleaseBuffer(frames).map_err(err)?;
        }
        // WASAPI may deliver no packets while the endpoint is idle.
        let now = std::time::Instant::now();
        if got {
            idle = 0;
            last_tick = now;
        } else if now.duration_since(last_tick) >= Duration::from_millis(10) {
            let n = (now.duration_since(last_tick).as_secs_f64() * fmt.rate as f64) as usize;
            idle += n;
            if idle > fmt.rate / 5 {
                frame.fill(0.);
                for _ in 0..n.min(fmt.rate / 10) {
                    if let Some(r) = meter.push(&frame[..fmt.channels], profile.warning) {
                        reading = r;
                        pending = Some(r);
                        let _ = tx.push(r);
                    }
                }
            }
            last_tick = now;
        }
        // Endpoint COM calls run outside the acquired audio buffer.
        if let (Some(v), Some(r)) = (&mut volume, pending) {
            if last_volume_update.elapsed() >= Duration::from_millis(100) {
                let current = v.volume.GetMasterVolumeLevel().map_err(err)?;
                if v.changed && (current - v.last).abs() >= 0.6 {
                    // User adjusted the endpoint: relinquish control.
                    v.changed = false;
                    return Err("Systemlautstärke extern geändert; Regelung beendet".into());
                }
                let peak_over = (r.peak - profile.ceiling).max(0.);
                let loud_over = if mode == Mode::Smart && r.lufs > -60. {
                    (r.lufs - profile.target).max(0.)
                } else {
                    0.
                };
                let next = if mode == Mode::Monitor {
                    v.base
                } else if peak_over.max(loud_over) > 0. {
                    (current - peak_over.max(loud_over).min(3.) * 0.65).max(v.min.max(v.base - 18.))
                } else if r.peak < profile.ceiling - 4.
                    && (mode != Mode::Smart || r.lufs < profile.target - 2.)
                {
                    (current + 0.15).min(v.base)
                } else {
                    current
                };
                if (next - current).abs() > 0.15 {
                    v.volume
                        .SetMasterVolumeLevel(next, ptr::null())
                        .map_err(err)?;
                    v.last = v.volume.GetMasterVolumeLevel().unwrap_or(next);
                    v.changed = true;
                }
                last_volume_update = std::time::Instant::now();
            }
        }
        if let (Some(rc), Some(out)) = (&render_client, &render) {
            let padding = rc.GetCurrentPadding().map_err(err)?;
            let available = render_size.saturating_sub(padding);
            if available > 0 {
                let dest = out.GetBuffer(available).map_err(err)?;
                for i in 0..available as usize {
                    let f = queue.pop_front().unwrap_or([0.; 8]);
                    for (ch, sample) in f.iter().take(fmt.channels).enumerate() {
                        ptr::write_unaligned(
                            dest.add((i * fmt.channels + ch) * 4).cast::<f32>(),
                            *sample,
                        );
                    }
                }
                out.ReleaseBuffer(available, 0).map_err(err)?;
            }
        }
        thread::sleep(Duration::from_millis(4));
    }
    if let Some(rc) = render_client {
        let _ = rc.Stop();
    }
    let _ = client.Stop();
    Ok(())
}
