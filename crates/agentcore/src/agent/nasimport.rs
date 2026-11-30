//! The pool's data the NAS held, brought into the lead's store once and then deleted from the NAS
//! (task #1600; the store: crate::agent::poolstore, docs/storage.md, The pool's store). Run by the
//! lead's agent from its start, on a thread of its own (`spawn`), until a run finds nothing left on
//! the NAS; what each run did kept in the coordinator's folder (`RECORD`).
//!
//! What it takes, under the project folder (each the only reader of its path now):
//!
//! - `state/coord/history-archive/<day>.tar` (members `<day>/<member>.jsonl`): each line into the
//!   history's day file, `coord/history/<day>.jsonl`;
//! - `state/coord/forecasts-archive/<YYYY-MM>.tar` (members `<day>.jsonl.zst`) and
//!   `state/coord/forecasts/<day>.jsonl.zst`: their frames into `coord/forecasts/<day>.jsonl.zst`;
//! - `state/coord/forecast-inputs/<day>.jsonl.zst`: their frames into
//!   `coord/forecast-inputs/<day>.jsonl.zst`;
//! - `state/build/term/<E>/forecast-input.json` (each term's last input, to 31 Oct 2026): a frame
//!   of its own each (crate::agent::fcinputs::frame), into the inputs' day of its time;
//! - `state/live-archive/<host>/<day>.bin.zst`: each Mac's day as it is, into `live/<host>/`; the
//!   same bytes under two hosts' names for a day (a Mac's name changing in its first days) are
//!   one Mac's day named twice, kept under the host with the most days (`same_as`).
//!
//! How (each source read once a run, whole, in one read under nasread's big deadline: a slow NAS
//! fails the run, which is tried again an hour on):
//!
//! - **Merged, never doubled:** a line (a frame's lines) already in its day's file isn't written
//!   again; the rest appended in one write (as the lead's own appends are: poolstore::append_lines, append),
//!   synced to the disk. So a run again, or one resumed after a stop, writes nothing twice.
//! - **Verified:** the day's file read back after the write, every line of the source found in it
//!   (a live day: its bytes the same, SHA-256), and the counts kept: the source's size, SHA-256 and
//!   items (`Source`).
//! - **Deleted only after:** only when every source the run listed was verified, each file is
//!   removed by its name (no listing again, no stat: the run's listing names them), then their
//!   folders (an rmdir: one something landed in since stays, and the next run takes it). One
//!   failure keeps every NAS copy.
//! - **Resumed:** a run stopped anywhere leaves the NAS's copies of what it hadn't removed, and the
//!   next run takes them again from the start (merging adds nothing for what's there). Once a run
//!   finds none of the folders left, the record says `done` and no run follows.

use super::{fcarchive, fcinputs, nasread, poolstore};
use crate::pool::journal;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use store::nasfs::{NasPath, NasRoot};

/// The record of the last run, in the coordinator's folder.
pub const RECORD: &str = "nas-import.json";

/// The NAS's folders taken (under the project folder).
pub const HISTORY_TARS: &str = "state/coord/history-archive";
pub const FORECAST_TARS: &str = "state/coord/forecasts-archive";
pub const FORECASTS: &str = "state/coord/forecasts";
pub const INPUTS: &str = "state/coord/forecast-inputs";
pub const TERMS: &str = "state/build/term";
pub const TERM_FILE: &str = "forecast-input.json";
pub const LIVE: &str = "state/live-archive";

/// How long after a run that didn't finish (the NAS away or slow, a source not verified) the next
/// is tried.
const AGAIN: Duration = Duration::from_secs(3600);

/// A source as verified: its size, its SHA-256 (hex), its items (distinct lines; a live day: 1),
/// for a live day the same as another host's, that host's path (`same_as`), and its frames that
/// didn't decode (`skipped`: damaged where it was, nothing of them to bring; said in the log). A
/// term's folder without its file: verified with nothing in it (0 bytes, no SHA-256).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub bytes: u64,
    pub sha256: String,
    pub items: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_as: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// What a run did (`RECORD`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Record {
    /// Every folder gone from the NAS: no run follows.
    pub done: bool,
    /// When the run ended (unix s); with `dry_run`, it deleted nothing.
    pub at: u64,
    #[serde(default)]
    pub dry_run: bool,
    /// Each source verified (its path under the project folder).
    pub verified: BTreeMap<String, Source>,
    /// Each source not verified, and why.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub failed: BTreeMap<String, String>,
    /// The NAS's files and folders removed, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// Removals that failed, and why (kept: the next run takes them).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kept: BTreeMap<String, String>,
}

impl Record {
    /// The record in the coordinator's folder `coord` (none: a default one).
    pub fn read(coord: &Path) -> Record {
        std::fs::read(coord.join(RECORD)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Its counts by kind of source (the folder it was in): sources, items, bytes.
    pub fn counts(&self) -> BTreeMap<&'static str, (u64, u64, u64)> {
        let mut out: BTreeMap<&'static str, (u64, u64, u64)> = BTreeMap::new();
        for (rel, s) in &self.verified {
            let c = out.entry(kind_name(rel)).or_default();
            *c = (c.0 + 1, c.1 + s.items, c.2 + s.bytes);
        }
        out
    }
}

fn kind_name(rel: &str) -> &'static str {
    [HISTORY_TARS, FORECAST_TARS, FORECASTS, INPUTS, TERMS, LIVE]
        .into_iter()
        .find(|k| rel.starts_with(&format!("{k}/")))
        .unwrap_or("other")
}

/// What a run acts through: a NAS removal (a file, or a folder: true), a look between each
/// source's write and its check (a test's, to spoil a write), the memory brake looked at before
/// each source (why it's on; None: off), and whether this process leads with its duties on,
/// looked at as the run starts and again just before its removals.
pub struct Ways<'a> {
    pub remove: &'a dyn Fn(&NasPath, bool) -> io::Result<()>,
    pub after_write: &'a dyn Fn(&Path),
    pub brake: &'a dyn Fn() -> Option<String>,
    pub leads: &'a dyn Fn() -> bool,
}

/// A NAS removal under nasread's deadline.
pub fn nas_remove(p: &NasPath, dir: bool) -> io::Result<()> {
    let q = p.clone();
    nasread::with(p, move || if dir { q.remove_dir() } else { q.remove_file() })
}

fn no_look(_: &Path) {}

/// The memory brake as a run looks at it: the brake's first test (crate::agent::memguard's
/// `pressure_brake`) on the kernel's pressure, read on the run's own thread.
pub fn pressure_brake() -> Option<String> {
    super::memguard::pressure_brake(jobrt::sys::memory_pressure()?)
}

fn always() -> bool {
    true
}

