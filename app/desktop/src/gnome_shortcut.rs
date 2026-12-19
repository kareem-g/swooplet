//! GNOME Wayland global shortcuts.
//!
//! GNOME's xdg-desktop-portal does not implement GlobalShortcuts (the portal
//! call fails with UnknownMethod), so Swooplet cannot grab its talk key through
//! the portal. GNOME only allows global shortcuts that the person has added in
//! Settings → Keyboard → Custom Shortcuts. This helper registers the app's own
//! custom shortcut entry via `gsettings` when running under GNOME, so the
//! configured talk key opens Swooplet just like on X11/macOS. Existing custom
//! shortcuts are preserved; only the unique `swooplet` entry is created/updated.
//!
//! A second launch receives `--open` through the single-instance plugin.
#![cfg(target_os = "linux")]

use std::process::Command;

const MEDIA_KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
const CUSTOM_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const PATH: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/swooplet/";

fn gnome_wayland() -> bool {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let desktop = format!("{} {} {}", env("XDG_CURRENT_DESKTOP"), env("XDG_SESSION_DESKTOP"), env("DESKTOP_SESSION")).to_ascii_lowercase();
    if !desktop.contains("gnome") {
        return false;
    }
    // GNOME on X11 lets the global-shortcut plugin register keys itself; only
    // the Wayland session needs the GSettings custom shortcut path.
    env("WAYLAND_DISPLAY").is_empty() == false || env("XDG_SESSION_TYPE").eq_ignore_ascii_case("wayland")
}

/// "/org/.../a/", "/org/.../b/" -> the list entries, preserving order.
fn parse_paths(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\'' {
            let mut value = String::new();
            for d in chars.by_ref() {
                if d == '\'' {
                    break;
                }
                value.push(d);
            }
            if !value.is_empty() {
                out.push(value);
            }
        }
    }
    out
}

/// "Ctrl+Alt+Space" -> "<Control><Alt>space" (GNOME custom shortcut syntax).
fn gsettings_binding(key: &str) -> Option<String> {
    let mut parts: Vec<&str> = key.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let last = parts.pop()?;
    if last.is_empty() {
        return None;
    }
    let keyname = match last.to_ascii_lowercase().as_str() {
        "space" => "space".to_string(),
        "enter" | "return" => "Return".to_string(),
        "tab" => "Tab".to_string(),
        "escape" | "esc" => "Escape".to_string(),
        "backspace" => "BackSpace".to_string(),
        "delete" => "Delete".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        other if other.chars().count() == 1 => other.to_string(),
        other if other.starts_with('f') && other[1..].parse::<u8>().is_ok() => other.to_string(),
        _ => return None,
    };
    let mut mods = String::new();
    for m in parts {
        mods.push_str(match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "primary" => "<Control>",
            "alt" | "option" => "<Alt>",
            "shift" => "<Shift>",
            "super" | "meta" | "win" | "cmd" | "command" => "<Super>",
            _ => return None,
        });
    }
    Some(format!("{mods}{keyname}"))
}

fn gsettings(args: &[&str]) -> Result<String, String> {
    let out = Command::new("gsettings").args(args).output().map_err(|e| format!("gsettings: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { format!("gsettings {} failed", args.join(" ")) } else { err });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Installs or updates Swooplet's GNOME custom shortcut for `key`. Returns the
/// binding and command written. Does nothing (Ok(None)) outside GNOME Wayland.
pub fn ensure(key: &str) -> Result<Option<(String, String)>, String> {
    if !gnome_wayland() {
        return Ok(None);
    }
    let binding = gsettings_binding(key).ok_or_else(|| format!("Unsupported shortcut for GNOME: {key}"))?;
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let exe = exe.to_string_lossy();
    let quoted = if exe.contains(char::is_whitespace) || exe.contains(['"', '\'', '\\']) {
        format!("\"{}\"", exe.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        exe.to_string()
    };
    let command = format!("{quoted} --open");

    // Read the existing custom shortcut path list so we preserve every other
    // shortcut the person configured.
    let current = gsettings(&["get", MEDIA_KEYS, "custom-keybindings"])
        .map_err(|e| format!("GNOME custom shortcuts are not available ({e})"))?;
    let mut paths = parse_paths(&current);
    if !paths.iter().any(|p| p == PATH) {
        paths.push(PATH.to_string());
        let rendered = format!("[{}]", paths.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", "));
        gsettings(&["set", MEDIA_KEYS, "custom-keybindings", &rendered])?;
    }
    let schema = format!("{CUSTOM_SCHEMA}:{PATH}");
    gsettings(&["set", &schema, "name", "Swooplet"])?;
    gsettings(&["set", &schema, "command", &command])?;
    gsettings(&["set", &schema, "binding", &binding])?;
    Ok(Some((binding, command)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_modifier_shortcuts_for_gnome() {
        assert_eq!(gsettings_binding("Ctrl+Alt+Space").as_deref(), Some("<Control><Alt>space"));
        assert_eq!(gsettings_binding("Alt+Space").as_deref(), Some("<Alt>space"));
        assert_eq!(gsettings_binding("Ctrl+Shift+Space").as_deref(), Some("<Control><Shift>space"));
        assert_eq!(gsettings_binding("F9").as_deref(), Some("f9"));
        assert_eq!(gsettings_binding("Ctrl+Nope"), None);
    }

    #[test]
    fn parses_gvariant_path_lists_preserving_existing_entries() {
        assert!(parse_paths("@as []").is_empty());
        assert_eq!(parse_paths("['/org/a/', '/org/b/']"), vec!["/org/a/", "/org/b/"]);
        assert_eq!(parse_paths("['/org/a/']"), vec!["/org/a/"]);
    }
}
