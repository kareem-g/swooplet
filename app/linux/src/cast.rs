//! Live screen stream for the phone on GNOME: Mutter's own ScreenCast service
//! (the same door the desktop itself uses) feeding a PipeWire stream, so the
//! phone sees moving pictures instead of asking for a screenshot each time.
//! No consent dialog and no screenshot bursts: the session lives only while
//! the phone is looking, and the newest frame is kept here for `glance`.
use crate::picture::Picture;
use pipewire as pw;
use pw::spa;
use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use spa::param::video::VideoFormat;
use spa::pod::{ChoiceValue, Object, Pod, Property, Value};
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value as ZValue};

const RD: &str = "org.gnome.Mutter.RemoteDesktop";
const SC: &str = "org.gnome.Mutter.ScreenCast";
const DC: &str = "org.gnome.Mutter.DisplayConfig";
/// How long the stream lives after the phone stops asking.
const IDLE: Duration = Duration::from_secs(8);
/// Frames are encoded at most this often; the phone asks about as often.
const FRAME_EVERY: Duration = Duration::from_millis(80);

#[derive(Clone)]
struct Frame {
    jpeg: Vec<u8>,
    at: Instant,
    /// geometry id of the display this frame shows, "x,y,w,h"
    display: String,
    seq: u64,
}
struct Shared {
    want: String,
    last_look: Instant,
    frame: Option<Frame>,
    /// the same frame as pixels, for the agent's eyes (no re-encode)
    picture: Option<Picture>,
    running: bool,
    failed_at: Option<Instant>,
    /// bumped on every (re)start; a dying thread may only clear its own
    generation: u64,
    /// the streaming thread proves it is alive here, every loop turn
    heartbeat: Instant,
    stop_generation: u64,
}
fn shared() -> &'static Mutex<Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Shared { want: String::new(), last_look: Instant::now(), frame: None, picture: None, running: false, failed_at: None, generation: 0, heartbeat: Instant::now(), stop_generation: 0 }))
}
/// The person chose a display: the stream follows on its next frame.
pub fn choose(want: &str) {
    // No choice means the MAIN display, never whichever enumerates first.
    let want = if want.is_empty() { main_display().unwrap_or_default() } else { want.to_string() };
    let mut s = shared().lock().unwrap();
    if s.want != want {
        s.want = want.clone();
        if s.frame.as_ref().is_some_and(|f| !want.is_empty() && f.display != want) {
            s.frame = None;
            s.picture = None;
        }
    }
}
/// The displays Mutter knows: (id, connector, x, y, w, h, main), main first.
/// Mutter's primary flag is the truth; XWayland/Tauri order is not.
pub fn displays_list() -> Vec<(String, String, i64, i64, i64, i64, bool)> {
    let Ok(c) = Connection::session() else { return vec![] };
    let Ok(mut list) = displays(&c) else { return vec![] };
    list.sort_by_key(|d| (!d.primary, d.x, d.y));
    list.iter().map(|d| (d.id(), d.connector.clone(), d.x, d.y, d.w, d.h, d.primary)).collect()
}
/// The newest streamed frame of the chosen display, if the stream is alive.
/// Starts the stream on first use and waits a moment for its first frame.
/// None means the caller should fall back to a screenshot.
pub fn glance(want: &str) -> Option<Vec<u8>> {
    glance_frame(want).map(|f| f.jpeg)
}
/// The newest frame as pixels, for the agent: same health checks as glance.
pub fn picture(want: &str) -> Option<Picture> {
    glance_frame(want)?;
    shared().lock().unwrap().picture.clone()
}
fn glance_frame(want: &str) -> Option<Frame> {
    // Empty want = main display, resolved every time so a stale second
    // display can never become the default by accident.
    let want_owned;
    let want = if want.is_empty() {
        want_owned = main_display().unwrap_or_default();
        &want_owned
    } else {
        want
    };
    let deadline = Instant::now() + Duration::from_millis(2500);
    loop {
        {
            let mut s = shared().lock().unwrap();
            if s.want != want {
                s.want = want.into();
                if s.frame.as_ref().is_some_and(|f| f.display != want) {
                    s.frame = None;
                    s.picture = None;
                }
            }
            s.last_look = Instant::now();
            // Health check: a running flag with a dead heartbeat is a
            // panicked/hung thread (the old RefCell panic did exactly
            // this). Kill that generation and start a fresh session.
            if s.running && s.heartbeat.elapsed() > Duration::from_secs(3) {
                eprintln!("[cast] health: heartbeat dead for {:?}; restarting session", s.heartbeat.elapsed());
                s.stop_generation = s.generation;
                s.running = false;
                s.frame = None;
                s.picture = None;
                s.failed_at = None;
            }
            if let Some(f) = &s.frame {
                // A still screen sends no new frames; the last one is the
                // truth for as long as the stream thread is alive.
                if s.running && f.display == want {
                    return Some(f.clone());
                }
            }
            if !s.running {
                if s.failed_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                    return None;
                }
                s.running = true;
                s.failed_at = None;
                s.generation += 1;
                s.heartbeat = Instant::now();
                let generation = s.generation;
                std::thread::spawn(move || run(generation));
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
/// Whether Mutter's ScreenCast service is there (GNOME). Other desktops keep
/// the screenshot path.
pub fn available() -> bool {
    static YES: OnceLock<bool> = OnceLock::new();
    *YES.get_or_init(|| {
        let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if desk.contains("GNOME") {
            return true;
        }
        Connection::session()
            .and_then(|c| {
                let p = Proxy::new(&c, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus")?;
                p.call::<_, _, bool>("NameHasOwner", &(SC,))
            })
            .unwrap_or(false)
    })
}

#[derive(Clone, Debug)]
struct Display {
    connector: String,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    primary: bool,
}
impl Display {
    fn id(&self) -> String {
        format!("{},{},{},{}", self.x, self.y, self.w, self.h)
    }
}
type Dict = HashMap<String, OwnedValue>;
/// The displays Mutter knows, with where each sits.
fn displays(c: &Connection) -> Result<Vec<Display>, String> {
    let p = Proxy::new(c, DC, "/org/gnome/Mutter/DisplayConfig", DC).map_err(|e| e.to_string())?;
    type Mode = (String, i32, i32, f64, f64, Vec<f64>, Dict);
    type Monitor = ((String, String, String, String), Vec<Mode>, Dict);
    type Logical = (i32, i32, f64, u32, bool, Vec<(String, String, String, String)>, Dict);
    let (_, monitors, logical, _): (u32, Vec<Monitor>, Vec<Logical>, Dict) =
        p.call("GetCurrentState", &()).map_err(|e| e.to_string())?;
    let mut sizes: HashMap<String, (i64, i64)> = HashMap::new();
    for ((connector, ..), modes, _) in &monitors {
        for (_, w, h, ..) in modes {
            let current = modes.iter().find(|m| m.6.get("is-current").and_then(|v| bool::try_from(v).ok()).unwrap_or(false));
            let (w, h) = current.map(|m| (m.1, m.2)).unwrap_or((*w, *h));
            sizes.insert(connector.clone(), (w as i64, h as i64));
            break;
        }
    }
    let mut out = Vec::new();
    for (x, y, scale, transform, primary, specs, _) in &logical {
        let Some((connector, ..)) = specs.first() else { continue };
        let Some(&(mw, mh)) = sizes.get(connector) else { continue };
        let s = if *scale > 0.0 { *scale } else { 1.0 };
        let (mut w, mut h) = ((mw as f64 / s).round() as i64, (mh as f64 / s).round() as i64);
        if matches!(transform, 1 | 3 | 5 | 7) {
            std::mem::swap(&mut w, &mut h);
        }
        out.push(Display { connector: connector.clone(), x: *x as i64, y: *y as i64, w, h, primary: *primary });
    }
    if out.is_empty() {
        return Err("Mutter named no displays".into());
    }
    Ok(out)
}
/// The display to stream: the chosen one if it is still here, else the main one.
fn chosen(c: &Connection, want: &str) -> Result<Display, String> {
    let list = displays(c)?;
    Ok(list
        .iter()
        .find(|d| d.id() == want)
        .or_else(|| list.iter().find(|d| d.primary))
        .unwrap_or(&list[0])
        .clone())
}
/// Geometry id of the main display, for cropping a fallback screenshot.
pub fn main_display() -> Option<String> {
    let c = Connection::session().ok()?;
    chosen(&c, "").ok().map(|d| d.id())
}
/// Where the chosen display sits and how big it is: (x, y, w, h). The agent
/// looks at this one display, never at every display squeezed together.
/// Cached a few seconds; the screen is asked about often.
pub fn view() -> Option<(i64, i64, i64, i64)> {
    static CACHE: Mutex<Option<(Instant, String, Option<(i64, i64, i64, i64)>)>> = Mutex::new(None);
    let want = shared().lock().unwrap().want.clone();
    {
        let cache = CACHE.lock().unwrap();
        if let Some((at, w, v)) = &*cache {
            if *w == want && at.elapsed() < Duration::from_secs(5) {
                return *v;
            }
        }
    }
    let v = Connection::session().ok().and_then(|c| chosen(&c, &want).ok()).map(|d| (d.x, d.y, d.w, d.h));
    *CACHE.lock().unwrap() = Some((Instant::now(), want, v));
    v
}

enum End {
    Idle,
    Switch,
    Failed(String),
}
fn run(generation: u64) {
    loop {
        let want = shared().lock().unwrap().want.clone();
        // A panic in a PipeWire callback must not leave running=true
        // forever: catch it, mark failed, let the next look respawn.
        let end = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session(&want, generation))) {
            Ok(end) => end,
            Err(_) => End::Failed("capture thread panicked; session will restart".into()),
        };
        let mut s = shared().lock().unwrap();
        if s.generation != generation {
            return; // a newer session owns the shared state now
        }
        match end {
            End::Switch => continue,
            End::Idle => {
                eprintln!("[cast] stopped: nobody looking");
                s.running = false;
                s.frame = None;
                s.picture = None;
                return;
            }
            End::Failed(e) => {
                eprintln!("[cast] stream failed, screenshots take over: {e}");
                s.running = false;
                s.frame = None;
                s.picture = None;
                s.failed_at = Some(Instant::now());
                return;
            }
        }
    }
}
fn opts(pairs: Vec<(&str, ZValue<'static>)>) -> HashMap<String, ZValue<'static>> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}
/// One streaming session for one display, until idle, a switch, or an error.
fn session(want: &str, generation: u64) -> End {
    let c = match Connection::session() {
        Ok(c) => c,
        Err(e) => return End::Failed(e.to_string()),
    };
    let display = match chosen(&c, want) {
        Ok(d) => d,
        Err(e) => return End::Failed(e),
    };
    // RemoteDesktop session first: ScreenCast links to it, and starting it
    // starts the cast. This is the sequence Mutter's own portal backend uses.
    let rd = match Proxy::new(&c, RD, "/org/gnome/Mutter/RemoteDesktop", RD) {
        Ok(p) => p,
        Err(e) => return End::Failed(e.to_string()),
    };
    let rd_path: OwnedObjectPath = match rd.call("CreateSession", &()) {
        Ok(p) => p,
        Err(e) => return End::Failed(format!("RemoteDesktop session: {e}")),
    };
    let rd_session = match Proxy::new(&c, RD, rd_path.as_ref(), format!("{RD}.Session")) {
        Ok(p) => p,
        Err(e) => return End::Failed(e.to_string()),
    };
    let session_id: String = match rd_session.get_property::<String>("SessionId") {
        Ok(id) => id,
        Err(e) => return End::Failed(format!("SessionId: {e}")),
    };
    let sc = match Proxy::new(&c, SC, "/org/gnome/Mutter/ScreenCast", SC) {
        Ok(p) => p,
        Err(e) => return End::Failed(e.to_string()),
    };
    let sc_path: OwnedObjectPath = match sc.call("CreateSession", &(opts(vec![("remote-desktop-session-id", ZValue::from(session_id))]),)) {
        Ok(p) => p,
        Err(e) => return End::Failed(format!("ScreenCast session: {e}")),
    };
    let sc_session = match Proxy::new(&c, SC, sc_path.as_ref(), format!("{SC}.Session")) {
        Ok(p) => p,
        Err(e) => return End::Failed(e.to_string()),
    };
    let stream_path: OwnedObjectPath = match sc_session.call(
        "RecordMonitor",
        &(display.connector.as_str(), opts(vec![("cursor-mode", ZValue::U32(1))])),
    ) {
        Ok(p) => p,
        Err(e) => return End::Failed(format!("RecordMonitor {}: {e}", display.connector)),
    };
    // Listen for the PipeWire node before starting, so it cannot be missed.
    let (tx, rx) = std::sync::mpsc::channel::<u32>();
    {
        let c2 = c.clone();
        let path = stream_path.clone();
        std::thread::spawn(move || {
            if let Ok(p) = Proxy::new(&c2, SC, path.as_ref(), format!("{SC}.Stream")) {
                if let Ok(mut signals) = p.receive_signal("PipeWireStreamAdded") {
                    if let Some(sig) = signals.next() {
                        if let Ok(node) = sig.body().deserialize::<u32>() {
                            let _ = tx.send(node);
                        }
                    }
                }
            }
        });
    }
    if let Err(e) = rd_session.call::<_, _, ()>("Start", &()) {
        return End::Failed(format!("RemoteDesktop start: {e}"));
    }
    let node = match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(n) => n,
        Err(_) => return End::Failed("Mutter gave no PipeWire node".into()),
    };
    eprintln!("[cast] streaming {} ({}) node {node}", display.connector, display.id());
    let end = pipewire(node, &display, generation);
    let _ = rd_session.call::<_, _, ()>("Stop", &());
    let _ = sc_session.call::<_, _, ()>("Stop", &());
    end
}

struct Incoming {
    format: Option<spa::param::video::VideoInfoRaw>,
    last_encode: Option<Instant>,
    frames: u64,
    encoded: u64,
    started: Instant,
    error: bool,
    /// change gate: hash of sampled pixels of the last encoded frame
    last_hash: u64,
}
fn serialize(obj: Object) -> Vec<u8> {
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj)).unwrap().0.into_inner()
}
fn format_pod() -> Vec<u8> {
    let props = vec![
        Property::new(FormatProperties::MediaType.as_raw(), Value::Id(Id(MediaType::Video.as_raw()))),
        Property::new(FormatProperties::MediaSubtype.as_raw(), Value::Id(Id(MediaSubtype::Raw.as_raw()))),
        Property::new(
            FormatProperties::VideoFormat.as_raw(),
            Value::Choice(ChoiceValue::Id(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Enum {
                    default: Id(VideoFormat::BGRx.as_raw()),
                    alternatives: vec![Id(VideoFormat::BGRA.as_raw()), Id(VideoFormat::RGBx.as_raw()), Id(VideoFormat::RGBA.as_raw())],
                },
            ))),
        ),
        Property::new(
            FormatProperties::VideoSize.as_raw(),
            Value::Choice(ChoiceValue::Rectangle(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range {
                    default: Rectangle { width: 1920, height: 1080 },
                    min: Rectangle { width: 1, height: 1 },
                    max: Rectangle { width: 7680, height: 4320 },
                },
            ))),
        ),
        Property::new(
            FormatProperties::VideoFramerate.as_raw(),
            Value::Choice(ChoiceValue::Fraction(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range { default: Fraction { num: 15, denom: 1 }, min: Fraction { num: 0, denom: 1 }, max: Fraction { num: 15, denom: 1 } },
            ))),
        ),
    ];
    serialize(Object { type_: SpaTypes::ObjectParamFormat.as_raw(), id: spa::param::ParamType::EnumFormat.as_raw(), properties: props })
}
fn buffers_pod(w: u32, h: u32) -> Vec<u8> {
    // spa_param_buffers keys: buffers=1 blocks=2 size=3 stride=4 align=5 dataType=6
    let stride = (w * 4) as i32;
    let range = |default: i32, min: i32, max: i32| Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), ChoiceEnum::Range { default, min, max })));
    let mask: i32 = (1 << 1) | (1 << 2); // MemPtr | MemFd, never DMA-BUF
    let props = vec![
        Property::new(1, range(4, 2, 8)),
        Property::new(2, Value::Int(1)),
        Property::new(3, Value::Int(stride * h as i32)),
        Property::new(4, Value::Int(stride)),
        Property::new(5, Value::Int(16)),
        Property::new(6, Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), ChoiceEnum::Flags { default: mask, flags: vec![] })))),
    ];
    serialize(Object { type_: SpaTypes::ObjectParamBuffers.as_raw(), id: spa::param::ParamType::Buffers.as_raw(), properties: props })
}
fn offsets(fmt: VideoFormat) -> Option<(usize, usize, usize)> {
    match fmt {
        f if f == VideoFormat::BGRx || f == VideoFormat::BGRA => Some((2, 1, 0)),
        f if f == VideoFormat::RGBx || f == VideoFormat::RGBA => Some((0, 1, 2)),
        f if f == VideoFormat::xRGB || f == VideoFormat::ARGB => Some((1, 2, 3)),
        f if f == VideoFormat::xBGR || f == VideoFormat::ABGR => Some((3, 2, 1)),
        _ => None,
    }
}
/// Bilinear downscale of 4-byte pixels to an RGB picture at most 1920 wide.
fn convert(data: &[u8], w: u32, h: u32, stride: i32, fmt: VideoFormat) -> Option<Picture> {
    let (ro, go, bo) = offsets(fmt)?;
    if w == 0 || h == 0 {
        return None;
    }
    let stride = if stride > 0 { stride as usize } else { (w * 4) as usize };
    let out_w = w.min(1920);
    let out_h = ((h as u64 * out_w as u64) / w as u64).max(1) as u32;
    let mut rgb = vec![0u8; (out_w * out_h * 3) as usize];
    let (sx, sy) = (w as f32 / out_w as f32, h as f32 / out_h as f32);
    let px = |x: u32, y: u32, off: usize| -> f32 {
        let i = y as usize * stride + x as usize * 4 + off;
        if i < data.len() { data[i] as f32 } else { 0.0 }
    };
    for oy in 0..out_h {
        let fy = ((oy as f32 + 0.5) * sy - 0.5).clamp(0.0, (h - 1) as f32);
        let (y0, y1) = (fy.floor() as u32, (fy.floor() as u32 + 1).min(h - 1));
        let ty = fy - y0 as f32;
        for ox in 0..out_w {
            let fx = ((ox as f32 + 0.5) * sx - 0.5).clamp(0.0, (w - 1) as f32);
            let (x0, x1) = (fx.floor() as u32, (fx.floor() as u32 + 1).min(w - 1));
            let tx = fx - x0 as f32;
            let dst = ((oy * out_w + ox) * 3) as usize;
            for (ci, off) in [ro, go, bo].into_iter().enumerate() {
                let v = px(x0, y0, off) * (1.0 - tx) * (1.0 - ty)
                    + px(x1, y0, off) * tx * (1.0 - ty)
                    + px(x0, y1, off) * (1.0 - tx) * ty
                    + px(x1, y1, off) * tx * ty;
                rgb[dst + ci] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(Picture { w: out_w as usize, h: out_h as usize, rgb })
}

fn pipewire(node: u32, display: &Display, generation: u64) -> End {
    pw::init();
    let mainloop = match pw::main_loop::MainLoop::new(None) {
        Ok(m) => m,
        Err(e) => return End::Failed(format!("PipeWire loop: {e}")),
    };
    let context = match pw::context::Context::new(&mainloop) {
        Ok(c) => c,
        Err(e) => return End::Failed(format!("PipeWire context: {e}")),
    };
    let core = match context.connect(None) {
        Ok(c) => c,
        Err(e) => return End::Failed(format!("PipeWire connect: {e}")),
    };
    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
    };
    let stream = match pw::stream::Stream::new(&core, "swooplet-capture", props) {
        Ok(s) => s,
        Err(e) => return End::Failed(format!("PipeWire stream: {e}")),
    };
    let state = Rc::new(RefCell::new(Incoming { format: None, last_encode: None, frames: 0, encoded: 0, started: Instant::now(), error: false, last_hash: 0 }));
    let display_id = display.id();
    let listener = stream
        .add_local_listener_with_user_data(state.clone())
        .state_changed(|_, st, old, new| {
            eprintln!("[cast] pipewire {old:?} -> {new:?}");
            if matches!(new, pw::stream::StreamState::Error(_)) {
                if let Ok(mut st) = st.try_borrow_mut() { st.error = true; }
            }
        })
        .param_changed(|stream, st, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let mut info = spa::param::video::VideoInfoRaw::new();
            if info.parse(param).is_ok() {
                let sz = info.size();
                eprintln!("[cast] format {}x{} {:?}", sz.width, sz.height, info.format());
                if let Ok(mut st) = st.try_borrow_mut() { st.format = Some(info); } else { return; }
                let bytes = buffers_pod(sz.width, sz.height);
                let mut params: Vec<&Pod> = vec![Pod::from_bytes(&bytes).unwrap()];
                let _ = stream.update_params(&mut params);
            }
        })
        .process(move |stream, st| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }
            let Ok(mut s) = st.try_borrow_mut() else { return };
            s.frames += 1;
            if s.last_encode.is_some_and(|t| t.elapsed() < FRAME_EVERY) {
                return;
            }
            let Some(info) = s.format else { return };
            let d = &mut datas[0];
            let (stride, offset) = (d.chunk().stride(), d.chunk().offset() as usize);
            let Some(raw) = d.data() else { return };
            let raw = &raw[offset.min(raw.len())..];
            let sz = info.size();
            // Change gate: sample the raw pixels; an unchanged screen is
            // not re-encoded (it only refreshes the frame's freshness).
            let mut hash: u64 = 0xcbf29ce484222325;
            for b in raw.iter().step_by(4093) {
                hash ^= *b as u64;
                hash = hash.wrapping_mul(0x100000001b3);
            }
            if hash == s.last_hash && s.encoded > 0 {
                if let Ok(mut shared) = shared().try_lock() {
                    if let Some(f) = &mut shared.frame {
                        f.at = Instant::now();
                    }
                }
                return;
            }
            if let Some(picture) = convert(raw, sz.width, sz.height, stride, info.format()) {
                if picture.looks_black() {
                    eprintln!("[cast] black frame ignored ({}x{})", picture.w, picture.h);
                    return;
                }
                if let Ok(jpeg) = picture.jpeg_at(74) {
                    s.last_encode = Some(Instant::now());
                    s.last_hash = hash;
                    s.encoded += 1;
                    let seq = s.encoded;
                    if seq == 1 {
                        eprintln!("[cast] first frame {} bytes {}x{}", jpeg.len(), picture.w, picture.h);
                    }
                    let mut shared = shared().lock().unwrap();
                    shared.picture = Some(picture);
                    shared.frame = Some(Frame { jpeg, at: Instant::now(), display: display_id.clone(), seq });
                }
            }
        })
        .register();
    let _listener = match listener {
        Ok(l) => l,
        Err(e) => return End::Failed(format!("PipeWire listener: {e}")),
    };
    let fmt = format_pod();
    let mut params: Vec<&Pod> = vec![Pod::from_bytes(&fmt).unwrap()];
    if let Err(e) = stream.connect(
        spa::utils::Direction::Input,
        Some(node),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    ) {
        return End::Failed(format!("PipeWire connect stream: {e}"));
    }
    loop {
        mainloop.loop_().iterate(Duration::from_millis(50));
        let (want, last_look) = {
            let mut s = shared().lock().unwrap();
            if s.generation == generation {
                s.heartbeat = Instant::now();
            }
            if s.stop_generation == generation {
                return End::Failed("session restarted by health check".into());
            }
            (s.want.clone(), s.last_look)
        };
        if last_look.elapsed() > IDLE {
            let Ok(s) = state.try_borrow() else { continue };
            eprintln!("[cast] {} frames, {} encoded in {:.1}s", s.frames, s.encoded, s.started.elapsed().as_secs_f64());
            return End::Idle;
        }
        if !want.is_empty() && want != display.id() {
            return End::Switch;
        }
        let Ok(s) = state.try_borrow() else { continue };
        if s.error {
            return End::Failed("PipeWire stream error".into());
        }
        if s.frames == 0 && s.started.elapsed() > Duration::from_secs(5) {
            return End::Failed("no frames from PipeWire in 5s".into());
        }
    }
}
