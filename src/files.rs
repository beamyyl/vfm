//! Directory listings, sorting, previews and the background file jobs
//! (copy, move, delete) that `p` and `D` start.

use std::{
    cmp::Ordering,
    ffi::OsStr,
    fs, io,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::mpsc::Sender,
    thread,
};

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    /// a directory, or a symlink to one
    pub is_dir: bool,
    pub is_link: bool,
    /// a symlink whose target is missing
    pub broken: bool,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
}

impl Entry {
    pub fn from_path(path: PathBuf) -> Option<Entry> {
        let lmeta = fs::symlink_metadata(&path).ok()?;
        let is_link = lmeta.file_type().is_symlink();
        let (meta, broken) = if is_link {
            match fs::metadata(&path) {
                Ok(m) => (m, false),
                Err(_) => (lmeta, true),
            }
        } else {
            (lmeta, false)
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Some(Entry {
            name,
            is_dir: meta.is_dir(),
            is_link,
            broken,
            size: meta.len(),
            mtime: meta.mtime(),
            mode: meta.mode(),
            path,
        })
    }

    pub fn is_exec(&self) -> bool {
        !self.is_dir && self.mode & 0o111 != 0
    }

    pub fn hidden(&self) -> bool {
        self.name.rsplit('/').next().is_some_and(|b| b.starts_with('.'))
    }

    pub fn ext(&self) -> &str {
        if self.is_dir {
            return "";
        }
        // find results are named by relative path: look at the last part
        let base = self.name.rsplit('/').next().unwrap_or(&self.name);
        match base.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => ext,
            _ => "",
        }
    }
}

pub fn list_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    Ok(fs::read_dir(dir)?
        .filter_map(|de| de.ok())
        .filter_map(|de| Entry::from_path(de.path()))
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Name,
    Time,
    Size,
    Ext,
}

impl Sort {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "name" | "natural" => Self::Name,
            "time" | "mtime" | "date" => Self::Time,
            "size" => Self::Size,
            "ext" | "extension" | "type" => Self::Ext,
            _ => return None,
        })
    }

    pub fn next(self) -> Self {
        match self {
            Self::Name => Self::Time,
            Self::Time => Self::Size,
            Self::Size => Self::Ext,
            Self::Ext => Self::Name,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Time => "time",
            Self::Size => "size",
            Self::Ext => "ext",
        }
    }
}

/// Name comparison that orders numbers by value (`file2` before `file10`)
/// and ignores case.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = a.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    a.next();
                }
                let mut nb = String::new();
                while let Some(c) = b.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    b.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                a.next();
                b.next();
            }
        }
    }
}

pub fn sort(v: &mut [Entry], by: Sort, rev: bool, dirs_first: bool) {
    v.sort_by(|a, b| {
        let o = match by {
            Sort::Name => natural_cmp(&a.name, &b.name),
            Sort::Time => b.mtime.cmp(&a.mtime),
            Sort::Size => b.size.cmp(&a.size),
            Sort::Ext => natural_cmp(a.ext(), b.ext()).then_with(|| natural_cmp(&a.name, &b.name)),
        }
        .then_with(|| a.name.cmp(&b.name));
        let o = if rev { o.reverse() } else { o };
        if dirs_first { b.is_dir.cmp(&a.is_dir).then(o) } else { o }
    });
}

/// "Permission denied" instead of "Permission denied (os error 13)".
pub fn err_str(e: &io::Error) -> String {
    let s = e.to_string();
    s.split(" (os error").next().unwrap_or(&s).to_string()
}

/// Resolve `.` and `..` without following symlinks, so `~/link/..` is `~`.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from("/") } else { out }
}

pub fn expand_tilde(s: &str) -> String {
    if s == "~" || s.starts_with("~/") {
        if let Some(h) = dirs::home_dir() {
            return format!("{}{}", h.display(), &s[1..]);
        }
    }
    s.to_string()
}

pub enum Preview {
    None,
    Dir { entries: Vec<Entry>, total: usize },
    Text(Vec<String>),
    Info(Vec<String>),
    Error(String),
}

