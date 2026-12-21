//! The phone as a remote control. Off until the person switches it on, and only a phone that has scanned the code gets in.
//!
//! The code holds a secret of 32 bytes. Both sides send 32 random bytes first; with those and the secret they work out two keys that are
//! used for this connection only. Every message is sealed with ChaCha20-Poly1305 and numbered, so nobody on the way can read, change,
//! repeat or drop one without being noticed. A message: 4 bytes length, then the sealed text. JSON begins with "{", sound from the
//! phone with 0 (16,000 samples a second, 16 bits), a picture of the screen with 1 (JPEG).
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, aead::Aead};
use hkdf::Hkdf;
use serde_json::{Value, json};
use sha2::Sha256;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PORT: u16 = 47800;
pub type Key = [u8; 32];
/// How many may knock at the same time, and how many phones may be connected.
const KNOCKS: usize = 8;
const PHONES: usize = 4;

pub enum Got {
    Here,
    /// show only this display (empty: the main one)
    Display(String),
    /// send the display list again
    Displays,
    /// a tap on the picture, as fractions of the chosen display
    Tap(f64, f64),
    /// move the pointer without clicking
    Move(f64, f64),
    /// double click / right click on the picture
    Double(f64, f64),
    Right(f64, f64),
    /// drag between two fractions of the picture
    Drag(f64, f64, f64, f64),
    /// words typed on the phone, to type on the computer
    Type(String),
    /// a key on the phone keyboard: "enter", "ctrl+l", ...
    Key(String),
    /// a scroll on the picture: fractions, and lines (down is positive)
    Scroll(f64, f64, i32),
    Text(String),
    /// the phone wants the memories, to show them
    Memory,
    /// forget this memory
    MemoryForget(u64),
    /// pause memory, or switch it back on
    MemoryPause(bool),
    /// add a memory from the phone: kind, text, tags
    MemoryAdd(String, String, Vec<String>),
    /// change a memory from the phone: id, kind, text, tags
    MemoryEdit(u64, String, String, Vec<String>),
    /// listening begins, or ends; `true` at the end: do what was said so far
    Talk(bool, bool),
    Sound(Vec<f32>),
    Stop,
    Reply(bool),
    /// an update answer from the phone: "update" | "later" | "skip", and the kind
    Update(String, String),
    Gone,
}

