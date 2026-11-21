//! `//`: fuzzy-find files and folders anywhere below the current folder.
//! A background thread walks the tree (shallow first) and streams entries in;
//! every keystroke re-scores what has arrived so far. Folders named in
//! `findignore` and cache folders (with a CACHEDIR.TAG) are not searched.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

use crate::files::{self, Entry};

/// Stop walking after this many entries.
pub const MAX_WALK: usize = 300_000;
/// Show at most this many matches.
pub const MAX_RESULTS: usize = 2_000;

pub struct Find {
    pub query: String,
    pub root: PathBuf,
    /// every entry found; `name` is the path relative to `root`
    all: Vec<Entry>,
    /// lowercased `name`s, for case-insensitive matching
    lower: Vec<String>,
    rx: Receiver<Vec<Entry>>,
    cancel: Arc<AtomicBool>,
    pub done: bool,
    /// matches before truncating to MAX_RESULTS
    pub matches: usize,
}

impl Drop for Find {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Find {
    pub fn start(root: PathBuf, query: String, hidden: bool, ignore: Vec<String>) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let r = root.clone();
        thread::spawn(move || walk(&r, hidden, &ignore, &stop, |batch| tx.send(batch).is_ok()));
        Find { query, root, all: vec![], lower: vec![], rx, cancel, done: false, matches: 0 }
    }

    pub fn searched(&self) -> usize {
        self.all.len()
    }

    pub fn truncated(&self) -> bool {
        self.done && self.all.len() >= MAX_WALK
    }

    /// Take in what the walker found since last time; true if anything arrived.
    pub fn poll(&mut self) -> bool {
        let mut got = false;
        loop {
            match self.rx.try_recv() {
                Ok(batch) => {
                    self.lower.extend(batch.iter().map(|e| e.name.to_lowercase()));
                    self.all.extend(batch);
                    got = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    got |= !self.done;
                    self.done = true;
                    break;
                }
            }
        }
        got
    }

    /// Forget entries that no longer exist (after a delete or move).
    pub fn prune(&mut self, gone: &[PathBuf]) {
        if gone.is_empty() {
            return;
        }
        let keep: Vec<bool> = self.all.iter().map(|e| !gone.contains(&e.path)).collect();
        let mut i = 0;
        self.all.retain(|_| (keep[i], i += 1).0);
        let mut i = 0;
        self.lower.retain(|_| (keep[i], i += 1).0);
    }

    /// Put a renamed entry in place of the old one.
    pub fn replace(&mut self, old: &Path, new: Entry) {
        if let Some(i) = self.all.iter().position(|e| e.path == old) {
            self.lower[i] = new.name.to_lowercase();
            self.all[i] = new;
        }
    }

    /// The best matches for the query, best first.
    pub fn results(&mut self) -> Vec<Entry> {
        let q = self.query.trim();
        if q.is_empty() {
            self.matches = self.all.len();
            return self.all.iter().take(MAX_RESULTS).cloned().collect();
        }
        // smartcase: an uppercase letter makes the search case-sensitive
        let smart = q.chars().any(char::is_uppercase);
        let terms: Vec<&str> = q.split_whitespace().collect();
        let names: &[String] = if smart { &[] } else { &self.lower };
        let mut scored: Vec<(i64, usize)> = self
            .all
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let cand = if smart { e.name.as_str() } else { names[i].as_str() };
                score(cand, &terms).map(|s| (s, i))
            })
            .collect();
        self.matches = scored.len();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0).then_with(|| files::natural_cmp(&self.all[a.1].name, &self.all[b.1].name))
        });
        scored.truncate(MAX_RESULTS);
        scored.into_iter().map(|(_, i)| self.all[i].clone()).collect()
    }
}

/// Breadth-first, so results near the top of the tree arrive first. Symlinked
/// folders are listed but not entered (no loops).
fn walk(root: &Path, hidden: bool, ignore: &[String], stop: &AtomicBool, mut send: impl FnMut(Vec<Entry>) -> bool) {
    let mut queue = VecDeque::from([root.to_path_buf()]);
    let mut batch = Vec::with_capacity(1024);
    let mut count = 0;
    while let Some(dir) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for de in rd.flatten() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let name = de.file_name();
            let name = name.to_string_lossy();
            if (!hidden && name.starts_with('.')) || ignore.iter().any(|i| *i == name) {
                continue;
            }
            let Some(mut e) = Entry::from_path(de.path()) else { continue };
            // build caches (cargo's target/, etc.) mark themselves with CACHEDIR.TAG:
            // list the folder, but don't fill the results with what is inside
            if e.is_dir && !e.is_link && !e.path.join("CACHEDIR.TAG").exists() {
                queue.push_back(e.path.clone());
            }
            e.name = e.path.strip_prefix(root).unwrap_or(&e.path).to_string_lossy().into_owned();
            batch.push(e);
            count += 1;
            if batch.len() >= 1024 && !send(std::mem::take(&mut batch)) {
                return;
            }
            if count >= MAX_WALK {
                send(batch);
                return;
            }
        }
    }
    send(batch);
}