/// The ways of a real run, leading as `leads` says.
pub fn ways(leads: &dyn Fn() -> bool) -> Ways<'_> {
    Ways { remove: &nas_remove, after_write: &no_look, brake: &pressure_brake, leads }
}

/// What a source is.
#[derive(Clone, Debug)]
enum Kind {
    /// A day's tar of the history.
    HistoryTar(String),
    /// A month's tar of the forecasts.
    ForecastTar,
    /// A day's file of the forecasts, or of their inputs.
    Forecasts(String),
    Inputs(String),
    /// A term's last input.
    Term(u64),
    /// A Mac's live day.
    Live(String, String),
}

struct Src {
    rel: String,
    kind: Kind,
}

/// What the NAS holds: the sources, and the folders they leave (deepest first).
struct Listed {
    sources: Vec<Src>,
    folders: Vec<String>,
}

/// The names in folder `rel` under `root`, sorted, temporary files left out; None: no such folder.
fn names(root: &NasRoot, rel: &str) -> io::Result<Option<Vec<String>>> {
    let p = root.join(rel);
    let q = p.clone();
    match nasread::with(&p, move || q.read_dir()) {
        Ok(v) => {
            let mut n: Vec<String> =
                v.into_iter().map(|e| e.name).filter(|n| !store::whole::is_tmp(Path::new(n))).collect();
            n.sort();
            Ok(Some(n))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether the project's `state/` lists now: a NotFound below it is then the file's, not a mount
/// gone (an empty mount point).
fn state_lists(root: &NasRoot) -> bool {
    matches!(names(root, "state"), Ok(Some(_)))
}

/// Lists the sources under `root`: a listing a folder (a host's live folder its own), never one a
/// term's folder (its one file named).
fn list(root: &NasRoot) -> io::Result<Listed> {
    let names = |rel: &str| names(root, rel);
    // (The project's `state/` listed first: a folder below it missing is gone only when `state/`
    // is there to say so; a root that isn't the project's, or a mount gone, is an error.)
    if names("state")?.is_none() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no state/ in the project's folder"));
    }
    let mut l = Listed { sources: Vec::new(), folders: Vec::new() };
    let mut tops = Vec::new();
    if let Some(v) = names(HISTORY_TARS)? {
        for n in v {
            if let Some(day) = n.strip_suffix(".tar").filter(|d| journal::is_day(d)) {
                l.sources.push(Src { rel: format!("{HISTORY_TARS}/{n}"), kind: Kind::HistoryTar(day.to_string()) });
            }
        }
        tops.push(HISTORY_TARS);
    }
    if let Some(v) = names(FORECAST_TARS)? {
        for n in v.into_iter().filter(|n| n.ends_with(".tar")) {
            l.sources.push(Src { rel: format!("{FORECAST_TARS}/{n}"), kind: Kind::ForecastTar });
        }
        tops.push(FORECAST_TARS);
    }
    for (dir, inputs) in [(FORECASTS, false), (INPUTS, true)] {
        if let Some(v) = names(dir)? {
            for n in v {
                let Some(day) = n.strip_suffix(poolstore::JSONL_ZST).filter(|d| journal::is_day(d)) else { continue };
                let kind = if inputs { Kind::Inputs(day.to_string()) } else { Kind::Forecasts(day.to_string()) };
                l.sources.push(Src { rel: format!("{dir}/{n}"), kind });
            }
            tops.push(dir);
        }
    }
    if let Some(v) = names(TERMS)? {
        for n in v {
            let Ok(term) = n.parse::<u64>() else { continue };
            l.sources.push(Src { rel: format!("{TERMS}/{n}/{TERM_FILE}"), kind: Kind::Term(term) });
            l.folders.push(format!("{TERMS}/{n}"));
        }
        tops.push(TERMS);
    }
    if let Some(hosts) = names(LIVE)? {
        for h in hosts {
            for n in names(&format!("{LIVE}/{h}"))?.unwrap_or_default() {
                if let Some(day) = n.strip_suffix(poolstore::BIN_ZST).filter(|d| journal::is_day(d)) {
                    l.sources
                        .push(Src { rel: format!("{LIVE}/{h}/{n}"), kind: Kind::Live(h.clone(), day.to_string()) });
                }
            }
            l.folders.push(format!("{LIVE}/{h}"));
        }
        tops.push(LIVE);
    }
    l.folders.extend(tops.into_iter().map(str::to_string));
    Ok(l)
}

/// A line's key (its bytes' 128-bit hash).
fn key(l: &[u8]) -> u128 {
    xxhash_rust::xxh3::xxh3_128(l)
}

/// The keys of the lines of a history's day file at `p` (none there: none).
fn line_keys(p: &Path) -> io::Result<HashSet<u128>> {
    match std::fs::read(p) {
        Ok(b) => Ok(b.split(|c| *c == b'\n').filter(|l| !l.is_empty()).map(key).collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(HashSet::new()),
        Err(e) => Err(e),
    }
}

/// The keys of the lines of a framed day file at `p` (the forecasts', their inputs': zstd frames
/// of lines; a frame that doesn't read is skipped, said).
fn frame_keys(p: &Path) -> io::Result<HashSet<u128>> {
    let b = match std::fs::read(p) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(e) => return Err(e),
    };
    let mut out = HashSet::new();
    fcarchive::frames_with(&b, &p.display().to_string(), frame_line_keys, |_, ks| out.extend(ks));
    Ok(out)
}

/// The keys of a frame's lines (as `fcarchive::lines` gives them), decoded as a stream: held a line
/// at a time, never the frame whole.
fn frame_line_keys(frame: &[u8]) -> io::Result<Vec<u128>> {
    use std::io::BufRead;
    let mut d = zstd::stream::read::Decoder::new(frame)?.single_frame();
    d.window_log_max(fcarchive::WINDOW_LOG)?;
    let mut r = std::io::BufReader::with_capacity(1 << 20, d);
    let (mut out, mut l) = (Vec::new(), Vec::new());
    loop {
        l.clear();
        if r.read_until(b'\n', &mut l)? == 0 {
            return Ok(out);
        }
        let line = l.strip_suffix(b"\n").unwrap_or(&l);
        if !line.iter().all(u8::is_ascii_whitespace) {
            out.push(key(line));
        }
    }
}

/// `lines` (history lines, in order) merged into the day file at `p`: those not there appended in
/// one synced write; read back, every one found. The distinct lines.
fn merge_lines(p: &Path, lines: &[&[u8]], ways: &Ways) -> Result<u64> {
    let mut have = line_keys(p)?;
    let want: HashSet<u128> = lines.iter().map(|l| key(l)).collect();
    let mut add = Vec::new();
    for l in lines {
        if have.insert(key(l)) {
            add.extend_from_slice(l);
            add.push(b'\n');
        }
    }
    if !add.is_empty() {
        poolstore::append_lines(p, &add, true).with_context(|| format!("append to {}", p.display()))?;
    }
    (ways.after_write)(p);
    let back = line_keys(p)?;
    let found = want.iter().filter(|k| back.contains(k)).count();
    ensure!(found == want.len(), "{}: {found} of {} lines found after the write", p.display(), want.len());
    Ok(want.len() as u64)
}

/// The frames of `src` (a framed day file's bytes) merged into the day file at `p`: each frame with
/// a line not there appended as it is, in one synced write; read back, every line found. The
/// distinct lines, and the source's frames that didn't decode.
fn merge_frames(p: &Path, src: &[u8], what: &str, ways: &Ways) -> Result<(u64, u64)> {
    let mut have = frame_keys(p)?;
    let (mut want, mut add) = (HashSet::new(), Vec::new());
    let skipped = fcarchive::frames_with(src, what, frame_line_keys, |frame, ks| {
        want.extend(ks.iter().copied());
        if ks.iter().any(|k| !have.contains(k)) {
            add.extend_from_slice(frame);
            have.extend(ks);
        }
    });
    if !add.is_empty() {
        poolstore::append(p, &add, true).with_context(|| format!("append to {}", p.display()))?;
    }
    (ways.after_write)(p);
    let back = frame_keys(p)?;
    let found = want.iter().filter(|k| back.contains(k)).count();
    ensure!(found == want.len(), "{}: {found} of {} lines found after the write", p.display(), want.len());
    Ok((want.len() as u64, skipped))
}

/// A file's bytes written at `p` whole (a temporary name synced, renamed over), unless it holds
/// them already; read back, the same SHA-256.
fn place_whole(p: &Path, b: &[u8], sha: &str, ways: &Ways) -> Result<()> {
    let there = std::fs::read(p).ok().map(|t| jobrt::appupdate::sha256(&t));
    if there.as_deref() != Some(sha) {
        let dir = p.parent().context("a day's folder")?;
        std::fs::create_dir_all(dir)?;
        let tmp = poolstore::tmp_path(p);
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(b)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, p)?;
        std::fs::File::open(dir)?.sync_all()?;
    }
    (ways.after_write)(p);
    let back = jobrt::appupdate::sha256(&std::fs::read(p)?);
    ensure!(back == sha, "{}: not the same bytes after the write", p.display());
    Ok(())
}

/// Another host's day `day` in the store of the agent's folder `home` whose bytes have SHA-256 `sha`
/// (its path in the store), if any.
fn same_in_store(home: &Path, host: &str, day: &str, sha: &str) -> Option<String> {
    let live = home.join(poolstore::LIVE);
    std::fs::read_dir(&live).ok()?.flatten().find_map(|e| {
        let h = e.file_name().into_string().ok().filter(|h| h != host)?;
        let p = poolstore::day_path(&e.path(), day, poolstore::BIN_ZST);
        let b = std::fs::read(&p).ok()?;
        (jobrt::appupdate::sha256(&b) == sha).then(|| format!("{}/{h}/{day}{}", poolstore::LIVE, poolstore::BIN_ZST))
    })
}

/// Source `s`'s bytes `b` brought into the store of the agent's folder `home`, verified: its items,
/// and its frames that didn't decode.
fn import(home: &Path, s: &Src, b: &[u8], ways: &Ways) -> Result<(u64, u64)> {
    let coord = poolstore::coord_dir(home);
    match &s.kind {
        Kind::HistoryTar(day) => {
            let members = codecs::tar::list_tar(b)?;
            let lines: Vec<&[u8]> =
                members.iter().flat_map(|(_, m)| m.split(|c| *c == b'\n').filter(|l| !l.is_empty())).collect();
            let p = poolstore::day_path(&coord.join(poolstore::HISTORY), day, poolstore::JSONL);
            Ok((merge_lines(&p, &lines, ways)?, 0))
        }
        Kind::ForecastTar => {
            let (mut n, mut skipped) = (0, 0);
            for (name, m) in codecs::tar::list_tar(b)? {
                let Some(day) = name.strip_suffix(poolstore::JSONL_ZST).filter(|d| journal::is_day(d)) else {
                    bail!("{name}: not a day's forecasts");
                };
                let (a, k) =
                    merge_frames(&fcarchive::day_path(&coord.join(poolstore::FORECASTS), day), &m, &name, ways)?;
                (n, skipped) = (n + a, skipped + k);
            }
            Ok((n, skipped))
        }
        Kind::Forecasts(day) => {
            merge_frames(&fcarchive::day_path(&coord.join(poolstore::FORECASTS), day), b, &s.rel, ways)
        }
        Kind::Inputs(day) => merge_frames(&fcinputs::day_path(&coord.join(poolstore::INPUTS), day), b, &s.rel, ways),
        Kind::Term(term) => {
            let at = fcinputs::Input::of_bytes(*term, b.to_vec())?.at;
            let day = journal::day(at).context("the input's day")?;
            let frame = fcinputs::frame(&[&fcinputs::Given { term: *term, at, bytes: b.to_vec() }])?;
            merge_frames(&fcinputs::day_path(&coord.join(poolstore::INPUTS), &day), &frame, &s.rel, ways)
        }
        Kind::Live(host, day) => {
            let p = poolstore::day_path(&home.join(poolstore::LIVE).join(host), day, poolstore::BIN_ZST);
            place_whole(&p, b, &jobrt::appupdate::sha256(b), ways)?;
            Ok((1, 0))
        }
    }
}

/// One run: the NAS's sources under `root` listed, each imported into the store of the agent's
/// folder `home` and verified; then, unless `dry_run` and only when every source was verified,
/// their files and folders removed from the NAS. Its record written (`RECORD`) and returned.
pub fn run(root: &NasRoot, home: &Path, dry_run: bool, now: u64, ways: &Ways) -> Result<Record> {
    ensure!((ways.leads)(), "this process doesn't lead its pool with its duties on");
    let mut listed = list(root).context("the NAS's folders not listed")?;
    let mut rec = Record { dry_run, ..Default::default() };
    // (A live day the same bytes as another host's: kept once, under the host with the most days,
    // which is taken first.)
    let mut days_of: BTreeMap<String, usize> = BTreeMap::new();
    for s in &listed.sources {
        if let Kind::Live(h, _) = &s.kind {
            *days_of.entry(h.clone()).or_default() += 1;
        }
    }
    listed.sources.sort_by_key(|s| match &s.kind {
        Kind::Live(h, day) => (1, std::cmp::Reverse(days_of[h]), h.clone(), day.clone()),
        _ => (0, std::cmp::Reverse(0), String::new(), String::new()),
    });
    let mut live_seen: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut later: Vec<(String, Source)> = Vec::new();
    let mut held: Option<String> = None;
    for s in &listed.sources {
        // (The memory brake on: this source and the rest not taken this run, which keeps every
        // NAS copy; the next run, an hour on, takes them.)
        if held.is_none() {
            held = (ways.brake)();
        }
        if let Some(why) = &held {
            rec.failed.insert(s.rel.clone(), format!("held: {why}"));
            continue;
        }
        let p = root.join(&s.rel);
        let q = p.clone();
        let b = match nasread::with_big(&p, move || q.read()) {
            Ok(b) => b,
            // (A term's folder without its file, named rather than listed: nothing to bring, once its
            // folder lists without it; a folder that doesn't list, a mount gone, is no answer.)
            Err(e) if e.kind() == io::ErrorKind::NotFound && matches!(s.kind, Kind::Term(_)) => {
                let folder = s.rel.strip_suffix(&format!("/{TERM_FILE}")).unwrap_or(&s.rel);
                match names(root, folder) {
                    Ok(Some(n)) if !n.iter().any(|n| n == TERM_FILE) => {
                        rec.verified.insert(s.rel.clone(), Source::default());
                    }
                    _ => {
                        rec.failed.insert(s.rel.clone(), format!("not read: {e}; its folder doesn't list without it"));
                    }
                }
                continue;
            }
            Err(e) => {
                rec.failed.insert(s.rel.clone(), format!("not read: {e}"));
                continue;
            }
        };
        let sha = jobrt::appupdate::sha256(&b);
        let bytes = b.len() as u64;
        if let Kind::Live(host, day) = &s.kind {
            if let Some(o) = live_seen.get(&(day.clone(), sha.clone())) {
                let src = Source { bytes, sha256: sha, items: 1, same_as: Some(o.clone()), skipped: 0 };
                later.push((s.rel.clone(), src));
                continue;
            }
            // (Already in the store under another host, by a run before this one: the same.)
            if let Some(o) = same_in_store(home, host, day, &sha) {
                let src = Source { bytes, sha256: sha, items: 1, same_as: Some(o), skipped: 0 };
                rec.verified.insert(s.rel.clone(), src);
                continue;
            }
            live_seen.insert((day.clone(), sha.clone()), s.rel.clone());
        }
        match import(home, s, &b, ways) {
            Ok((items, skipped)) => {
                if skipped > 0 {
                    eprintln!(
                        "agent: the NAS's pool data: {}: {skipped} damaged frames, nothing of them brought",
                        s.rel
                    );
                }
                rec.verified.insert(s.rel.clone(), Source { bytes, sha256: sha, items, same_as: None, skipped });
            }
            Err(e) => {
                rec.failed.insert(s.rel.clone(), format!("{e:#}"));
            }
        }
    }
    // (A day kept under another host: verified as that host's is.)
    for (rel, src) in later {
        match &src.same_as {
            Some(o) if rec.verified.get(o).is_some_and(|v| v.sha256 == src.sha256) => {
                rec.verified.insert(rel, src);
            }
            _ => {
                rec.failed.insert(rel, "the day it is the same as not verified".into());
            }
        }
    }
    if rec.failed.is_empty() && !dry_run {
        // (Looked at again just before: a process that stopped leading meanwhile removes nothing.)
        if (ways.leads)() {
            remove(root, &listed, &mut rec, ways);
        } else {
            rec.kept.insert("(every source)".into(), "not removed: this process no longer leads".into());
        }
        rec.done = rec.kept.is_empty();
    }
    rec.at = now;
    let coord = poolstore::coord_dir(home);
    std::fs::create_dir_all(&coord)?;
    store::whole::write(&coord.join(RECORD), &serde_json::to_vec_pretty(&rec)?)?;
    Ok(rec)
}

/// The run's sources, every one verified, removed from the NAS by their names, then their folders.
/// One not found is gone only while `state/` still lists (else the mount went: kept).
fn remove(root: &NasRoot, listed: &Listed, rec: &mut Record, ways: &Ways) {
    let gone = |e: &io::Error| e.kind() == io::ErrorKind::NotFound && state_lists(root);
    for s in &listed.sources {
        debug_assert!(rec.verified.contains_key(&s.rel));
        match (ways.remove)(&root.join(&s.rel), false) {
            Ok(()) => rec.removed.push(s.rel.clone()),
            Err(e) if gone(&e) => rec.removed.push(s.rel.clone()),
            Err(e) => {
                rec.kept.insert(s.rel.clone(), e.to_string());
            }
        }
    }
    for f in &listed.folders {
        match (ways.remove)(&root.join(f), true) {
            Ok(()) => rec.removed.push(format!("{f}/")),
            Err(e) if gone(&e) => {}
            Err(e) => {
                rec.kept.insert(format!("{f}/"), e.to_string());
            }
        }
    }
}

/// The lead's import, on a thread of its own from its agent's start: a run once this process leads
/// with its duties on (`leads`: its loop's last word; None, its agent gone, and the thread ends,
/// said) and the NAS is seen (`root`: None while it isn't), each looked at every minute; again
/// `AGAIN` after a run that didn't finish, until one finds nothing left; none at all once the
/// record says done. What each run did said in the log.
pub fn spawn(
    root: impl Fn() -> Option<NasRoot> + Send + 'static,
    leads: impl Fn() -> Option<bool> + Send + 'static,
    home: PathBuf,
) {
    if let Err(e) = spawn_with(root, leads, home, Duration::from_secs(60), AGAIN) {
        eprintln!("agent: the NAS's pool data's thread: {e}");
    }
}

/// `spawn`, its looks `wait` apart, a run that didn't finish taken again `again` on (none once
/// the record says done).
fn spawn_with(
    root: impl Fn() -> Option<NasRoot> + Send + 'static,
    leads: impl Fn() -> Option<bool> + Send + 'static,
    home: PathBuf,
    wait: Duration,
    again: Duration,
) -> io::Result<Option<std::thread::JoinHandle<()>>> {
    if Record::read(&poolstore::coord_dir(&home)).done {
        return Ok(None);
    }
    std::thread::Builder::new()
        .name("nas-import".into())
        .spawn(move || loop {
            // (Only while this process leads: a lead that lost its pool, or whose pool step is taken
            // for hung, brings nothing into a store no longer the pool's, and takes nothing off the
            // NAS; the NAS not even looked at.)
            match leads() {
                None => {
                    eprintln!("agent: the NAS's pool data: the agent is gone, its import's thread ends");
                    return;
                }
                Some(false) => {
                    std::thread::sleep(wait);
                    continue;
                }
                Some(true) => {}
            }
            let Some(r) = root() else {
                std::thread::sleep(wait);
                continue;
            };
            let t = std::time::Instant::now();
            let lead_now = || leads() == Some(true);
            match run(&r, &home, false, super::jobs::now_s(), &ways(&lead_now)) {
                Ok(rec) => {
                    let counts: Vec<String> = rec
                        .counts()
                        .into_iter()
                        .map(|(k, (n, items, bytes))| format!("{k}: {n} sources, {items} items, {bytes} B"))
                        .collect();
                    eprintln!(
                        "agent: the NAS's pool data into the store ({:.0} s): {}; {} removed from the NAS{}",
                        t.elapsed().as_secs_f64(),
                        if counts.is_empty() { "nothing there".to_string() } else { counts.join("; ") },
                        rec.removed.len(),
                        if rec.done { ", done" } else { "" }
                    );
                    for (s, why) in rec.failed.iter().chain(&rec.kept) {
                        eprintln!("agent: the NAS's pool data: {s} kept on the NAS: {why}");
                    }
                    if rec.done {
                        return;
                    }
                }
                Err(e) => eprintln!("agent: the NAS's pool data not taken (tried again in an hour): {e:#}"),
            }
            std::thread::sleep(again);
        })
        .map(Some)
}

/// The history file a lead kept before its days (`coord/history.jsonl`, the last week's) folded
/// into the history's day files in the coordinator's folder `coord`, each line into its time's day
/// once, then removed once every line is found there (left as it was, said, when one isn't: the
/// next start tries again). Before the coordinator loads its history.
pub fn fold_history_file(coord: &Path) {
    let f = coord.join("history.jsonl");
    let Ok(text) = std::fs::read(&f) else { return };
    let r = (|| -> Result<u64> {
        #[derive(Deserialize)]
        struct T {
            #[serde(default)]
            t: u64,
        }
        let mut by_day: BTreeMap<String, Vec<&[u8]>> = BTreeMap::new();
        for l in text.split(|c| *c == b'\n').filter(|l| !l.is_empty()) {
            // (A line cut short by a crash: no event, left out as the history's load leaves it.)
            let Ok(e) = serde_json::from_slice::<T>(l) else { continue };
            let Some(day) = journal::day(e.t) else { continue };
            by_day.entry(day).or_default().push(l);
        }
        let dir = coord.join(poolstore::HISTORY);
        let mut n = 0;
        for (day, lines) in by_day {
            n += merge_lines(&poolstore::day_path(&dir, &day, poolstore::JSONL), &lines, &ways(&always))?;
        }
        std::fs::remove_file(&f)?;
        Ok(n)
    })();
    match r {
        Ok(n) => eprintln!("coordinator: the history's file folded into its days ({n} lines)"),
        Err(e) => eprintln!("coordinator: the history's file not folded into its days (kept): {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const NOW: u64 = 1_796_000_000;

    fn day(back: u64) -> String {
        journal::day(NOW - back * 86_400).unwrap()
    }

    fn ev(seq: u64, t: u64) -> String {
        format!("{{\"seq\":{seq},\"t\":{t},\"kind\":\"pause\"}}")
    }

    fn forecast(at: u64) -> fcarchive::Entry {
        fcarchive::Entry { v: fcarchive::FORMAT, at, app: "test".into(), ..Default::default() }
    }

    /// A NAS holding one of each source: a history tar of two members (a line in both), a
    /// forecasts' month tar of two days and a day's file, an inputs' day, two terms' inputs, and
    /// live days of two hosts, one of them a copy of the other's under a second name.
    fn nas(d: &Path) -> NasRoot {
        let w = |rel: &str, b: &[u8]| {
            let p = d.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        };
        let t = |back: u64| NOW - back * 86_400 + 10;
        let (a, b, c) = (ev(1, t(30)), ev(2, t(30) + 1), ev(900, t(30) + 2));
        let tar = codecs::tar::build(&[
            (format!("{}/m-1.jsonl", day(30)), format!("{a}\n{b}\n").into_bytes()),
            (format!("{}/m-2.jsonl", day(30)), format!("{b}\n{c}\n").into_bytes()),
        ])
        .unwrap();
        w(&format!("{HISTORY_TARS}/{}.tar", day(30)), &tar);
        let fdir = tempfile::tempdir().unwrap();
        fcarchive::append(fdir.path(), &day(40), &[forecast(t(40))]).unwrap();
        fcarchive::append(fdir.path(), &day(39), &[forecast(t(39)), forecast(t(39) + 60)]).unwrap();
        let rd = |dy: &str| std::fs::read(fcarchive::day_path(fdir.path(), dy)).unwrap();
        let month = codecs::tar::build(&[
            (format!("{}.jsonl.zst", day(40)), rd(&day(40))),
            (format!("{}.jsonl.zst", day(39)), rd(&day(39))),
        ])
        .unwrap();
        w(&format!("{FORECAST_TARS}/{}.tar", &day(40)[..7]), &month);
        fcarchive::append(fdir.path(), &day(1), &[forecast(t(1))]).unwrap();
        w(&format!("{FORECASTS}/{}.jsonl.zst", day(1)), &rd(&day(1)));
        let rec = |now: u64| {
            use crate::agent::forecast::{Cadence, Input, Machine, Record};
            let r = Record {
                input: Input {
                    now,
                    before: Vec::new(),
                    drops: Vec::new(),
                    regions: std::borrow::Cow::Owned(Vec::new()),
                    costs: Default::default(),
                    cadence: Cadence::default(),
                    blind: None,
                    chains: Vec::new(),
                    after: Vec::new(),
                    idle: Vec::new(),
                    machines: vec![Machine { name: "m".into(), speed: 1.0, ..Default::default() }],
                    running: BTreeMap::new(),
                    macs: BTreeMap::new(),
                    sched: None,
                    needs_pace: Default::default(),
                    pace: None,
                    unknown: Vec::new(),
                    paused: false,
                    along: Default::default(),
                    code: crate::agent::forecast::VERSION,
                },
                each_s: Default::default(),
                waiting: Default::default(),
            };
            r.bytes().unwrap()
        };
        let given = fcinputs::Given { term: 9, at: t(2), bytes: rec(t(2)) };
        w(&format!("{INPUTS}/{}.jsonl.zst", day(2)), &fcinputs::frame(&[&given]).unwrap());
        w(&format!("{TERMS}/300/{TERM_FILE}"), &rec(t(35)));
        w(&format!("{TERMS}/301/{TERM_FILE}"), &rec(t(35) + 600));
        w(&format!("{LIVE}/mini/{}.bin.zst", day(5)), b"mini five");
        w(&format!("{LIVE}/mini/{}.bin.zst", day(4)), b"mini four");
        w(&format!("{LIVE}/mini-2/{}.bin.zst", day(5)), b"mini five");
        w(&format!("{LIVE}/m1/{}.bin.zst", day(5)), b"m1 five");
        NasRoot::local_for_test(d)
    }

    fn local_remove(p: &NasPath, dir: bool) -> io::Result<()> {
        if dir {
            std::fs::remove_dir(p.unchecked_path())
        } else {
            std::fs::remove_file(p.unchecked_path())
        }
    }

    fn no_brake() -> Option<String> {
        None
    }

    fn quiet() -> Ways<'static> {
        Ways { remove: &local_remove, after_write: &no_look, brake: &no_brake, leads: &always }
    }

    /// The store's contents, for comparing runs: each file's bytes by its path under `home`.
    fn store_files(home: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(d: &Path, base: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, base, out);
                } else if !p.ends_with(RECORD) {
                    out.insert(p.strip_prefix(base).unwrap().display().to_string(), std::fs::read(&p).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(home, home, &mut out);
        out
    }

    /// Task #1600: a run brings every source into the store in its one form, each verified, then
    /// deletes every NAS copy and its folders; the store reads it all back over the full span.
    #[test]
    fn a_run_imports_everything_verified_then_removes_the_nas_copies() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let rec = run(&root, h.path(), false, NOW, &quiet()).unwrap();
        assert!(rec.failed.is_empty() && rec.kept.is_empty(), "{rec:?}");
        assert!(rec.done);
        let c = rec.counts();
        assert_eq!((c[HISTORY_TARS].0, c[HISTORY_TARS].1), (1, 3), "a tar, its three distinct lines");
        assert_eq!((c[FORECAST_TARS].1, c[FORECASTS].1, c[INPUTS].1, c[TERMS].1), (3, 1, 1, 2));
        assert_eq!(c[LIVE].0, 4, "four live days verified, one of them the same as another's");
        assert_eq!(
            rec.verified[&format!("{LIVE}/mini-2/{}.bin.zst", day(5))].same_as.as_deref(),
            Some(&*format!("{LIVE}/mini/{}.bin.zst", day(5)))
        );
        // (Nothing of the folders left on the NAS.)
        for dir in [HISTORY_TARS, FORECAST_TARS, FORECASTS, INPUTS, TERMS, LIVE] {
            assert!(!n.path().join(dir).exists(), "{dir} removed");
        }
        // (The store holds it all, read as any day of it is.)
        let coord = poolstore::coord_dir(h.path());
        let hist = crate::coord::history::read_span(&coord.join(poolstore::HISTORY), 0, NOW);
        assert_eq!(hist.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 900]);
        assert_eq!(fcarchive::read(&coord.join(poolstore::FORECASTS), 0, NOW).len(), 4);
        let inputs = fcinputs::read(&coord.join(poolstore::INPUTS), 0, NOW);
        assert_eq!(inputs.iter().map(|i| i.term).collect::<Vec<_>>(), [300, 301, 9]);
        assert!(inputs.iter().all(|i| i.record().is_ok()));
        let live = |host: &str, back: u64| {
            std::fs::read(h.path().join(poolstore::LIVE).join(host).join(format!("{}.bin.zst", day(back)))).ok()
        };
        assert_eq!(
            (live("mini", 5), live("mini", 4), live("m1", 5)),
            (Some(b"mini five".to_vec()), Some(b"mini four".to_vec()), Some(b"m1 five".to_vec()))
        );
        assert!(!h.path().join(poolstore::LIVE).join("mini-2").exists(), "a host's copy kept once");
        assert!(Record::read(&coord).done);
    }

    /// Idempotent: a run again over the NAS as it was (a copy kept back) writes nothing new; and a
    /// run with nothing left on the NAS is done at once.
    #[test]
    fn a_run_again_writes_nothing_twice() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        run(&root, h.path(), true, NOW, &quiet()).unwrap();
        let first = store_files(h.path());
        let again = run(&root, h.path(), true, NOW, &quiet()).unwrap();
        assert!(again.failed.is_empty(), "{again:?}");
        assert_eq!(store_files(h.path()), first, "the same store, byte for byte");
        assert!(!again.done && again.removed.is_empty(), "a dry run removes nothing");
        assert!(n.path().join(HISTORY_TARS).exists());
        let real = run(&root, h.path(), false, NOW, &quiet()).unwrap();
        assert!(real.done);
        assert_eq!(store_files(h.path()), first);
        let none = run(&root, h.path(), false, NOW, &quiet()).unwrap();
        assert!(none.done && none.verified.is_empty() && none.removed.is_empty());
    }

    /// Interrupted (its removals stopped part way, as a stop or a NAS gone would) then resumed: the
    /// next run takes what's left, nothing lost, nothing doubled, and ends done.
    #[test]
    fn a_run_cut_short_is_taken_up_by_the_next() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let left = RefCell::new(3);
        let cut = |p: &NasPath, dir: bool| {
            if *left.borrow() == 0 {
                return Err(io::Error::other("stopped"));
            }
            *left.borrow_mut() -= 1;
            (quiet().remove)(p, dir)
        };
        let first = run(
            &root,
            h.path(),
            false,
            NOW,
            &Ways { remove: &cut, after_write: &|_| {}, brake: &no_brake, leads: &always },
        )
        .unwrap();
        assert_eq!(first.removed.len(), 3);
        assert!(!first.done && !first.kept.is_empty());
        assert!(!Record::read(&poolstore::coord_dir(h.path())).done);
        let store_then = store_files(h.path());
        let second = run(&root, h.path(), false, NOW, &quiet()).unwrap();
        assert!(second.done, "{second:?}");
        assert_eq!(store_files(h.path()), store_then, "nothing written twice");
        let coord = poolstore::coord_dir(h.path());
        assert_eq!(crate::coord::history::read_span(&coord.join(poolstore::HISTORY), 0, NOW).len(), 3);
        assert_eq!(fcarchive::read(&coord.join(poolstore::FORECASTS), 0, NOW).len(), 4);
        assert_eq!(fcinputs::read(&coord.join(poolstore::INPUTS), 0, NOW).len(), 3);
    }

    /// A write that doesn't hold what it should (here spoilt between the write and its check):
    /// that source isn't verified, and no NAS copy at all is deleted; the next run, the store
    /// right again, verifies and deletes.
    #[test]
    fn a_verify_failure_keeps_every_nas_copy() {
        // (Each form spoiled in turn: the history's lines, the forecasts' and inputs' frames, a
        // live day's whole bytes.)
        for (ends, from) in [
            (".jsonl", vec![HISTORY_TARS]),
            (".jsonl.zst", vec![FORECAST_TARS, FORECASTS, INPUTS, TERMS]),
            (".bin.zst", vec![LIVE]),
        ] {
            let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let root = nas(n.path());
            let spoil = |p: &Path| {
                if p.to_string_lossy().ends_with(ends) {
                    std::fs::write(p, b"").unwrap();
                }
            };
            let rec = run(
                &root,
                h.path(),
                false,
                NOW,
                &Ways { remove: &quiet().remove, after_write: &spoil, brake: &no_brake, leads: &always },
            )
            .unwrap();
            assert!(!rec.failed.is_empty(), "{ends}: {rec:?}");
            assert!(rec.failed.keys().all(|k| from.iter().any(|f| k.starts_with(f))), "{ends}: {:?}", rec.failed);
            assert!(rec.removed.is_empty() && !rec.done, "{ends}");
            for dir in [HISTORY_TARS, FORECAST_TARS, FORECASTS, INPUTS, TERMS, LIVE] {
                assert!(n.path().join(dir).exists(), "{ends}: {dir} kept");
            }
            assert!(n.path().join(format!("{TERMS}/300/{TERM_FILE}")).exists());
            let again = run(&root, h.path(), false, NOW, &quiet()).unwrap();
            assert!(again.done && again.failed.is_empty(), "{ends}: {again:?}");
        }
    }

    /// A source the NAS doesn't give (here a folder where a file is): not verified, nothing
    /// deleted.
    #[test]
    fn a_source_not_read_keeps_every_nas_copy() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        std::fs::create_dir_all(n.path().join(format!("{FORECASTS}/{}.jsonl.zst", day(3)))).unwrap();
        let rec = run(&root, h.path(), false, NOW, &quiet()).unwrap();
        assert_eq!(rec.failed.len(), 1, "{rec:?}");
        assert!(rec.removed.is_empty() && n.path().join(HISTORY_TARS).exists());
    }

    /// A term's folder without its file (named, never listed): verified with nothing in it, its
    /// folder removed, the run done; never a source failing every run.
    #[test]
    fn a_term_folder_without_its_file_is_verified_empty() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        std::fs::create_dir_all(n.path().join(format!("{TERMS}/302"))).unwrap();
        let rec = run(&root, h.path(), false, NOW, &quiet()).unwrap();
        assert!(rec.failed.is_empty() && rec.done, "{rec:?}");
        assert_eq!(rec.verified[&format!("{TERMS}/302/{TERM_FILE}")], Source::default());
        assert!(!n.path().join(TERMS).exists());
    }

    /// A root with no `state/` (not the project's folder, or a mount gone): an error, nothing
    /// taken as gone, the record never done; the project's `state/` with none of the folders left
    /// is done.
    #[test]
    fn a_folder_is_gone_only_when_state_is_listed() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert!(run(&NasRoot::local_for_test(n.path()), h.path(), false, NOW, &quiet()).is_err());
        assert!(!Record::read(&poolstore::coord_dir(h.path())).done);
        std::fs::create_dir_all(n.path().join("state")).unwrap();
        let rec = run(&NasRoot::local_for_test(n.path()), h.path(), false, NOW, &quiet()).unwrap();
        assert!(rec.done && rec.verified.is_empty());
    }

    /// The memory brake on before a source: that source and the rest held, nothing removed; the
    /// next run, the brake off, takes them all.
    #[test]
    fn the_memory_brake_holds_the_run() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let looks = RefCell::new(0);
        let brake = || {
            *looks.borrow_mut() += 1;
            (*looks.borrow() > 2).then(|| "pressure".to_string())
        };
        let rec = run(
            &root,
            h.path(),
            false,
            NOW,
            &Ways { remove: &quiet().remove, after_write: &no_look, brake: &brake, leads: &always },
        )
        .unwrap();
        assert_eq!(rec.verified.len(), 2, "two sources before the brake");
        assert!(!rec.failed.is_empty() && rec.failed.values().all(|w| w == "held: pressure"));
        assert!(rec.removed.is_empty() && !rec.done);
        assert!(run(&root, h.path(), false, NOW, &quiet()).unwrap().done);
    }

    /// A source's frame holding a line the store has and one it hasn't: brought (the line the store
    /// lacks is never lost for its frame's other line being there).
    #[test]
    fn a_frame_mixing_kept_and_new_lines_is_brought() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let at = NOW - 3 * 86_400;
        let store = poolstore::coord_dir(h.path()).join(poolstore::FORECASTS);
        fcarchive::append(&store, &day(3), &[forecast(at)]).unwrap();
        fcarchive::append(&n.path().join(FORECASTS), &day(3), &[forecast(at), forecast(at + 60)]).unwrap();
        let rec = run(&root, h.path(), false, NOW, &quiet()).unwrap();
        assert!(rec.failed.is_empty() && rec.done, "{rec:?}");
        let got: Vec<u64> = fcarchive::read(&store, at, at + 61).iter().map(|e| e.at).collect();
        assert_eq!(got, [at, at + 60]);
    }

    /// A source's frame that doesn't decode: counted (`skipped`), its other frames brought.
    #[test]
    fn a_damaged_frame_is_counted() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let at = NOW - 3 * 86_400;
        let dir = n.path().join(FORECASTS);
        fcarchive::append(&dir, &day(3), &[forecast(at)]).unwrap();
        poolstore::append(&fcarchive::day_path(&dir, &day(3)), b"\x28\xb5\x2f\xfd broken", false).unwrap();
        fcarchive::append(&dir, &day(3), &[forecast(at + 60)]).unwrap();
        let rec = run(&root, h.path(), true, NOW, &quiet()).unwrap();
        let s = &rec.verified[&format!("{FORECASTS}/{}.jsonl.zst", day(3))];
        assert_eq!((s.items, s.skipped), (2, 1), "{rec:?}");
    }

    /// A live day the same as another host's: verified only as that one is; that one failing, it
    /// fails too.
    #[test]
    fn a_host_copy_is_verified_only_with_its_twin() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let twin = format!("mini/{}.bin.zst", day(5));
        let spoil = |p: &Path| {
            if p.ends_with(&twin) {
                std::fs::write(p, b"").unwrap();
            }
        };
        let rec = run(
            &root,
            h.path(),
            false,
            NOW,
            &Ways { remove: &quiet().remove, after_write: &spoil, brake: &no_brake, leads: &always },
        )
        .unwrap();
        assert!(rec.failed.contains_key(&format!("{LIVE}/{twin}")), "{rec:?}");
        assert!(rec.failed.contains_key(&format!("{LIVE}/mini-2/{}.bin.zst", day(5))), "{rec:?}");
    }

    /// A run with `at` done once, before its first source is read (the brake's look is the first
    /// thing a source's turn does): `at` happens after the listing.
    fn after_listing(root: &NasRoot, h: &Path, at: &dyn Fn()) -> Record {
        let once = std::cell::Cell::new(true);
        let brake = || {
            if once.replace(false) {
                at();
            }
            None
        };
        run(
            root,
            h,
            false,
            NOW,
            &Ways { remove: &quiet().remove, after_write: &no_look, brake: &brake, leads: &always },
        )
        .unwrap()
    }

    /// A listed file gone after the listing (another writer's, or a mount going): not verified,
    /// nothing removed, not done; never taken for a term's missing file.
    #[test]
    fn a_file_gone_after_the_listing_keeps_the_run_open() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let gone = format!("{LIVE}/m1/{}.bin.zst", day(5));
        let rec = after_listing(&root, h.path(), &|| std::fs::remove_file(n.path().join(&gone)).unwrap());
        assert!(rec.failed.contains_key(&gone), "{rec:?}");
        assert!(rec.removed.is_empty() && !rec.done);
        // (A term's folder gone too, the mount's way: its file's NotFound is no answer.)
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let term = format!("{TERMS}/300");
        let rec = after_listing(&root, h.path(), &|| std::fs::remove_dir_all(n.path().join(&term)).unwrap());
        assert!(rec.failed.contains_key(&format!("{term}/{TERM_FILE}")), "{rec:?}");
        assert!(rec.removed.is_empty() && !rec.done);
    }

    /// A removal finding nothing while `state/` no longer lists (the mount gone): kept, not done.
    #[test]
    fn a_removal_not_found_with_the_mount_gone_is_kept() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let state = n.path().join("state");
        let moved = n.path().join("away");
        let lost = |_: &NasPath, _: bool| -> io::Result<()> {
            if state.exists() {
                std::fs::rename(&state, &moved)?;
            }
            Err(io::Error::from(io::ErrorKind::NotFound))
        };
        let rec = run(
            &root,
            h.path(),
            false,
            NOW,
            &Ways { remove: &lost, after_write: &no_look, brake: &no_brake, leads: &always },
        )
        .unwrap();
        assert!(rec.removed.is_empty() && !rec.kept.is_empty() && !rec.done, "{rec:?}");
    }

    /// Not leading as a run starts: nothing done. Leading no more by its removals: every source
    /// verified, none removed, not done.
    #[test]
    fn a_run_goes_by_leading_at_its_start_and_its_removals() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let never = || false;
        let ways = Ways { remove: &quiet().remove, after_write: &no_look, brake: &no_brake, leads: &never };
        assert!(run(&root, h.path(), false, NOW, &ways).is_err());
        assert!(store_files(h.path()).is_empty());
        let looks = std::cell::Cell::new(0);
        let first_only = || {
            looks.set(looks.get() + 1);
            looks.get() == 1
        };
        let ways = Ways { remove: &quiet().remove, after_write: &no_look, brake: &no_brake, leads: &first_only };
        let rec = run(&root, h.path(), false, NOW, &ways).unwrap();
        assert!(rec.failed.is_empty() && !rec.verified.is_empty());
        assert!(rec.removed.is_empty() && !rec.done && n.path().join(HISTORY_TARS).exists(), "{rec:?}");
    }

    /// The import's thread: the NAS not even looked at while this process doesn't lead; its agent
    /// gone, the thread ends.
    #[test]
    fn the_import_thread_waits_while_not_leading_and_ends_with_its_agent() {
        let (n, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = nas(n.path());
        let looked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (l, a) = (looked.clone(), asked.clone());
        let t = spawn_with(
            move || {
                l.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some(root.clone())
            },
            move || (a.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3).then_some(false),
            h.path().to_path_buf(),
            Duration::from_millis(5),
            Duration::from_millis(5),
        )
        .unwrap()
        .unwrap();
        t.join().unwrap();
        assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 4);
        assert_eq!(looked.load(std::sync::atomic::Ordering::Relaxed), 0, "the NAS not looked at");
        assert!(n.path().join(HISTORY_TARS).exists() && store_files(h.path()).is_empty());
    }

    /// The lead's history file of before its days, folded into them once: each line into its
    /// time's day, a line its days already hold not twice, a line cut short left out; then the
    /// file removed, and the history loaded from the days as it was.
    #[test]
    fn the_history_file_is_folded_into_its_days() {
        let d = tempfile::tempdir().unwrap();
        let coord = d.path();
        let now = super::super::jobs::now_s();
        let (a, b) = (ev(10, now - 86_400), ev(11, now));
        let dir = coord.join(poolstore::HISTORY);
        poolstore::append(
            &poolstore::day_path(&dir, &journal::day(now).unwrap(), poolstore::JSONL),
            format!("{b}\n").as_bytes(),
            false,
        )
        .unwrap();
        std::fs::write(coord.join("history.jsonl"), format!("{a}\n{b}\n{{\"seq\":12,\"t\n")).unwrap();
        fold_history_file(coord);
        assert!(!coord.join("history.jsonl").exists());
        let h = crate::coord::history::History::load(crate::agent::seam::for_tests(), Some(&dir));
        assert_eq!((h.seq(), h.since(0, 10).len()), (11, 2));
        fold_history_file(coord);
        assert_eq!(crate::coord::history::read_span(&dir, 0, now + 1).len(), 2);
    }

    /// The copied real archives (SCENIC_NAS_IMPORT_ROOT: a project folder holding a copy of the
    /// NAS's `state/`; SCENIC_NAS_IMPORT_HOME: an agent's folder to import into) imported as the
    /// lead would, deleting nothing (a dry run; called again on the same folder, a resumed run's):
    /// the run's time, the process's peak footprint (sampled every 20 ms, said as it rises) and the
    /// record's counts printed.
    /// By hand, for measuring at live scale (`--run-ignored only`; unset: nothing).
    #[test]
    #[ignore]
    fn copied_archives_dry_run() {
        let (Ok(root), Ok(home)) = (std::env::var("SCENIC_NAS_IMPORT_ROOT"), std::env::var("SCENIC_NAS_IMPORT_HOME"))
        else {
            return;
        };
        let peak = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (p, s) = (peak.clone(), stop.clone());
        let sampler = std::thread::spawn(move || {
            while !s.load(std::sync::atomic::Ordering::Relaxed) {
                p.fetch_max(jobrt::sys::footprint().unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        // (Where the footprint rose: said after the write it rose before, by 64 MB at least.)
        let said = std::cell::Cell::new(0u64);
        let after = |p: &Path| {
            let now = peak.load(std::sync::atomic::Ordering::Relaxed);
            if now >= said.get() + (64 << 20) {
                said.set(now);
                eprintln!("  peak {} MB by {}", now >> 20, p.display());
            }
        };
        let t = std::time::Instant::now();
        let rec = run(
            &NasRoot::from_arg(&root),
            Path::new(&home),
            true,
            super::super::jobs::now_s(),
            &Ways { remove: &quiet().remove, after_write: &after, brake: &no_brake, leads: &always },
        )
        .unwrap();
        eprintln!(
            "dry run: {:.1} s, peak footprint {} MB; failed {}: {:?}",
            t.elapsed().as_secs_f64(),
            peak.load(std::sync::atomic::Ordering::Relaxed) >> 20,
            rec.failed.len(),
            rec.failed
        );
        for (kind, (n, items, bytes)) in rec.counts() {
            eprintln!("  {kind}: {n} sources, {items} items, {} MB read", bytes >> 20);
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        sampler.join().unwrap();
    }
}