struct Seal(ChaCha20Poly1305, u64);
impl Seal {
    fn new(key: &Key, salt: &[u8], who: &str) -> Seal {
        let mut k = [0u8; 32];
        Hkdf::<Sha256>::new(Some(salt), key).expand(who.as_bytes(), &mut k).expect("32 bytes are fine");
        Seal(ChaCha20Poly1305::new(&k.into()), 0)
    }
    /// Never the same number twice with the same key.
    fn number(&mut self) -> chacha20poly1305::Nonce {
        let mut n = [0u8; 12];
        n[4..].copy_from_slice(&self.1.to_be_bytes());
        self.1 += 1;
        n.into()
    }
    fn close(&mut self, x: &[u8]) -> Vec<u8> {
        let n = self.number();
        let body = self.0.encrypt(&n, x).expect("it fits in memory");
        [&(body.len() as u32).to_be_bytes()[..], &body].concat()
    }
    fn open(&mut self, x: &[u8]) -> Option<Vec<u8>> {
        let n = self.number();
        self.0.decrypt(&n, x).ok()
    }
    /// The next message, or None when the connection ended or the message is not from the other side.
    fn read(&mut self, s: &mut TcpStream, most: usize) -> Option<Vec<u8>> {
        let mut n = [0u8; 4];
        s.read_exact(&mut n).ok()?;
        let n = u32::from_be_bytes(n) as usize;
        if !(16..=most).contains(&n) {
            return None;
        }
        let mut x = vec![0; n];
        s.read_exact(&mut x).ok()?;
        self.open(&x)
    }
    /// Like read, but with a short socket timeout: keeps waiting while the phone is still welcome.
    /// On Windows a blocking read is not woken by shutdown() from another thread, so the caller polls.
    fn read_poll(&mut self, s: &mut TcpStream, most: usize, alive: impl Fn() -> bool) -> Option<Vec<u8>> {
        let idle = Duration::from_secs(25);
        let mut len = [0u8; 4];
        let mut got = 0usize;
        let mut since = std::time::Instant::now();
        while got < 4 {
            if !alive() {
                return None;
            }
            match s.read(&mut len[got..]) {
                Ok(0) => return None,
                Ok(n) => {
                    got += n;
                    since = std::time::Instant::now();
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    if since.elapsed() > idle {
                        return None;
                    }
                }
                Err(_) => return None,
            }
        }
        let n = u32::from_be_bytes(len) as usize;
        if !(16..=most).contains(&n) {
            return None;
        }
        let mut x = vec![0u8; n];
        let mut got = 0usize;
        let mut since = std::time::Instant::now();
        while got < n {
            if !alive() {
                return None;
            }
            match s.read(&mut x[got..]) {
                Ok(0) => return None,
                Ok(k) => {
                    got += k;
                    since = std::time::Instant::now();
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    if since.elapsed() > idle {
                        return None;
                    }
                }
                Err(_) => return None,
            }
        }
        self.open(&x)
    }
}
pub fn random() -> Key {
    let mut k = [0u8; 32];
    getrandom::fill(&mut k).expect("the system gives random numbers");
    k
}
pub fn write_key(k: &Key) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for c in k.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        (0..=c.len()).for_each(|i| s.push(ABC[(n >> (18 - 6 * i)) as usize & 63] as char));
    }
    s
}
pub fn read_key(s: &str) -> Option<Key> {
    let (mut k, mut n, mut bits) = (vec![], 0u32, 0);
    for c in s.trim().bytes() {
        let v = match c { b'A'..=b'Z' => c - b'A', b'a'..=b'z' => c - b'a' + 26, b'0'..=b'9' => c - b'0' + 52, b'-' => 62, b'_' => 63, _ => return None };
        n = (n << 6 | v as u32) & 0xffffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            k.push((n >> bits) as u8);
        }
    }
    k.try_into().ok()
}
/// Where this computer can be reached: its Tailscale address first, then the one at home. Nothing is sent to find out.
pub fn addresses() -> Vec<Ipv4Addr> {
    let mut all = vec![];
    for to in ["100.100.100.100:9", "192.0.2.1:9"] {
        let Ok(std::net::SocketAddr::V4(a)) = UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect(to).and_then(|_| s.local_addr())) else { continue };
        if !a.ip().is_loopback() && !a.ip().is_unspecified() && !all.contains(a.ip()) {
            all.push(*a.ip());
        }
    }
    all
}
/// This computer on the person's own Tailscale network, if Tailscale is running: its MagicDNS name and its
/// tailnet address. Nothing is hardcoded; both are asked from Tailscale itself, and either may be missing.
pub fn tailnet() -> Vec<String> {
    for exe in ["tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/bin/tailscale", "/usr/local/bin/tailscale"] {
        let Ok(o) = std::process::Command::new(exe).args(["status", "--json"]).output() else { continue };
        let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) else { continue };
        let mut out = vec![];
        if let Some(d) = v["Self"]["DNSName"].as_str().map(|d| d.trim_end_matches('.')).filter(|d| !d.is_empty()) {
            out.push(d.to_string());
        }
        if let Some(ips) = v["Self"]["TailscaleIPs"].as_array() {
            out.extend(ips.iter().filter_map(|i| i.as_str()).filter(|i| i.contains('.')).map(String::from));
        }
        if !out.is_empty() {
            return out;
        }
    }
    vec![]
}
/// What the code says. The phone opens it as a link. The Tailscale name comes first, so pairing works from
/// anywhere the person's Tailscale reaches; the home address after it is the fallback on the same Wi-Fi.
/// The phone tries them all at once and uses the first that answers.
pub fn link(k: &Key, name: &str) -> String {
    let mut hosts = tailnet();
    for a in addresses() {
        let a = a.to_string();
        if !hosts.contains(&a) {
            hosts.push(a);
        }
    }
    let name: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("swooplet://pair?h={}&p={PORT}&k={}&n={name}&os={}", hosts.join(","), write_key(k), std::env::consts::OS)
}

