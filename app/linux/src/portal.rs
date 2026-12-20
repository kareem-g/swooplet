//! Wayland: programs may only use the mouse, the keyboard and the screen through the desktop's own service, which asks the person once.
use crate::picture::Picture;
use futures_util::StreamExt;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;
use zbus::zvariant::{DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, MessageStream};

type Options<'a> = HashMap<&'a str, Value<'a>>;
type Answer = HashMap<String, OwnedValue>;
const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const REMOTE: &str = "org.freedesktop.portal.RemoteDesktop";
const CAST: &str = "org.freedesktop.portal.ScreenCast";
const KEYS: &str = "org.freedesktop.portal.GlobalShortcuts";

pub struct Portal {
    c: Connection,
    session: OwnedObjectPath,
    stream: Option<u32>,
    /// where the shared display sits among all displays
    at: (f64, f64),
}

/// Version prefix for a remembered portal selection. Files without it were
/// written by the old one-screen path that never passed the token back to
/// screen selection; they are ignored once so the person gets one prompt
/// where all screens can be chosen, then is never asked again.
const TOKEN_VERSION: &str = "v2:";

pub fn remembered_token(raw: &str) -> Option<String> {
    let t = raw.trim();
    t.strip_prefix(TOKEN_VERSION).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string)
}

pub fn token_to_save(token: &str) -> String {
    format!("{TOKEN_VERSION}{}", token.trim())
}

fn name() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!("swooplet{}", N.fetch_add(1, Relaxed))
}
fn wrong(e: zbus::Error) -> String {
    format!("The desktop does not allow it: {e}")
}
async fn call<B: serde::Serialize + DynamicType>(c: &Connection, of: &str, what: &str, with: &B) -> Result<zbus::Message, String> {
    c.call_method(Some(DESKTOP), PATH, Some(of), what, with).await.map_err(wrong)
}
/// Asks the desktop for something and waits for the answer, which may take until the person decides.
async fn ask<B: serde::Serialize + DynamicType>(c: &Connection, of: &str, what: &str, token: &str, with: &B) -> Result<Answer, String> {
    let me = c.unique_name().ok_or("no connection")?.trim_start_matches(':').replace('.', "_");
    let path = format!("/org/freedesktop/portal/desktop/request/{me}/{token}");
    // listen first, so that a quick answer is not missed
    let rule = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface("org.freedesktop.portal.Request").and_then(|r| r.member("Response")).and_then(|r| r.path(path)).map_err(wrong)?.build();
    let mut answers = MessageStream::for_match_rule(rule, c, Some(4)).await.map_err(wrong)?;
    call(c, of, what, with).await?;
    let m = answers.next().await.ok_or("The desktop did not answer")?.map_err(wrong)?;
    let (code, answer): (u32, Answer) = m.body().deserialize().map_err(wrong)?;
    if code == 0 { Ok(answer) } else { Err("This was not allowed".into()) }
}
async fn session(c: &Connection, of: &str) -> Result<OwnedObjectPath, String> {
    let (t, s) = (name(), name());
    let a = ask(c, of, "CreateSession", &t, &(Options::from([("handle_token", t.as_str().into()), ("session_handle_token", s.as_str().into())]),)).await?;
    let p = a.get("session_handle").and_then(|v| <&str>::try_from(v).ok()).ok_or("The desktop did not start a session")?;
    ObjectPath::try_from(p).map(Into::into).map_err(|e| e.to_string())
}