pub const PREVIEW_LINES: usize = 300;

pub fn preview_file(path: &Path, size: u64) -> Preview {
    let mut buf = Vec::with_capacity(size.min(64 * 1024) as usize);
    match fs::File::open(path).and_then(|f| f.take(64 * 1024).read_to_end(&mut buf)) {
        Err(e) => Preview::Error(err_str(&e)),
        Ok(0) => Preview::Info(vec!["empty file".into()]),
        Ok(_) if buf.contains(&0) => {
            let kind = match buf.get(..4) {
                Some([0x7f, b'E', b'L', b'F']) => "ELF executable",
                Some([0x89, b'P', b'N', b'G']) => "PNG image",
                Some([0xff, 0xd8, 0xff, _]) => "JPEG image",
                Some([b'P', b'K', 3, 4]) => "zip archive",
                Some([b'%', b'P', b'D', b'F']) => "PDF document",
                Some([0x1f, 0x8b, _, _]) => "gzip archive",
                _ if buf.get(4..8) == Some(b"ftyp") => "MP4/MOV video",
                Some([0x1a, 0x45, 0xdf, 0xa3]) => "Matroska/WebM video",
                _ => "binary file",
            };
            Preview::Info(vec![kind.into(), String::new(), human_bytes(size)])
        }
        Ok(_) => Preview::Text(
            String::from_utf8_lossy(&buf)
                .lines()
                .take(PREVIEW_LINES)
                .map(|l| l.replace('\t', "    ").chars().filter(|c| !c.is_control()).collect())
                .collect(),
        ),
    }
}

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n}B")
    } else if v < 10.0 {
        format!("{v:.1}{}", UNITS[u])
    } else {
        format!("{v:.0}{}", UNITS[u])
    }
}

