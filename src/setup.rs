//! `vfm --set-default` / `--unset-default`: make vfm the file manager for this user.
//!
//! 1. folders open in vfm (`xdg-mime default vfm.desktop inode/directory`)
//! 2. D-Bus starts `vfm --dbus` for "Show in folder" (org.freedesktop.FileManager1) and for the
//!    file chooser portal: service files in ~/.local/share/dbus-1/services, which win over the
//!    system's (Nautilus') ones
//! 3. xdg-desktop-portal is told to use vfm for Open / Save dialogs, in
//!    ~/.config/xdg-desktop-portal/<desktop>-portals.conf
//!
//! The portal also needs /usr/share/xdg-desktop-portal/portals/vfm.portal, which only root can
//! install (`sudo make install` does); xdg-desktop-portal looks nowhere else.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use crate::dbus::{FM_NAME, PORTAL_NAME};

const MARK: &str = "vfm";
const FILECHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
pub const PORTAL_FILE: &str = "/usr/share/xdg-desktop-portal/portals/vfm.portal";
/// first line of a portals.conf vfm made itself, so --unset-default can delete it
const MADE_BY: &str = "# made by vfm --set-default; vfm --unset-default removes it";
/// remembers the FileChooser line vfm replaced, for --unset-default
const WAS: &str = "# vfm --set-default replaced: ";

fn services_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_default().join("dbus-1").join("services")
}

fn service_file(name: &str) -> PathBuf {
    services_dir().join(format!("{name}.service"))
}

/// Whether `vfm --set-default` asked for "Show in folder": our FileManager1 service file is there.
pub fn filemanager_enabled() -> bool {
    std::fs::read_to_string(service_file(FM_NAME)).is_ok_and(|s| s.contains(MARK))
}

pub fn set_default() -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    if exe.starts_with(std::env::current_dir().unwrap_or_default().join("target")) || exe.to_string_lossy().contains("/target/") {
        println!("note: {} looks like a build folder; the desktop will run vfm from there.", exe.display());
        println!("      `make install` first, then run the installed vfm --set-default.");
    }

    // 1. folders
    match Command::new("xdg-mime").args(["default", "vfm.desktop", "inode/directory"]).status() {
        Ok(s) if s.success() => println!("✓ folders open in vfm"),
        _ => println!("✗ couldn't run xdg-mime default vfm.desktop inode/directory"),
    }
    if !desktop_file_installed() {
        println!("  (vfm.desktop isn't installed yet: `make install` adds it)");
    }

    // 2. D-Bus services
    std::fs::create_dir_all(services_dir())?;
    for name in [FM_NAME, PORTAL_NAME] {
        let body = format!(
            "# {MARK}: written by vfm --set-default\n[D-BUS Service]\nName={name}\nExec={} --dbus\n",
            exe.display()
        );
        std::fs::write(service_file(name), body)?;
    }
    println!("✓ \"Show in folder\" opens vfm   ({})", tilde(&service_file(FM_NAME)));

    // 3. the portal's Open / Save dialogs
    let conf = portal_conf_path();
    let text = std::fs::read_to_string(&conf).ok();
    let new = match &text {
        Some(t) => set_filechooser(t),
        // start from what the desktop uses now, so the other portals keep working
        None => format!("{MADE_BY}\n{}", set_filechooser(&effective_portal_conf().unwrap_or_default())),
    };
    if let Some(dir) = conf.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&conf, new)?;
    println!("✓ Open / Save dialogs use vfm   ({})", tilde(&conf));
    if !Path::new(PORTAL_FILE).exists() {
        println!("  ✗ but {PORTAL_FILE} is missing, and only root can add it:");
        println!("      sudo make install          (or: sudo make install-portal)");
    }

    restart_portal();
    if name_owner_pid(FM_NAME).is_some() {
        println!("\nAnother file manager is running and still answers \"Show in folder\";");
        println!("quit it (for Nautilus: nautilus -q) and vfm takes over.");
    }
    println!("\nApps that use the portal (Flatpak and Snap apps, like Firefox) now open vfm for");
    println!("Open / Save. Undo it all with: vfm --unset-default");
    Ok(())
}

pub fn unset_default() -> anyhow::Result<()> {
    // 1. folders: back to the usual file manager, if there is one
    if query_default().as_deref() == Some("vfm.desktop") {
        let fallback = ["org.gnome.Nautilus.desktop", "org.kde.dolphin.desktop", "thunar.desktop", "nemo.desktop"]
            .into_iter()
            .find(|d| desktop_file_exists(d));
        match fallback {
            Some(d) => {
                let _ = Command::new("xdg-mime").args(["default", d, "inode/directory"]).status();
                println!("✓ folders open in {d} again");
            }
            None => println!("  folders still open in vfm: pick another file manager in your settings"),
        }
    }

    // 2. D-Bus services
    for name in [FM_NAME, PORTAL_NAME] {
        let f = service_file(name);
        if std::fs::read_to_string(&f).is_ok_and(|s| s.contains(MARK)) {
            std::fs::remove_file(&f)?;
        }
    }
    println!("✓ \"Show in folder\" goes back to the system's file manager");

    // 3. portal
    let conf = portal_conf_path();
    if let Ok(t) = std::fs::read_to_string(&conf) {
        if t.starts_with(MADE_BY) {
            std::fs::remove_file(&conf)?;
        } else {
            std::fs::write(&conf, unset_filechooser(&t))?;
        }
    }
    println!("✓ Open / Save dialogs go back to the desktop's");
    restart_portal();
    Ok(())
}

// ------------------------------------------------------------ portals.conf

