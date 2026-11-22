//! Picker mode (`vfm --pick open|save|savefiles`): vfm as an Open / Save dialog.
//! The D-Bus file chooser (see dbus.rs) runs vfm like this in a terminal window; you can also use it
//! from scripts. The chosen paths are written to the `--pick-out` file, one per line; an empty file
//! means cancelled.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    /// choose existing files (or folders, with `directory`)
    Open,
    /// choose where to save one file
    Save,
    /// choose a folder to save several files into
    SaveFiles,
}

pub struct Filter {
    pub name: String,
    /// lowercase globs (`*.png`); matched case-insensitively, as the freedesktop MIME globs are
    pub globs: Vec<String>,
}

pub struct Pick {
    pub kind: PickKind,
    pub multiple: bool,
    pub directory: bool,
    /// Save: the file name to save as
    pub name: String,
    pub filters: Vec<Filter>,
    /// index into `filters`; `filters.len()` means all files
    pub filter_idx: usize,
    pub out: PathBuf,
    pub title: String,
    /// set when the user made a choice; `None` at quit = cancelled
    pub result: Option<Vec<PathBuf>>,
    /// the real stdout, when it isn't the terminal (`x=$(vfm --pick open)`)
    pub stdout: Option<std::fs::File>,
}

impl Pick {
    pub fn new(kind: &str) -> Result<Pick, String> {
        let kind = match kind {
            "open" => PickKind::Open,
            "save" => PickKind::Save,
            "savefiles" => PickKind::SaveFiles,
            _ => return Err(format!("--pick takes open, save or savefiles, not {kind}")),
        };
        Ok(Pick {
            kind,
            multiple: false,
            directory: kind == PickKind::SaveFiles,
            name: String::new(),
            filters: vec![],
            filter_idx: 0,
            out: PathBuf::new(),
            title: String::new(),
            result: None,
            stdout: None,
        })
    }

    /// `--filter "Images\n*.png\n*.jpg"`: a name, then one glob per line
    pub fn add_filter(&mut self, spec: &str) {
        let mut lines = spec.lines();
        let name = lines.next().unwrap_or("").to_string();
        let globs: Vec<String> = lines.map(str::trim).filter(|g| !g.is_empty()).map(str::to_lowercase).collect();
        if !globs.is_empty() {
            self.filters.push(Filter { name, globs });
        }
    }

    pub fn filter(&self) -> Option<&Filter> {
        self.filters.get(self.filter_idx)
    }

    /// whether a file passes the current filter (folders always do)
    pub fn shows(&self, name: &str, is_dir: bool) -> bool {
        if is_dir {
            return true;
        }
        if self.directory {
            // choosing folders: files are shown for orientation, but can't be picked
            return true;
        }
        let Some(f) = self.filter() else { return true };
        let lower = name.to_lowercase();
        f.globs.iter().any(|g| glob_match(g.as_bytes(), lower.as_bytes()))
    }

    pub fn filter_label(&self) -> String {
        match self.filter() {
            Some(f) if !f.name.is_empty() => f.name.clone(),
            Some(f) => f.globs.join(" "),
            None => "All files".into(),
        }
    }

    /// what the top bar says to do
    pub fn hint(&self) -> String {
        match self.kind {
            PickKind::Save => format!("save as “{}”: :w here · :w name · r rename · q cancel", self.name),
            PickKind::SaveFiles => "save into this folder: :w · q cancel".into(),
            PickKind::Open if self.directory && self.multiple => {
                "Space select · :w picks the selection (or this folder) · q cancel".into()
            }
            PickKind::Open if self.directory => ":w picks this folder · q cancel".into(),
            PickKind::Open if self.multiple => "Enter pick · Space select several, then :w · q cancel".into(),
            PickKind::Open => "Enter pick · q cancel".into(),
        }
    }