impl Portal {
    /// `memory`: the file that keeps the person's permission, so that they are asked only once.
    /// `view`: the display Swooplet acts on (x, y, w, h); when several screens are shared the
    /// stream for this display is the one pointer motion uses.
    pub fn new(memory: &PathBuf, view: (f64, f64, f64, f64)) -> Result<Portal, String> {
        let raw = std::fs::read_to_string(memory).unwrap_or_default();
        let old = remembered_token(&raw);
        let mut attempts: Vec<Option<String>> = vec![];
        if let Some(t) = old {
            attempts.push(Some(t));
        }
        attempts.push(None);
        let mut last_err = String::from("The desktop did not allow screen sharing");
        for (i, token) in attempts.into_iter().enumerate() {
            match Self::start(memory, view, token.as_deref()) {
                Ok(p) => return Ok(p),
                Err(e) => {
                    last_err = e;
                    if i == 0 {
                        eprintln!("[portal] remembered selection was not accepted ({last_err}); asking once more");
                    }
                }
            }
        }
        Err(last_err)
    }
    fn start(memory: &PathBuf, view: (f64, f64, f64, f64), restore: Option<&str>) -> Result<Portal, String> {
        zbus::block_on(async {
            let c = Connection::session().await.map_err(wrong)?;
            let s = session(&c, REMOTE).await?;
            let t = name();
            // Devices: keyboard + pointer. Persistent (2), restored from the
            // token when the desktop remembers it.
            let mut dev = Options::from([("handle_token", t.as_str().into()), ("types", 3u32.into()), ("persist_mode", 2u32.into())]);
            if let Some(tok) = restore {
                dev.insert("restore_token", tok.into());
            }
            ask(&c, REMOTE, "SelectDevices", &t, &(&s, dev)).await?;
            let t = name();
            // Sources: all screens (multiple=true). Persistence belongs ONLY
            // to RemoteDesktop.SelectDevices (per the portal spec): sending
            // persist_mode or restore_token here makes xdg-desktop-portal
            // answer "Remote desktop sessions cannot persist". The restored
            // SelectDevices token carries the whole saved selection,
            // including all chosen screens.
            let src = Options::from([
                ("handle_token", t.as_str().into()),
                ("types", 1u32.into()),
                ("multiple", true.into()),
            ]);
            ask(&c, CAST, "SelectSources", &t, &(&s, src)).await?;
            let t = name();
            let a = ask(&c, REMOTE, "Start", &t, &(&s, "", Options::from([("handle_token", t.as_str().into())]))).await?;
            if let Some(new) = a.get("restore_token").and_then(|v| <&str>::try_from(v).ok()).filter(|v| !v.trim().is_empty()) {
                let body = token_to_save(new);
                let tmp = memory.with_extension("new");
                let _ = std::fs::write(&tmp, &body).and_then(|_| std::fs::rename(&tmp, memory));
                eprintln!("[portal] remembered selection for all screens");
            }
            let streams: Vec<(u32, Answer)> = a.get("streams").and_then(|v| v.try_clone().ok()).and_then(|v| v.try_into().ok()).unwrap_or_default();
            let pos = |s: &(u32, Answer)| -> (f64, f64) {
                s.1.get("position")
                    .and_then(|v| v.try_clone().ok())
                    .and_then(|v| <(i32, i32)>::try_from(v).ok())
                    .map_or((0.0, 0.0), |(x, y)| (x as f64, y as f64))
            };
            let chosen = streams.iter().find(|s| {
                let (x, y) = pos(s);
                (x - view.0).abs() < 1.0 && (y - view.1).abs() < 1.0
            }).or_else(|| streams.first());
            let at = chosen.map(pos).unwrap_or((0.0, 0.0));
            eprintln!("[portal] {} shared screen(s); acting display at {at:?}", streams.len());
            Ok(Portal { c, session: s, stream: chosen.map(|s| s.0), at })
        })
    }
    fn send<B: serde::Serialize + DynamicType>(&self, what: &str, with: &B) -> Result<(), String> {
        zbus::block_on(call(&self.c, REMOTE, what, with)).map(|_| ())
    }
    pub fn key(&self, y: u32, down: bool) -> Result<(), String> {
        self.send("NotifyKeyboardKeysym", &(&self.session, Options::new(), y as i32, down as u32))
    }
    pub fn press(&self, hold: &[u32], y: u32) -> Result<(), String> {
        for &h in hold {
            self.key(h, true)?;
        }
        self.key(y, true)?;
        self.key(y, false)?;
        for &h in hold.iter().rev() {
            self.key(h, false)?;
        }
        std::thread::sleep(Duration::from_millis(3));
        Ok(())
    }
    /// Where the shared display sits among all displays.
    pub fn at(&self) -> (f64, f64) {
        self.at
    }
    pub fn go(&self, x: f64, y: f64) -> Result<(), String> {
        let s = self.stream.ok_or("The desktop did not share the screen, so I can't move the mouse")?;
        self.send("NotifyPointerMotionAbsolute", &(&self.session, Options::new(), s, x, y))?;
        std::thread::sleep(Duration::from_millis(15));
        Ok(())
    }
    pub fn button(&self, right: bool, down: bool) -> Result<(), String> {
        self.send("NotifyPointerButton", &(&self.session, Options::new(), if right { 0x111i32 } else { 0x110 }, down as u32))?;
        std::thread::sleep(Duration::from_millis(12));
        Ok(())
    }
    pub fn wheel(&self, across: bool, steps: i32) -> Result<(), String> {
        self.send("NotifyPointerAxisDiscrete", &(&self.session, Options::new(), across as u32, steps))
    }
}
/// A picture of the whole screen.
pub fn picture() -> Result<Picture, String> {
    let uri = zbus::block_on(async {
        let c = Connection::session().await.map_err(wrong)?;
        let t = name();
        let a = ask(&c, "org.freedesktop.portal.Screenshot", "Screenshot", &t, &("", Options::from([("handle_token", t.as_str().into()), ("interactive", false.into())]))).await?;
        a.get("uri").and_then(|v| <&str>::try_from(v).ok()).map(String::from).ok_or("The desktop gave no picture".to_string())
    })?;
    let file = plain(uri.strip_prefix("file://").ok_or("The desktop gave no picture")?);
    let b = std::fs::read(&file).map_err(|e| format!("The picture is gone: {e}"))?;
    let _ = std::fs::remove_file(&file); // it was made only for this moment
    Picture::from_png(&b)
}
/// "%20" -> " "
fn plain(s: &str) -> String {
    let (b, mut o, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        match s.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(x) => {
                o.push(x);
                i += 3;
            }
            None => {
                o.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&o).into()
}
/// Tells when the talk key goes down (true) and up (false). Returns only when the desktop does not offer this.
/// `ready` is called once the moment the desktop has given Swooplet the key.
pub fn shortcut(key: &str, ready: impl FnOnce(), on: impl Fn(bool)) -> Result<(), String> {
    // "Ctrl+Alt+Space" -> "CTRL+ALT+space"
    let parts: Vec<&str> = key.split('+').collect();
    let (last, mods) = parts.split_last().ok_or("no key")?;
    let wish: String = mods.iter().map(|m| format!("{}+", match m.to_lowercase().as_str() { "super" => "LOGO".into(), m => m.to_uppercase() })).collect::<String>() + &last.to_lowercase();
    zbus::block_on(async {
        let c = Connection::session().await.map_err(wrong)?;
        let s = session(&c, KEYS).await?;
        let rule = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(KEYS).and_then(|r| r.path(PATH)).map_err(wrong)?.build();
        let mut news = MessageStream::for_match_rule(rule, &c, Some(16)).await.map_err(wrong)?;
        let t = name();
        let one = vec![("talk", Options::from([("description", "Open Swooplet, hold to talk".into()), ("preferred_trigger", wish.as_str().into())]))];
        ask(&c, KEYS, "BindShortcuts", &t, &(&s, one, "", Options::from([("handle_token", t.as_str().into())]))).await?;
        ready();
        while let Some(Ok(m)) = news.next().await {
            match m.header().member().map(|m| m.as_str()) {
                Some("Activated") => on(true),
                Some("Deactivated") => on(false),
                _ => {}
            }
        }
        Err("The desktop ended the shortcut".into())
    })
}
#[cfg(test)]
mod tests {
    #[test]
    fn memory_file_versioning_migrates_legacy_token_once() {
        // Legacy token from the old single-screen path is ignored once so the
        // person can choose all screens and remember permanently.
        assert_eq!(super::remembered_token("3dbed0ec-0d90-4e0f-8811-585d236cfe18"), None);
        let saved = super::token_to_save("abc-123");
        assert_eq!(saved, "v2:abc-123");
        assert_eq!(super::remembered_token(&saved).as_deref(), Some("abc-123"));
        assert_eq!(super::remembered_token("v2:   "), None);
    }

    #[test]
    fn file_names() {
        assert_eq!(super::plain("/home/a/My%20Pictures/%C3%A9.png"), "/home/a/My Pictures/é.png");
        assert_eq!(super::plain("100%"), "100%");
    }
}