/// Lowercased names from XDG_CURRENT_DESKTOP, e.g. ["ubuntu", "gnome"].
fn desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn candidates(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = desktops().iter().map(|d| dir.join(format!("{d}-portals.conf"))).collect();
    v.push(dir.join("portals.conf"));
    v
}

/// The user's portals.conf to edit: the one xdg-desktop-portal reads first from ~/.config, or a new
/// one for this desktop.
fn portal_conf_path() -> PathBuf {
    let dir = dirs::config_dir().unwrap_or_default().join("xdg-desktop-portal");
    let c = candidates(&dir);
    c.iter().find(|p| p.exists()).cloned().unwrap_or_else(|| c[0].clone())
}

/// The config xdg-desktop-portal uses now, from the system folders (see portals.conf(5)).
fn effective_portal_conf() -> Option<String> {
    let mut dirs: Vec<PathBuf> = vec![];
    let cfg = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
    dirs.extend(cfg.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    dirs.push("/etc".into());
    let data = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(data.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    dirs.push("/usr/share".into());
    dirs.iter()
        .flat_map(|d| candidates(&d.join("xdg-desktop-portal")))
        .find_map(|p| std::fs::read_to_string(p).ok())
}

/// `FileChooser=vfm` in [preferred], remembering the line it replaces.
fn set_filechooser(text: &str) -> String {
    let mut out: Vec<String> = vec![];
    let mut in_pref = false;
    let mut done = false;
    let ours = format!("{FILECHOOSER}=vfm");
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if in_pref && !done {
                out.push(ours.clone());
                done = true;
            }
            in_pref = t == "[preferred]";
        } else if in_pref && key_of(t) == Some(FILECHOOSER) {
            if !done {
                if t != ours {
                    out.push(format!("{WAS}{t}"));
                }
                out.push(ours.clone());
                done = true;
            }
            continue;
        }
        out.push(line.to_string());
    }
    // not done yet: [preferred] was the last section, or there is none
    if !done {
        if !in_pref {
            out.push("[preferred]".into());
            // without a default, only the FileChooser would work at all
            out.push("default=*".into());
        }
        out.push(ours);
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Undo `set_filechooser`: drop our line and bring back the one it replaced.
fn unset_filechooser(text: &str) -> String {
    let mut out: Vec<String> = vec![];
    for line in text.lines() {
        let t = line.trim();
        if let Some(old) = t.strip_prefix(WAS) {
            out.push(old.to_string());
        } else if key_of(t) == Some(FILECHOOSER) && t.ends_with("=vfm") {
            continue;
        } else {
            out.push(line.to_string());
        }
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

fn key_of(line: &str) -> Option<&str> {
    line.split_once('=').map(|(k, _)| k.trim())
}

/// dbus-broker (most desktops' session bus) only reads service files at startup or when told to
fn reload_dbus() {
    let ok = Command::new("busctl")
        .args(["--user", "call", "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ReloadConfig"])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        println!("  couldn't reload D-Bus: log out and in for \"Show in folder\" and the dialogs to switch");
    }
}

fn restart_portal() {
    // the new D-Bus services first, or the portal can't start vfm
    reload_dbus();
    // it reads its config only at startup
    let ok = Command::new("systemctl")
        .args(["--user", "try-restart", "xdg-desktop-portal.service"])
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        println!("✓ restarted xdg-desktop-portal");
    } else {
        println!("  restart xdg-desktop-portal (or log out and in) for the dialogs to switch");
    }
}

// ------------------------------------------------------------ helpers

fn query_default() -> Option<String> {
    let out = Command::new("xdg-mime").args(["query", "default", "inode/directory"]).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn desktop_file_exists(name: &str) -> bool {
    let mut dirs = vec![dirs::data_dir().unwrap_or_default()];
    let data = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(data.split(':').map(PathBuf::from));
    dirs.iter().any(|d| d.join("applications").join(name).exists())
}

fn desktop_file_installed() -> bool {
    desktop_file_exists("vfm.desktop")
}

fn name_owner_pid(name: &str) -> Option<u32> {
    let out = Command::new("busctl").args(["--user", "status", name]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("PID=").and_then(|p| p.trim().parse().ok()))
}

fn tilde(p: &Path) -> String {
    crate::app::tilde(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GNOME: &str = "[preferred]\ndefault=gnome;gtk;\norg.freedesktop.impl.portal.Secret=oo7-portal;gnome-keyring;\n";

    #[test]
    fn adds_and_removes() {
        let s = set_filechooser(GNOME);
        assert_eq!(
            s,
            "[preferred]\ndefault=gnome;gtk;\norg.freedesktop.impl.portal.Secret=oo7-portal;gnome-keyring;\n\
             org.freedesktop.impl.portal.FileChooser=vfm\n"
        );
        assert_eq!(set_filechooser(&s), s, "twice is the same as once");
        assert_eq!(unset_filechooser(&s), GNOME);
    }

    #[test]
    fn replaces_and_restores() {
        let t = "[preferred]\ndefault=wlr\norg.freedesktop.impl.portal.FileChooser=gtk\n[other]\nx=1\n";
        let s = set_filechooser(t);
        assert!(s.contains("FileChooser=vfm") && !s.contains("\norg.freedesktop.impl.portal.FileChooser=gtk"));
        assert_eq!(unset_filechooser(&s), t);
    }

    #[test]
    fn section_after_preferred() {
        let s = set_filechooser("[preferred]\ndefault=gtk\n[x]\ny=1\n");
        assert_eq!(s, "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.FileChooser=vfm\n[x]\ny=1\n");
    }

    #[test]
    fn empty() {
        assert_eq!(set_filechooser(""), "[preferred]\ndefault=*\norg.freedesktop.impl.portal.FileChooser=vfm\n");
    }
}