    /// Write the result for whoever started us: the paths one per line (empty: cancelled).
    /// Written to a temp file and renamed, so a reader never sees half of it.
    pub fn write_result(&self) -> std::io::Result<()> {
        if self.out.as_os_str().is_empty() {
            // no --pick-out: print the paths, like --choosedir's scripts would want
            use std::io::Write;
            let mut s = Vec::new();
            for p in self.result.iter().flatten() {
                use std::os::unix::ffi::OsStrExt;
                s.extend_from_slice(p.as_os_str().as_bytes());
                s.push(b'\n');
            }
            return match &self.stdout {
                Some(f) => (&*f).write_all(&s),
                None => std::io::stdout().write_all(&s),
            };
        }
        let mut s = String::new();
        for p in self.result.iter().flatten() {
            s.push_str(&p.to_string_lossy());
            s.push('\n');
        }
        let tmp = tmp_path(&self.out);
        std::fs::write(&tmp, s)?;
        std::fs::rename(&tmp, &self.out)
    }
}

pub fn tmp_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(".tmp");
    PathBuf::from(s)
}

pub fn pid_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(".pid");
    PathBuf::from(s)
}

/// Shell-style glob: `*`, `?`, `[abc]`, `[a-z]`, `[!x]`.
pub fn glob_match(pat: &[u8], s: &[u8]) -> bool {
    let (mut p, mut i) = (0, 0);
    // where to resume after the last `*`
    let mut star: Option<(usize, usize)> = None;
    while i < s.len() {
        if p < pat.len() {
            match pat[p] {
                b'*' => {
                    star = Some((p, i));
                    p += 1;
                    continue;
                }
                b'?' => {
                    p += 1;
                    i += 1;
                    continue;
                }
                b'[' => {
                    if let Some((ok, len)) = class_match(&pat[p..], s[i]) {
                        if ok {
                            p += len;
                            i += 1;
                            continue;
                        }
                    } else if s[i] == b'[' {
                        // no closing ]: a literal [
                        p += 1;
                        i += 1;
                        continue;
                    }
                }
                c if c == s[i] => {
                    p += 1;
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sp, si)) => {
                p = sp + 1;
                i = si + 1;
                star = Some((sp, si + 1));
            }
            None => return false,
        }
    }
    pat[p..].iter().all(|&c| c == b'*')
}

/// `[...]` at the start of `pat`: (does `c` match, length of the class); `None` if there is no `]`
fn class_match(pat: &[u8], c: u8) -> Option<(bool, usize)> {
    let mut j = 1;
    let neg = matches!(pat.get(1), Some(b'!' | b'^'));
    if neg {
        j += 1;
    }
    let mut hit = false;
    let mut first = true;
    while j < pat.len() {
        if pat[j] == b']' && !first {
            return Some((hit != neg, j + 1));
        }
        first = false;
        if j + 2 < pat.len() && pat[j + 1] == b'-' && pat[j + 2] != b']' {
            if pat[j] <= c && c <= pat[j + 2] {
                hit = true;
            }
            j += 3;
        } else {
            if pat[j] == c {
                hit = true;
            }
            j += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        let m = |p: &str, s: &str| glob_match(p.as_bytes(), s.as_bytes());
        assert!(m("*.png", "a.png"));
        assert!(m("*.png", ".png"));
        assert!(!m("*.png", "a.png.txt"));
        assert!(m("*.tar.*", "x.tar.gz"));
        assert!(m("readme*", "readme"));
        assert!(m("?.c", "a.c"));
        assert!(!m("?.c", "ab.c"));
        assert!(m("*.[ch]", "x.h"));
        assert!(!m("*.[!ch]", "x.h"));
        assert!(m("[a-c]*", "beta"));
        assert!(m("a[", "a["));
        assert!(m("*", ""));
        assert!(m("*a*b*", "xxaxxbxx"));
    }

    #[test]
    fn filters() {
        let mut p = Pick::new("open").unwrap();
        p.add_filter("Images\n*.PNG\n*.jpg");
        p.add_filter("nothing");
        assert_eq!(p.filters.len(), 1);
        assert!(p.shows("Photo.png", false));
        assert!(p.shows("dir", true));
        assert!(!p.shows("notes.txt", false));
        p.filter_idx = 1;
        assert!(p.shows("notes.txt", false));
        assert_eq!(p.filter_label(), "All files");
    }
}
