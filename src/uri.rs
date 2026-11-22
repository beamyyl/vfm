//! `file://` URIs: desktops hand them to us (`%U`, D-Bus) and the file chooser portal wants them back.

use std::{
    ffi::OsString,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

/// A path, or a `file://` URI as desktops pass them with `%U`
/// (`file:///home/me/My%20Stuff`, `file://localhost/...`).
pub fn path_arg(raw: OsString) -> PathBuf {
    let bytes = raw.into_vec();
    let Some(rest) = bytes.strip_prefix(b"file://") else {
        return PathBuf::from(OsString::from_vec(bytes));
    };
    // skip the host part: "" or "localhost" (or this machine's name)
    let path = match rest.iter().position(|&b| b == b'/') {
        Some(i) => &rest[i..],
        None => b"/",
    };
    PathBuf::from(OsString::from_vec(percent_decode(path)))
}

/// The local path of a `file://` URI; `None` for other schemes (`sftp://`, `trash://`...).
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    if uri.starts_with("file://") || uri.starts_with('/') {
        Some(path_arg(uri.into()))
    } else {
        None
    }
}

pub fn path_to_uri(p: &Path) -> String {
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~!$&'()*+,;=:@".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

fn percent_decode(s: &[u8]) -> Vec<u8> {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' && i + 2 < s.len() {
            if let (Some(h), Some(l)) = (hex(s[i + 1]), hex(s[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris() {
        let p = |s: &str| path_arg(s.into());
        assert_eq!(p("/plain/path"), PathBuf::from("/plain/path"));
        assert_eq!(p("relative"), PathBuf::from("relative"));
        assert_eq!(p("file:///home/me/My%20Stuff"), PathBuf::from("/home/me/My Stuff"));
        assert_eq!(p("file://localhost/tmp/a%2Fb%"), PathBuf::from("/tmp/a/b%"));
        assert_eq!(p("file:///caf%C3%A9"), PathBuf::from("/café"));
        assert_eq!(p("file:///bad%zzname"), PathBuf::from("/bad%zzname"));
        assert_eq!(uri_to_path("sftp://host/x"), None);
    }

    #[test]
    fn round_trip() {
        for s in ["/home/me/My Stuff/a#b?.txt", "/café/100%", "/x/[1] (copy).pdf"] {
            let u = path_to_uri(Path::new(s));
            assert!(!u.contains(' ') && !u.contains('#') && !u.contains('?'), "{u}");
            assert_eq!(uri_to_path(&u), Some(PathBuf::from(s)));
        }
    }
}