/// Every term must match; shorter, shallower paths win ties.
pub fn score(cand: &str, terms: &[&str]) -> Option<i64> {
    let mut total = 0;
    for t in terms {
        total += term_score(cand, t)?;
    }
    let depth = cand.matches('/').count() as i64;
    Some(total - depth * 3 - cand.len() as i64 / 8)
}

fn term_score(cand: &str, term: &str) -> Option<i64> {
    let base = cand.rfind('/').map(|i| i + 1).unwrap_or(0);
    // a match inside the file's own name beats one spread over the folders
    if let Some(s) = fuzzy(&cand[base..], term) {
        return Some(s + 40);
    }
    fuzzy(cand, term)
}

fn is_boundary(prev: Option<char>) -> bool {
    prev.is_none_or(|p| matches!(p, '/' | '_' | '-' | '.' | ' '))
}

/// Characters of `term` in order; bonus for runs and for starting a word.
fn fuzzy(s: &str, term: &str) -> Option<i64> {
    // a plain substring is the best kind of match
    let substring = s.find(term).map(|pos| {
        let prev = s[..pos].chars().next_back();
        // starting the whole name ("opsec" in "opsec.txt") beats starting a later word
        term.chars().count() as i64 * 22
            + if pos == 0 { 40 } else if is_boundary(prev) { 25 } else { 0 }
    });
    if substring.is_some() {
        return substring;
    }
    let mut q = term.chars().peekable();
    let mut score = 0i64;
    let mut prev = None;
    let mut last: Option<usize> = None;
    for (i, c) in s.chars().enumerate() {
        let Some(&qc) = q.peek() else { break };
        if c == qc {
            score += 10;
            if is_boundary(prev) {
                score += 15;
            }
            match last {
                Some(l) if l + 1 == i => score += 12,
                Some(l) => score -= ((i - l - 1) as i64).min(5),
                None => {}
            }
            last = Some(i);
            q.next();
        }
        prev = Some(c);
    }
    q.peek().is_none().then_some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank<'a>(cands: &[&'a str], q: &str) -> Vec<&'a str> {
        let terms: Vec<&str> = q.split_whitespace().collect();
        let mut v: Vec<(i64, &str)> = cands.iter().filter_map(|c| score(c, &terms).map(|s| (s, *c))).collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v.into_iter().map(|x| x.1).collect()
    }

    #[test]
    fn fuzzy_ranking() {
        let c = ["src/app.rs", "assets/apple/pie.txt", "docs/a/p/p.md", "notes.txt"];
        let r = rank(&c, "app");
        assert_eq!(r[0], "src/app.rs");
        assert!(!r.contains(&"notes.txt"));
        assert_eq!(rank(&c, "srcapp"), ["src/app.rs"]);
        assert_eq!(rank(&c, "pie txt"), ["assets/apple/pie.txt"]);
        assert!(rank(&c, "zzz").is_empty());
        // a name that starts with the query beats one with it in the middle, even if deeper
        assert_eq!(rank(&["top-opsec.md", "Downloads/stuff/opsec.txt"], "opsec")[0], "Downloads/stuff/opsec.txt");
        // shallower wins between equal names
        assert_eq!(rank(&["a/b/c/readme.md", "readme.md"], "readme")[0], "readme.md");
    }

    #[test]
    fn walks_tree() {
        let base = std::env::temp_dir().join(format!("vfm-find-{}", std::process::id()));
        std::fs::create_dir_all(base.join("a/b/node_modules/x")).unwrap();
        std::fs::create_dir_all(base.join(".hid")).unwrap();
        std::fs::create_dir_all(base.join("a/cache")).unwrap();
        std::fs::write(base.join("a/cache/CACHEDIR.TAG"), "").unwrap();
        std::fs::write(base.join("a/b/deep.txt"), "").unwrap();
        let mut f = Find::start(base.clone(), "deep".into(), false, vec!["node_modules".into()]);
        while !f.done {
            f.poll();
            std::thread::yield_now();
        }
        let mut names: Vec<String> = f.all.iter().map(|e| e.name.clone()).collect();
        // shallow first; order within a folder is whatever read_dir gives
        assert_eq!(names[0], "a");
        assert_eq!(names[3], "a/b/deep.txt");
        names.sort();
        assert_eq!(names, ["a", "a/b", "a/b/deep.txt", "a/cache"]);
        assert_eq!(f.results()[0].name, "a/b/deep.txt");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