pub fn perms(e: &Entry) -> String {
    let kind = if e.is_link {
        'l'
    } else if e.is_dir {
        'd'
    } else {
        '-'
    };
    let mut s = String::from(kind);
    for shift in [6, 3, 0] {
        let bits = (e.mode >> shift) & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

fn local_tm(t: i64) -> libc::tm {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let tt = t as libc::time_t;
    unsafe { libc::localtime_r(&tt, &mut tm) };
    tm
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `ls -l` style: "Nov 20 23:24" for the last six months, "Nov 20  2025" before that.
pub fn short_time(t: i64, now: i64) -> String {
    let tm = local_tm(t);
    let mon = MONTHS[tm.tm_mon.clamp(0, 11) as usize];
    if (now - t).abs() < 182 * 86400 {
        format!("{mon} {:>2} {:02}:{:02}", tm.tm_mday, tm.tm_hour, tm.tm_min)
    } else {
        format!("{mon} {:>2}  {}", tm.tm_mday, tm.tm_year + 1900)
    }
}

pub fn full_time(t: i64) -> String {
    let tm = local_tm(t);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

// ---------------------------------------------------------------- jobs

pub enum Job {
    Copy(Vec<PathBuf>, PathBuf),
    Move(Vec<PathBuf>, PathBuf),
    Delete(Vec<PathBuf>),
    /// undo of a move: (where it is now, where it goes back to)
    MoveBack(Vec<(PathBuf, PathBuf)>),
    /// undo of a copy: delete the copies
    RemoveCopies(Vec<PathBuf>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Copy,
    Move,
    Delete,
    Undo,
}

pub enum JobMsg {
    Progress(String),
    Done {
        kind: JobKind,
        summary: String,
        errors: Vec<String>,
        /// name of the last item created in the destination, to put the cursor on
        last: Option<String>,
        /// (source, where it ended up) for every item that worked
        pairs: Vec<(PathBuf, PathBuf)>,
    },
}

pub fn spawn(job: Job, tx: Sender<JobMsg>) {
    thread::spawn(move || {
        let msg = run(job, &tx);
        let _ = tx.send(msg);
    });
}

fn run(job: Job, tx: &Sender<JobMsg>) -> JobMsg {
    let (kind, verb, done_verb) = match &job {
        Job::Copy(..) => (JobKind::Copy, "copying", "copied"),
        Job::Move(..) => (JobKind::Move, "moving", "moved"),
        Job::Delete(_) => (JobKind::Delete, "deleting", "deleted"),
        Job::MoveBack(_) => (JobKind::Undo, "undoing", "undo: moved back"),
        Job::RemoveCopies(_) => (JobKind::Undo, "undoing", "undo: removed copy"),
    };
    let items: Vec<(PathBuf, Option<PathBuf>)> = match &job {
        Job::Copy(v, _) | Job::Move(v, _) | Job::Delete(v) | Job::RemoveCopies(v) => {
            v.iter().map(|p| (p.clone(), None)).collect()
        }
        Job::MoveBack(v) => v.iter().map(|(a, b)| (a.clone(), Some(b.clone()))).collect(),
    };
    let total = items.len();
    let mut errors = vec![];
    let mut pairs = vec![];
    let mut last = None;
    for (i, (src, to)) in items.iter().enumerate() {
        let _ = tx.send(JobMsg::Progress(format!("{verb} {}/{total}", i + 1)));
        let name = src.file_name().unwrap_or(OsStr::new("?"));
        let res = match (&job, to) {
            (Job::Copy(_, dir), _) => copy_into(src, dir),
            (Job::Move(_, dir), _) => move_into(src, dir),
            (Job::MoveBack(_), Some(to)) => move_path(src, to).map(|_| Some(to.clone())),
            _ => delete(src).map(|_| None),
        };
        match res {
            Ok(dest) => {
                if let Some(d) = dest {
                    last = d.file_name().map(|n| n.to_string_lossy().into_owned());
                    pairs.push((src.clone(), d));
                } else {
                    pairs.push((src.clone(), src.clone()));
                }
            }
            Err(e) => errors.push(format!("{}: {e}", name.to_string_lossy())),
        }
    }
    let ok = pairs.len();
    let summary = match (ok, &items[..]) {
        (1, [(p, _)]) => format!("{done_verb} '{}'", p.file_name().unwrap_or_default().to_string_lossy()),
        _ if matches!(job, Job::RemoveCopies(_)) => format!("undo: removed {ok} copies"),
        _ => format!("{done_verb} {ok} items"),
    };
    JobMsg::Done { kind, summary, errors, last, pairs }
}

/// `dir/name`, or `dir/name_1.ext`, `dir/name_2.ext`... if that is taken.
pub fn unique_dest(dir: &Path, name: &OsStr) -> PathBuf {
    let p = dir.join(name);
    if p.symlink_metadata().is_err() {
        return p;
    }
    let s = name.to_string_lossy();
    let (stem, ext) = match s.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (s.to_string(), String::new()),
    };
    (1..)
        .map(|i| dir.join(format!("{stem}_{i}{ext}")))
        .find(|c| c.symlink_metadata().is_err())
        .unwrap()
}

fn check_not_inside(src: &Path, dir: &Path) -> Result<(), String> {
    let real_src = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    let real_dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let src_is_dir = fs::symlink_metadata(src).map(|m| m.is_dir()).unwrap_or(false);
    if src_is_dir && real_dir.starts_with(&real_src) {
        return Err("can't put a folder inside itself".into());
    }
    Ok(())
}

fn copy_into(src: &Path, dir: &Path) -> Result<Option<PathBuf>, String> {
    check_not_inside(src, dir)?;
    let dest = unique_dest(dir, src.file_name().ok_or("no file name")?);
    copy_recursive(src, &dest).map_err(|e| err_str(&e))?;
    Ok(Some(dest))
}

fn move_into(src: &Path, dir: &Path) -> Result<Option<PathBuf>, String> {
    if src.parent() == Some(dir) {
        return Err("already here".into());
    }
    check_not_inside(src, dir)?;
    let dest = unique_dest(dir, src.file_name().ok_or("no file name")?);
    move_path(src, &dest)?;
    Ok(Some(dest))
}

/// Move `src` to exactly `dest`, which must not exist yet.
pub fn move_path(src: &Path, dest: &Path) -> Result<(), String> {
    if src.symlink_metadata().is_err() {
        return Err("it is gone".into());
    }
    if dest.symlink_metadata().is_ok() {
        return Err(format!("{} is in the way", dest.display()));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| err_str(&e))?;
    }
    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        // another filesystem: copy, then remove the original
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            copy_recursive(src, dest).map_err(|e| err_str(&e))?;
            delete(src)
        }
        Err(e) => Err(err_str(&e)),
    }
}

/// True if `p` holds nothing but empty folders and, at most, the empty file `made`:
/// the state `a` / `:mkdir` / `:touch` left it in.
pub fn untouched(p: &Path, made: Option<&Path>) -> bool {
    let Ok(m) = fs::symlink_metadata(p) else { return true };
    if m.is_dir() {
        fs::read_dir(p).is_ok_and(|rd| rd.flatten().all(|e| untouched(&e.path(), made)))
    } else {
        Some(p) == made && m.len() == 0
    }
}

pub fn copy_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(src)?;
    let ft = m.file_type();
    if ft.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(src)?, dst)
    } else if ft.is_dir() {
        fs::create_dir(dst)?;
        for e in fs::read_dir(src)? {
            let e = e?;
            copy_recursive(&e.path(), &dst.join(e.file_name()))?;
        }
        // after the contents, in case the folder is read-only
        fs::set_permissions(dst, m.permissions())
    } else {
        fs::copy(src, dst).map(|_| ())
    }
}

