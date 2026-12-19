//! Video and music playback, through MPRIS: the standard media door on the
//! Linux desktop (Chromium, Firefox, Spotify, VLC and the rest all offer it).
//! Nothing here knows about Swooplet's words: the model picks a media tool,
//! and this only asks the player on the session bus to play, pause or stop.
use std::time::{Duration, Instant};
use zbus::blocking::{Connection, Proxy};

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

#[derive(Clone)]
struct Player {
    name: String,
    status: String,
    can_play: bool,
    can_pause: bool,
}

fn proxy<'a>(conn: &Connection, name: &'a str) -> Result<Proxy<'a>, String> {
    Proxy::new(conn, name, "/org/mpris/MediaPlayer2", PLAYER).map_err(|e| e.to_string())
}

fn players(conn: &Connection) -> Vec<Player> {
    let Ok(reply) = conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "ListNames", &()) else {
        return vec![];
    };
    let Ok(names) = reply.body().deserialize::<Vec<String>>() else { return vec![] };
    let mut list = Vec::new();
    for name in names.into_iter().filter(|n| n.starts_with("org.mpris.MediaPlayer2.")) {
        let Ok(p) = proxy(conn, &name) else { continue };
        let Ok(status) = p.get_property::<String>("PlaybackStatus") else { continue };
        let can_play = p.get_property::<bool>("CanPlay").unwrap_or(false);
        let can_pause = p.get_property::<bool>("CanPause").unwrap_or(false);
        list.push(Player { name: name.clone(), status, can_play, can_pause });
    }
    list
}

fn rank(p: &Player, action: &str) -> u8 {
    let active = p.status == "Playing";
    let paused = p.status == "Paused";
    match action {
        // Resuming wants the paused thing first, then one that can start,
        // then whatever is already playing (nothing left to do).
        "play" => {
            if paused { 0 }
            else if p.can_play && !active { 1 }
            else if active { 2 }
            else if p.can_play { 3 }
            else { 4 }
        }
        // Pausing or stopping wants the thing that is actually playing.
        _ => {
            if active { 0 }
            else if paused { 1 }
            else if p.can_pause || p.can_play { 2 }
            else { 3 }
        }
    }
}

fn status_of(conn: &Connection, name: &str) -> Option<String> {
    proxy(conn, name).ok()?.get_property::<String>("PlaybackStatus").ok()
}

fn playable(p: &Player, action: &str) -> bool {
    match action {
        "play" => p.status == "Playing" || p.can_play || p.status == "Paused",
        "pause" | "stop" => p.status == "Paused" || p.status == "Stopped" || p.can_pause || p.can_play,
        _ => false,
    }
}

/// Ask the active player to play/resume, pause or stop. Returns the player's
/// name and the playback status it settled on.
pub fn control(action: &str) -> Result<(String, String), String> {
    let action = match action {
        "resume" => "play",
        a @ ("play" | "pause" | "stop") => a,
        other => return Err(format!("Unknown media action: {other}")),
    };
    let conn = Connection::session().map_err(|e| format!("The desktop media service is not reachable ({e})"))?;
    let mut list = players(&conn);
    if list.is_empty() {
        return Err("No video or music player is open".into());
    }
    list.sort_by_key(|p| rank(p, action));
    let Some(pick) = list.into_iter().find(|p| playable(p, action)) else {
        return Err("No video or music player can do that right now".into());
    };
    let name = pick.name.clone();
    let p = proxy(&conn, &name)?;

    // Already in the wanted state: nothing to send.
    let wanted = |s: &str| match action {
        "play" => s == "Playing",
        // "stop playing the video" pauses it: unlike MPRIS Stop it keeps the
        // media session alive, so "play that video" afterwards resumes it.
        _ => s == "Paused" || s == "Stopped",
    };
    if wanted(&pick.status) {
        return Ok((name.clone(), pick.status));
    }

    let method = match action {
        "play" => "Play",
        "pause" => "Pause",
        _ => {
            if pick.can_pause || pick.status == "Playing" { "Pause" } else { "Stop" }
        }
    };
    let call = || -> Result<(), String> {
        let _: () = p.call(method, &()).map_err(|e| format!("The player refused {method} ({e})"))?;
        Ok(())
    };
    call()?;

    let until = Instant::now() + Duration::from_millis(1500);
    let mut status = pick.status.clone();
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(120));
        if let Some(s) = status_of(&conn, &name) {
            status = s;
            if wanted(&status) {
                return Ok((name.clone(), status));
            }
        }
    }
    // Some players ignore the first Play while their media wakes up: one retry.
    if action == "play" {
        let _: Result<(), _> = p.call(method, &());
        std::thread::sleep(Duration::from_millis(350));
        if let Some(s) = status_of(&conn, &name) {
            status = s;
            if wanted(&status) {
                return Ok((name.clone(), status));
            }
        }
    }
    Err(format!("The player stayed {status} after {method}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_action_is_refused() {
        assert!(super::control("dance").is_err());
    }
    #[test]
    #[ignore]
    fn real_bus_round_trip() {
        let paused = super::control("pause").unwrap();
        println!("paused: {paused:?}");
        let played = super::control("play").unwrap();
        println!("played: {played:?}");
        let stopped = super::control("stop").unwrap();
        println!("stopped: {stopped:?}");
        let resumed = super::control("play").unwrap();
        println!("resumed: {resumed:?}");
        assert_eq!(played.1, "Playing");
        assert_eq!(resumed.1, "Playing");
    }
}