/// Tells phones on the same network that this computer is here (Bonjour), so the app can list it without
/// anyone typing an address. Discovery is not trust: the first pairing still needs the code.
static ADVERT: Mutex<Option<std::process::Child>> = Mutex::new(None);
pub fn advertise(name: &str, on: bool) {
    let mut held = ADVERT.lock().unwrap();
    if let Some(mut c) = held.take() {
        drop(c.stdin.take()); // the line it waits on
        let _ = c.wait();
    }
    if !on {
        return;
    }
    let txt = [format!("name={name}"), format!("os={}", std::env::consts::OS)];
    // The helper ends when this app does, even in a crash: it waits on a line
    // to it. Left alone, one more of these stayed behind after every run.
    let port = PORT.to_string();
    let show: &[&str] = if cfg!(target_os = "macos") {
        &["/usr/bin/dns-sd", "-R", name, "_swooplet._tcp", "local", &port]
    } else {
        &["avahi-publish-service", name, "_swooplet._tcp", &port]
    };
    let quiet = std::process::Stdio::null;
    let child = std::process::Command::new("/bin/sh")
        .args(["-c", "\"$@\" </dev/null & p=$!; read _; kill $p", "swooplet-name"])
        .args(show)
        .args(&txt)
        .stdin(std::process::Stdio::piped())
        .stdout(quiet())
        .stderr(quiet())
        .spawn();
    *held = child.ok();
}

struct Phone {
    id: u64,
    out: SyncSender<Vec<u8>>,
    line: TcpStream,
}
#[derive(Default)]
pub struct Phones {
    list: Mutex<Vec<Phone>>,
    next: AtomicU64,
    knocking: AtomicUsize,
    /// the phone that is listening right now; 0: none
    pub talking: AtomicU64,
    /// the last command came from a phone
    pub far: AtomicBool,
    /// with a key the door is open
    key: Mutex<Option<Key>>,
}
impl Phones {
    pub fn any(&self) -> bool {
        !self.list.lock().unwrap().is_empty()
    }
    /// Opens the door with this key, or closes it. Phones with another key are sent away.
    pub fn door(&self, key: Option<Key>) {
        if std::mem::replace(&mut *self.key.lock().unwrap(), key) != key {
            self.list.lock().unwrap().iter().for_each(|p| drop(p.line.shutdown(Shutdown::Both)));
        }
    }
    pub fn tell(&self, what: &str, p: impl serde::Serialize) {
        let mut list = self.list.lock().unwrap();
        if list.is_empty() {
            return;
        }
        let m = json!({"e": what, "p": p}).to_string().into_bytes();
        // one that does not keep up is gone; it comes back by itself
        list.retain(|p| {
            let ok = p.out.try_send(m.clone()).is_ok();
            if !ok {
                let _ = p.line.shutdown(Shutdown::Both);
            }
            ok
        });
    }
    /// Sends locally synthesized speech (WAV PCM16 24 kHz mono) to connected
    /// phones. First byte 2 marks audio, like 1 marks a picture and 0 marks
    /// sound coming from the phone. Phones play it with the computer's Kokoro
    /// bf_emma voice when their Speak answers switch is on.
    pub fn tell_audio(&self, wav: Vec<u8>) {
        if wav.len() < 44 || wav.len() > 7_000_000 {
            return;
        }
        let mut list = self.list.lock().unwrap();
        if list.is_empty() {
            return;
        }
        let m = [&[2u8][..], &wav].concat();
        list.retain(|p| {
            let ok = p.out.try_send(m.clone()).is_ok();
            if !ok {
                let _ = p.line.shutdown(Shutdown::Both);
            }
            ok
        });
    }
}