fn delete(p: &Path) -> Result<(), String> {
    let m = fs::symlink_metadata(p).map_err(|e| err_str(&e))?;
    if m.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) }.map_err(|e| err_str(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural() {
        let mut v = vec!["file10", "File2", "file1", "a", "file02b"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["a", "file1", "File2", "file02b", "file10"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(human_bytes(512), "512B");
        assert_eq!(human_bytes(1536), "1.5K");
        assert_eq!(human_bytes(50 * 1024 * 1024), "50M");
    }

    #[test]
    fn normalizes() {
        assert_eq!(normalize(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(normalize(Path::new("/..")), PathBuf::from("/"));
    }

    #[test]
    fn copy_move_delete() {
        let base = std::env::temp_dir().join(format!("vfm-test-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("sub/x.txt"), "hi").unwrap();
        fs::write(a.join("y.txt"), "yo").unwrap();

        assert!(copy_into(&a, &a.join("sub")).is_err(), "copy into itself");
        let d = copy_into(&a.join("sub"), &b).unwrap().unwrap();
        assert_eq!(fs::read_to_string(d.join("x.txt")).unwrap(), "hi");
        let d2 = copy_into(&a.join("y.txt"), &b).unwrap().unwrap();
        let d3 = copy_into(&a.join("y.txt"), &b).unwrap().unwrap();
        assert_eq!(d2, b.join("y.txt"));
        assert_eq!(d3, b.join("y_1.txt"));

        let m = move_into(&a.join("sub"), &b).unwrap().unwrap();
        assert_eq!(m, b.join("sub_1"));
        assert!(!a.join("sub").exists());
        assert!(move_into(&b.join("y.txt"), &b).is_err());

        // undo helpers
        assert!(move_path(&b.join("sub_1"), &a.join("sub")).is_ok());
        assert!(a.join("sub/x.txt").exists());
        assert!(move_path(&b.join("y.txt"), &a.join("y.txt")).is_err(), "target in the way");
        assert!(move_path(&b.join("nope"), &a.join("nope")).is_err(), "source gone");
        fs::create_dir_all(base.join("new/deeper")).unwrap();
        assert!(untouched(&base.join("new"), None));
        fs::write(base.join("new/deeper/f"), "").unwrap();
        assert!(untouched(&base.join("new"), Some(&base.join("new/deeper/f"))));
        assert!(!untouched(&base.join("new"), None), "someone else's file");
        fs::write(base.join("new/deeper/f"), "data").unwrap();
        assert!(!untouched(&base.join("new"), Some(&base.join("new/deeper/f"))), "file has content");

        delete(&base).unwrap();
        assert!(!base.exists());
    }
}