/// Waits for phones for as long as the app runs. `look` takes a picture of the screen, `port` 0 is for tests.
pub fn serve(phones: Arc<Phones>, port: u16, got: impl Fn(u64, Got) + Send + Sync + 'static, look: impl Fn() -> Result<Vec<u8>, String> + Send + Sync + 'static, at: impl Fn(u16)) {
    let got = Arc::new(got);
    let look: Arc<dyn Fn() -> Result<Vec<u8>, String> + Send + Sync> = Arc::new(look);
    let mut door: Option<TcpListener> = None;
    loop {
        let key = *phones.key.lock().unwrap();
        let Some(key) = key else {
            door = None;
            std::thread::sleep(Duration::from_millis(400));
            continue;
        };
        if door.is_none() {
            door = TcpListener::bind(("0.0.0.0", port)).and_then(|d| d.set_nonblocking(true).map(|_| d)).map_err(|e| eprintln!("phone: {e}")).ok();
            door.iter().filter_map(|d| d.local_addr().ok()).for_each(|a| at(a.port()));
        }
        let Some(Ok((line, _))) = door.as_ref().map(|d| d.accept()) else {
            std::thread::sleep(Duration::from_millis(if door.is_some() { 120 } else { 3000 }));
            continue;
        };
        if phones.knocking.load(SeqCst) >= KNOCKS {
            continue;
        }
        phones.knocking.fetch_add(1, SeqCst);
        let (phones, got) = (phones.clone(), got.clone());
        let look = look.clone();
        std::thread::spawn(move || {
            let known = knock(line, &key);
            phones.knocking.fetch_sub(1, SeqCst);
            if let Some((line, from, to)) = known {
                let look = look.clone();
                meet(&phones, &key, line, from, to, &*got, look);
            }
        });
    }
}
/// Lets in who knows the secret.
fn knock(mut line: TcpStream, key: &Key) -> Option<(TcpStream, Seal, Seal)> {
    line.set_nonblocking(false).ok()?;
    line.set_nodelay(true).ok()?;
    line.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    line.set_write_timeout(Some(Duration::from_secs(8))).ok()?;
    let (mut theirs, ours) = ([0u8; 32], random());
    line.read_exact(&mut theirs).ok()?;
    line.write_all(&ours).ok()?;
    let salt = [theirs, ours].concat();
    let (mut from, to) = (Seal::new(key, &salt, "swooplet phone"), Seal::new(key, &salt, "swooplet computer"));
    let hello: Value = serde_json::from_slice(&from.read(&mut line, 4096)?).ok()?;
    (hello["do"] == "hello").then_some(())?;
    // the phone says something at least every ten seconds
    line.set_read_timeout(Some(Duration::from_secs(25))).ok()?;
    Some((line, from, to))
}
fn meet(phones: &Arc<Phones>, key: &Key, line: TcpStream, mut from: Seal, mut to: Seal, got: &(impl Fn(u64, Got) + Send + Sync), look: Arc<dyn Fn() -> Result<Vec<u8>, String> + Send + Sync>) {
    let id = phones.next.fetch_add(1, SeqCst) + 1;
    let (out, mail) = sync_channel::<Vec<u8>>(400);
    let (Ok(mut pen), Ok(mut ear)) = (line.try_clone(), line.try_clone()) else { return };
    {
        let mut list = phones.list.lock().unwrap();
        // the code may have been changed in the meantime
        if list.len() >= PHONES || *phones.key.lock().unwrap() != Some(*key) {
            return;
        }
        list.push(Phone { id, out: out.clone(), line });
    }
    std::thread::spawn(move || {
        for m in mail {
            if pen.write_all(&to.close(&m)).is_err() {
                let _ = pen.shutdown(Shutdown::Both);
                return;
            }
        }
    });
    // pictures take a moment, so they have their own thread. The phone asks for each one, so they never pile up
    let (ask, asked) = sync_channel::<()>(1);
    std::thread::spawn(move || {
        let mut last = vec![];
        for _ in asked {
            let m = match look() {
                Ok(p) if p == last => json!({"e": "same"}).to_string().into_bytes(),
                Ok(p) => {
                    let m = [&[1u8][..], &p].concat();
                    last = p;
                    m
                }
                Err(e) => json!({"e": "dark", "p": e}).to_string().into_bytes(),
            };
            if out.send(m).is_err() {
                return;
            }
        }
    });
    got(id, Got::Here);
    let _ = ear.set_read_timeout(Some(Duration::from_millis(200)));
    let alive = || {
        let same_key = { *phones.key.lock().unwrap() == Some(*key) };
        if !same_key {
            return false;
        }
        phones.list.lock().unwrap().iter().any(|p| p.id == id)
    };
    while let Some(m) = from.read_poll(&mut ear, 64 * 1024, &alive) {
        if m.first() == Some(&0) {
            got(id, Got::Sound(m[1..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()));
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&m) else { break };
        let yes = |k: &str| v[k].as_bool().unwrap_or(false);
        match v["do"].as_str().unwrap_or_default() {
            "text" => {
                let t: String = v["text"].as_str().unwrap_or_default().trim().chars().take(4000).collect();
                if !t.is_empty() {
                    got(id, Got::Text(t));
                }
            }
            "talk" => got(id, Got::Talk(yes("on"), yes("finish"))),
            // memory, from a newer phone; an older computer just ignores
            // these, and an older phone ignores the "memory" answer
            "memory" => got(id, Got::Memory),
            "memory_forget" => {
                if let Some(n) = v["id"].as_u64() {
                    got(id, Got::MemoryForget(n));
                }
            }
            "memory_pause" => got(id, Got::MemoryPause(yes("paused"))),
            "memory_add" | "memory_edit" => {
                let kind: String = v["kind"].as_str().unwrap_or_default().chars().take(24).collect();
                let text: String = v["text"].as_str().unwrap_or_default().trim().chars().take(500).collect();
                let tags: Vec<String> = v["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str()).take(8).map(|t| t.chars().take(40).collect()).collect()).unwrap_or_default();
                if !text.is_empty() {
                    if v["do"] == "memory_add" {
                        got(id, Got::MemoryAdd(kind, text, tags));
                    } else if let Some(n) = v["id"].as_u64() {
                        got(id, Got::MemoryEdit(n, kind, text, tags));
                    }
                }
            }
            "stop" => got(id, Got::Stop),
            "reply" => got(id, Got::Reply(yes("yes"))),
            "update" => got(id, Got::Update(v["action"].as_str().unwrap_or_default().into(), v["kind"].as_str().unwrap_or_default().into())),
            "look" => drop(ask.try_send(())),
            "display" => got(id, Got::Display(v["id"].as_str().unwrap_or_default().into())),
            "displays" => got(id, Got::Displays),
            "tap" | "move" | "double" | "right" => {
                let (x, y) = (v["x"].as_f64().unwrap_or(-1.0), v["y"].as_f64().unwrap_or(-1.0));
                if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
                    match v["do"].as_str().unwrap_or_default() {
                        "move" => got(id, Got::Move(x, y)),
                        "double" => got(id, Got::Double(x, y)),
                        "right" => got(id, Got::Right(x, y)),
                        _ => got(id, Got::Tap(x, y)),
                    }
                }
            }
            "drag" => {
                let (x1, y1, x2, y2) = (v["x1"].as_f64().unwrap_or(-1.0), v["y1"].as_f64().unwrap_or(-1.0), v["x2"].as_f64().unwrap_or(-1.0), v["y2"].as_f64().unwrap_or(-1.0));
                if [x1, y1, x2, y2].iter().all(|p| (0.0..=1.0).contains(p)) {
                    got(id, Got::Drag(x1, y1, x2, y2));
                }
            }
            "type" => {
                let t: String = v["text"].as_str().unwrap_or_default().chars().take(2000).collect();
                if !t.is_empty() {
                    got(id, Got::Type(t));
                }
            }
            "key" => {
                let k: String = v["key"].as_str().unwrap_or_default().chars().take(32).collect();
                if !k.is_empty() {
                    got(id, Got::Key(k));
                }
            }
            "scroll" => {
                let (x, y) = (v["x"].as_f64().unwrap_or(0.5), v["y"].as_f64().unwrap_or(0.5));
                let lines = v["lines"].as_i64().unwrap_or(0).clamp(-20, 20) as i32;
                if lines != 0 && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
                    got(id, Got::Scroll(x, y, lines));
                }
            }
            _ => {}
        }
    }
    let _ = ear.shutdown(Shutdown::Both);
    phones.list.lock().unwrap().retain(|p| p.id != id);
    got(id, Got::Gone);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    #[test]
    fn keys_as_text() {
        for _ in 0..50 {
            let k = random();
            assert_eq!(read_key(&write_key(&k)), Some(k));
        }
        assert_eq!(write_key(&[255; 32]).len(), 43);
        assert!(read_key("short").is_none() && read_key(&"!".repeat(43)).is_none());
        assert!(link(&[7; 32], "Anna's Mac & co").contains("&n=Anna%27s%20Mac%20%26%20co&os="));
    }
    fn call(port: u16, key: &Key) -> (TcpStream, Seal, Seal) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let (a, mut b) = (random(), [0u8; 32]);
        s.write_all(&a).unwrap();
        s.read_exact(&mut b).unwrap();
        let salt = [a, b].concat();
        (s, Seal::new(key, &salt, "swooplet phone"), Seal::new(key, &salt, "swooplet computer"))
    }
    fn next(rx: &Receiver<String>) -> String {
        rx.recv_timeout(Duration::from_secs(4)).unwrap_or("nothing".into())
    }
    #[test]
    fn only_with_the_secret() {
        let (key, phones) = (random(), Arc::new(Phones::default()));
        phones.door(Some(key));
        let ((tx, rx), (ptx, prx), p) = (channel(), channel(), phones.clone());
        std::thread::spawn(move || {
            let say = move |_, g| {
                let _ = tx.send(match g { Got::Here => "here".into(), Got::Text(t) => t, Got::Talk(a, b) => format!("talk {a} {b}"), Got::Sound(x) => format!("sound {x:?}"), Got::Stop => "stop".into(), Got::Reply(y) => format!("reply {y}"), Got::Update(a, k) => format!("update {a} {k}"), Got::Gone => "gone".to_string(), Got::Memory => "memory".into(), Got::MemoryForget(n) => format!("forget {n}"), Got::MemoryPause(p) => format!("pause {p}"), Got::MemoryAdd(k, t, _) => format!("add {k} {t}"), Got::MemoryEdit(n, k, t, _) => format!("edit {n} {k} {t}"), _ => "other".into() });
            };
            serve(p, 0, say, || Ok(vec![9, 9]), move |a| { let _ = ptx.send(a); })
        });
        let port = prx.recv_timeout(Duration::from_secs(4)).unwrap();
        // another secret: the door stays shut
        let (mut s, mut out, _) = call(port, &random());
        s.write_all(&out.close(br#"{"do":"hello"}"#)).unwrap();
        assert!(matches!(s.read(&mut [0; 9]), Ok(0) | Err(_)) && !phones.any());
        // the right one
        let (mut s, mut out, mut back) = call(port, &key);
        s.write_all(&out.close(br#"{"do":"hello"}"#)).unwrap();
        assert_eq!(next(&rx), "here");
        let order = out.close(br#"{"do":"text","text":" open notes "}"#);
        s.write_all(&order).unwrap();
        assert_eq!(next(&rx), "open notes");
        s.write_all(&out.close(&[0, 0, 64, 0, 192])).unwrap();
        assert_eq!(next(&rx), "sound [0.5, -0.5]");
        for (m, want) in [(r#"{"do":"talk","on":false,"finish":true}"#, "talk false true"), (r#"{"do":"reply","yes":true}"#, "reply true"), (r#"{"do":"stop"}"#, "stop")] {
            s.write_all(&out.close(m.as_bytes())).unwrap();
            assert_eq!(next(&rx), want);
        }
        phones.tell("pill", json!({"state": "done"}));
        assert_eq!(back.read(&mut s, 9999).unwrap(), br#"{"e":"pill","p":{"state":"done"}}"#);
        s.write_all(&out.close(br#"{"do":"look"}"#)).unwrap();
        assert_eq!(back.read(&mut s, 9999).unwrap(), [1, 9, 9]);
        s.write_all(&out.close(br#"{"do":"look"}"#)).unwrap();
        assert_eq!(back.read(&mut s, 9999).unwrap(), br#"{"e":"same"}"#);
        for (m, want) in [(r#"{"do":"memory"}"#, "memory"), (r#"{"do":"memory_forget","id":7}"#, "forget 7"), (r#"{"do":"memory_pause","paused":true}"#, "pause true"), (r#"{"do":"memory_add","kind":"rule","text":"Use Firefox","tags":["browser"]}"#, "add rule Use Firefox"), (r#"{"do":"memory_edit","id":7,"kind":"rule","text":"Use Firefox always"}"#, "edit 7 rule Use Firefox always")] {
            s.write_all(&out.close(m.as_bytes())).unwrap();
            assert_eq!(next(&rx), want);
        }
        // the same message once more is thrown out
        s.write_all(&order).unwrap();
        assert_eq!(next(&rx), "gone");
        // a new code sends the phones away
        let (mut s, mut out, mut back) = call(port, &key);
        s.write_all(&out.close(br#"{"do":"hello"}"#)).unwrap();
        assert_eq!(next(&rx), "here");
        phones.door(Some(random()));
        assert!(back.read(&mut s, 9999).is_none());
        assert_eq!(next(&rx), "gone");
        assert!(!phones.any());
    }
}
