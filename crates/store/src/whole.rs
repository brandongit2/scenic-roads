//! Files kept whole (docs/macs.md, Downloads). What's written to the NAS's stores, or copied from
//! them to a Mac's cache, goes by a temporary name (this Mac's name and the process's, so two Macs
//! never share one), is flushed to the disk, closed with its close's result checked
//! (crate::sys::close) and has its length checked before the rename: a write cut short never takes
//! the file's name. A temporary file's write lost to the share for a moment is made again
//! (`redone`). (The build agent's caches are made through
//! crate::cachefile, the same way, and held; a NAS file is written whole through crate::nasfs,
//! which uses these.)

use anyhow::{ensure, Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

/// A temporary name beside `path` (in WebAssembly, which has no processes, process 0's: a task's
/// folder is its own).
pub fn tmp_name(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.{}.{}.tmp", crate::sys::host(), crate::sys::pid()))
}

/// A temporary name beside `path` unique to the call (`<name>.<host>.<pid>.<n>.tmp`): two threads
/// of one process writing or copying to the same file, as two concurrent syncs of a copy do, must
/// not share a temporary file. `left_by_write` knows it (`write`'s and `copy`'s).
fn call_tmp_name(path: &Path) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    tmp_name(path).with_extension(format!("{}.tmp", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)))
}

/// Whether `p` is a temporary file (these, or another program's `.part`).
pub fn is_tmp(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "tmp" || x == "part" || x == "adopt")
}

/// Renames `from` over `to`. On the NAS's SMB share a rename over a file another Mac (or process)
/// has open fails as busy for a moment (EBUSY: a server reading the manifest, a job its keys): tried
/// again for a few seconds before it's an error.
pub fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if e.kind() == std::io::ErrorKind::ResourceBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            r => return r,
        }
    }
}

/// Renames `from` over `to` (`rename_over`); when that stays busy, `to` is renamed aside first
/// (`aside_name`), `from` renamed into its free name, then asides removed (`Asides`). On the NAS's
/// SMB share a rename over a file another session holds open fails as busy for as long as it's
/// held, and the server may hold one for hours after the process that opened it is gone; a rename
/// of the held file away, and a rename into its free name, still go through, while removing it
/// fails until it's let go. Readers may find no `to` between the two renames, never a torn one.
/// When the second rename fails, the aside stays where it is (renaming it back could replace a
/// newer file): `to` is missing until the next write. Some(the aside) when the fallback was used.
pub fn rename_or_aside(from: &Path, to: &Path) -> std::io::Result<Option<PathBuf>> {
    static ASIDES: std::sync::Mutex<Asides> = std::sync::Mutex::new(Asides { held: Vec::new(), listed: None });
    aside_with(
        from,
        to,
        &rename_over,
        &|a, b| std::fs::rename(a, b),
        &|p| std::fs::remove_file(p),
        &ASIDES,
        std::time::Instant::now(),
    )
}

/// Removes file `path`, gone already no error. On the NAS's SMB share a file another session holds
/// open can't be removed for as long as it's held (EBUSY: the server may hold one for hours after
/// the Mac that opened it left), but can be renamed: then it's renamed aside (`aside_name`), the
/// folder's sweeps removing the aside once it's a day old (`sweep_hourly`), and when that rename
/// is busy too it's left where it is, said on stderr. Any other error is the call's.
pub fn remove_or_aside(path: &Path) -> std::io::Result<()> {
    remove_aside_with(path, &|p| std::fs::remove_file(p), &|a, b| std::fs::rename(a, b))
}

/// `remove_or_aside` with its removal and rename given.
fn remove_aside_with(path: &Path, remove: &dyn Fn(&Path) -> std::io::Result<()>, raw: Rename) -> std::io::Result<()> {
    match remove(path) {
        Err(e) if e.kind() == std::io::ErrorKind::ResourceBusy => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => return r,
    }
    let aside = aside_name(path);
    match raw(path, &aside) {
        Ok(()) => eprintln!("whole: remove {} busy: renamed aside", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::ResourceBusy => {
            note_stuck(path);
            eprintln!("whole: remove {} busy, its rename aside too: left", path.display());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

/// The asides not removed yet, at most this many remembered (the oldest forgotten; a listing finds
/// them again).
const ASIDES_KEPT: usize = 16;
/// At most this many removes a fallback.
const ASIDES_REMOVED: usize = 4;
/// A fallback lists the folder for asides (any Mac's, any process's) at most this often.
const ASIDES_LISTED: std::time::Duration = std::time::Duration::from_secs(60);

/// The asides a process knows of and hasn't removed (still held, or not tried yet), and when it last
/// listed for them.
pub struct Asides {
    held: Vec<PathBuf>,
    listed: Option<std::time::Instant>,
}

impl Asides {
    /// Takes in `aside` (just made) and, at most every `ASIDES_LISTED`, the folder's other asides of
    /// `to`; then removes up to `ASIDES_REMOVED` of them, the oldest first, keeping those that fail.
    fn sweep(
        &mut self,
        to: &Path,
        aside: &Path,
        remove: &dyn Fn(&Path) -> std::io::Result<()>,
        now: std::time::Instant,
    ) {
        if self.listed.is_none_or(|t| now.saturating_duration_since(t) >= ASIDES_LISTED) {
            self.listed = Some(now);
            let prefix = format!("{}.", to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            if let Some(Ok(rd)) = to.parent().map(std::fs::read_dir) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    let p = e.path();
                    if n.starts_with(&prefix) && n.ends_with(".aside.tmp") && p != aside && !self.held.contains(&p) {
                        self.held.push(p);
                    }
                }
            }
        }
        if !self.held.iter().any(|p| p == aside) {
            self.held.push(aside.to_path_buf());
        }
        let mut tried = 0;
        self.held.retain(|p| {
            if tried == ASIDES_REMOVED {
                return true;
            }
            tried += 1;
            remove(p).is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
        });
        let over = self.held.len().saturating_sub(ASIDES_KEPT);
        self.held.drain(..over);
    }
}

/// A name to rename `path` aside to: its own, this Mac's and process's, a count, `.aside.tmp`.
fn aside_name(path: &Path) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.{}.{}.{n}.aside.tmp", crate::sys::host(), crate::sys::pid()))
}

type Rename<'a> = &'a dyn Fn(&Path, &Path) -> std::io::Result<()>;

/// `rename_or_aside` with its renames (`over`: the one tried again; `raw`: once), removal, asides
/// and clock given.
fn aside_with(
    from: &Path,
    to: &Path,
    over: Rename,
    raw: Rename,
    remove: &dyn Fn(&Path) -> std::io::Result<()>,
    asides: &std::sync::Mutex<Asides>,
    now: std::time::Instant,
) -> std::io::Result<Option<PathBuf>> {
    match over(from, to) {
        Err(e) if e.kind() == std::io::ErrorKind::ResourceBusy => {}
        r => return r.map(|()| None),
    }
    let aside = aside_name(to);
    raw(to, &aside).inspect_err(|e| note_if_busy(e, to))?;
    let r = over(from, to).inspect_err(|e| note_if_busy(e, to));
    let mut a = asides.lock().unwrap();
    a.sweep(to, &aside, remove, now);
    eprintln!(
        "whole: rename over {} busy: the old file renamed aside{} ({} aside(s) not removed yet)",
        to.display(),
        if r.is_ok() { ", the new one put in its place" } else { "; the new one's rename failed too" },
        a.held.len()
    );
    r.map(|()| Some(aside))
}

/// Writes `b` as `path`, whole: a temporary name renamed over it; the old file renamed aside when
/// that stays busy (`rename_or_aside`), so a file another SMB session holds open (a Mac killed with
/// it open: the server may keep its handle for hours) never blocks a write. Readers of a file that
/// must never read as missing read it through `read_replaced`. The folder's day-old asides and
/// writes' leftover temporary files are swept once it is written (`sweep_hourly`). The temporary
/// file is closed checked, and written again on a lost write (`redone`).
pub fn write(path: &Path, b: &[u8]) -> Result<()> {
    let tmp = call_tmp_name(path);
    let r = (|| -> Result<()> {
        redone(&tmp, || {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(b)?;
            f.sync_all()?;
            crate::sys::close(f, &tmp)
        })?;
        let n = std::fs::metadata(&tmp)?.len();
        ensure!(n == b.len() as u64, "{n} of {} bytes written", b.len());
        rename_or_aside(&tmp, path)?;
        Ok(())
    })();
    match (&r, path.parent()) {
        (Err(_), _) => drop(std::fs::remove_file(&tmp)),
        // (Once the file is in place: a slow listing never holds up the write. It can't fail.)
        (Ok(()), Some(d)) => sweep_hourly(d),
        (Ok(()), None) => {}
    }
    r.with_context(|| format!("write {}", path.display()))
}

/// The writes of one temporary file a whole write makes at most (`redone`; crate::naming's
/// content-named upload's too) before its error is the write's.
pub const WRITE_TRIES: u32 = 3;

/// Whether a write's error (its open, a write, its fsync or its close) is the share's for a
/// moment (crate::retry::transient: ETIMEDOUT, EIO, a dropped session), its bytes perhaps lost: a
/// temporary file's write to make again, its source unchanged (task #1142: a session reconnect of
/// a soft mount fails what's in flight with ETIMEDOUT). Never a deadline's `TimedOut` (no OS
/// code): a call past its deadline is held, its path with it (crate::deadline), not made again.
pub fn lost_write(e: &std::io::Error) -> bool {
    crate::retry::transient(e)
}

/// `write_tmp` (a temporary file's whole write, from its open to its checked close) made again
/// while it fails as a lost write (`lost_write`), `WRITE_TRIES` writes at most, each again logged.
/// What isn't yet under its name can be written again: a rename is never redone.
pub(crate) fn redone(tmp: &Path, mut write_tmp: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut writes = 1;
    loop {
        match write_tmp() {
            Err(e) if lost_write(&e) && writes < WRITE_TRIES => {
                crate::retry::log(format_args!("{}: {e}: written again", tmp.display()));
                writes += 1;
            }
            r => return r,
        }
    }
}

/// Tries `op` on `path` (a read or an open) again while it's busy (EBUSY: another SMB session
/// holds the file), for a few seconds. No listing: for any file.
pub fn retried<T>(path: &Path, op: &dyn Fn(&Path) -> std::io::Result<T>) -> std::io::Result<T> {
    retried_with(path, op, false, PAUSE)
}

/// Reads `path` (`retried`).
pub fn read(path: &Path) -> std::io::Result<Vec<u8>> {
    retried(path, &|p| std::fs::read(p))
}

/// Reads `path`, a file `write` replaces and nothing removes on purpose (the manifest, pending,
/// sizes, status, extents, summaries): `read`, and when it's missing while an aside of it exists
/// (a writer between `rename_or_aside`'s two renames) tried again for 2 s, then the newest aside
/// read (that writer's second rename failed: the aside is the last version written whole, and the
/// file stays missing until the next write, maybe hours, so no shorter window would keep a
/// manifest from being read as empty). An aside put aside more than `ASIDE_KEPT` ago is passed
/// over (the sweeps remove those). Missing with no aside is missing. A missing file lists its
/// folder, so not for files that are often missing.
pub fn read_replaced(path: &Path) -> std::io::Result<Vec<u8>> {
    read_replaced_by(path, &|p| std::fs::read(p))
}

/// `read_replaced`, each read made by `read` (crate::nasfs: one that says it moved as it reads).
pub fn read_replaced_by(path: &Path, read: &dyn Fn(&Path) -> std::io::Result<Vec<u8>>) -> std::io::Result<Vec<u8>> {
    retried_with(path, read, true, PAUSE)
}

const PAUSE: std::time::Duration = std::time::Duration::from_millis(250);
/// How many times `retried` tries again on busy, and `read_replaced` on missing with an aside there.
const BUSY_TRIES: u32 = 20;
const MISSING_TRIES: u32 = 8;
/// An aside older than this (since it was put aside) is never read, and is removed by the sweeps,
/// as is a temporary file a write left (`left_by_write`; a NAS folder's own sweep's too: jobrt's
/// resume_log, `sweep_carried`).
pub const ASIDE_KEPT: std::time::Duration = std::time::Duration::from_secs(86_400);

fn retried_with<T>(
    path: &Path,
    op: &dyn Fn(&Path) -> std::io::Result<T>,
    asides: bool,
    pause: std::time::Duration,
) -> std::io::Result<T> {
    let (mut busy, mut missing) = (0, 0);
    loop {
        match op(path) {
            Err(e) if e.kind() == std::io::ErrorKind::ResourceBusy && busy < BUSY_TRIES => busy += 1,
            Err(e) if e.kind() == std::io::ErrorKind::ResourceBusy => {
                note_stuck(path);
                return Err(e);
            }
            Err(e) if asides && e.kind() == std::io::ErrorKind::NotFound => {
                let Some(aside) = newest_aside(path) else { return Err(e) };
                if missing == MISSING_TRIES {
                    eprintln!("whole: {} missing, read from its aside {}", path.display(), aside.display());
                    return op(&aside);
                }
                missing += 1;
            }
            r => return r,
        }
        std::thread::sleep(pause);
    }
}

/// A NAS call that stayed busy past these retries (a read or open busy for `BUSY_TRIES`, or a
/// rename aside or into place busy): when (Unix seconds) and on which file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stuck {
    pub at: u64,
    pub path: String,
}

/// This process's stuck calls, the newest `STUCK_KEPT`. The agent's self-heal (pipeline's agent::heal)
/// reads its own here and its jobs' in the file `STUCK_ENV` names (`take_reported`).
/// With them, how many were ever noted (so a reader takes in only those it hasn't seen).
static STUCK: std::sync::Mutex<(u64, Vec<Stuck>)> = std::sync::Mutex::new((0, Vec::new()));
const STUCK_KEPT: usize = 16;
/// Set by the agent for its jobs: a file each of their stuck calls is appended to, a line
/// `<unix seconds>\t<path>`.
pub const STUCK_ENV: &str = "SCENIC_NAS_STUCK";

fn note_stuck(path: &Path) {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let s = Stuck { at, path: path.display().to_string() };
    eprintln!("whole: {} stays busy past the retries (a stale SMB handle?)", s.path);
    static LOG: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    if let Some(log) = LOG.get_or_init(|| std::env::var_os(STUCK_ENV).map(PathBuf::from)) {
        // (One short line in one append: whole even with other jobs appending.)
        let line = format!("{}\t{}\n", s.at, s.path.replace(['\n', '\t'], " "));
        if let Ok(mut f) = std::fs::File::options().create(true).append(true).open(log) {
            let _ = f.write_all(line.as_bytes());
        }
    }
    let mut g = STUCK.lock().unwrap();
    g.0 += 1;
    let v = &mut g.1;
    v.push(s);
    let over = v.len().saturating_sub(STUCK_KEPT);
    v.drain(..over);
}

fn note_if_busy(e: &std::io::Error, path: &Path) {
    if e.kind() == std::io::ErrorKind::ResourceBusy {
        note_stuck(path);
    }
}

/// This process's stuck calls noted after the first `seen` (oldest first; at most 16), and how many
/// were noted in all (the next `seen`).
pub fn stuck_after(seen: u64) -> (Vec<Stuck>, u64) {
    let g = STUCK.lock().unwrap();
    let new = (g.0.saturating_sub(seen) as usize).min(g.1.len());
    (g.1[g.1.len() - new..].to_vec(), g.0)
}

/// The stuck calls jobs appended to `log` since the last take: the file renamed away (writers
/// append to a new one meanwhile), read and removed.
pub fn take_reported(log: &Path) -> Vec<Stuck> {
    let taken = log.with_extension("taken");
    if std::fs::rename(log, &taken).is_err() {
        return Vec::new();
    }
    let text = std::fs::read_to_string(&taken).unwrap_or_default();
    std::fs::remove_file(&taken).ok();
    text.lines()
        .filter_map(|l| {
            let (at, path) = l.split_once('\t')?;
            Some(Stuck { at: at.parse().ok()?, path: path.to_string() })
        })
        .collect()
}

/// The newest (by modification time, which a rename keeps: the last written) of `path`'s asides in
/// its folder, any Mac's or process's, put aside within `ASIDE_KEPT`.
fn newest_aside(path: &Path) -> Option<PathBuf> {
    let prefix = format!("{}.", path.file_name()?.to_string_lossy());
    let now = std::time::SystemTime::now();
    std::fs::read_dir(path.parent()?)
        .ok()?
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with(&prefix) && n.ends_with(".aside.tmp")
        })
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            (aside_age(&m, now) <= ASIDE_KEPT).then_some((m.modified().ok()?, e.path()))
        })
        .max()
        .map(|(_, p)| p)
}

/// How long ago a file or folder was put aside: since its status last changed (a rename changes
/// it; its modification time is its content's), else its modification time.
fn aside_age(m: &std::fs::Metadata, now: std::time::SystemTime) -> std::time::Duration {
    #[cfg(unix)]
    let at = {
        use std::os::unix::fs::MetadataExt;
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(m.ctime().max(0) as u64)
    };
    #[cfg(not(unix))]
    let at = m.modified().unwrap_or(now);
    now.duration_since(at).unwrap_or_default()
}

/// Removes the asides (files or folders, `*.aside.tmp`) in folder `dir` put aside more than
/// `ASIDE_KEPT` ago, failures passed over (one still held: the next sweep). `prefix`: only names
/// starting with it. Run by every `write`, at most hourly a folder a process
/// (`sweep_hourly`), so the asides of a file rarely written still go.
pub fn sweep_asides(dir: &Path, prefix: &str, older: std::time::Duration) -> usize {
    sweep_where(dir, older, &|name, _| name.starts_with(prefix) && name.ends_with(".aside.tmp"))
}

/// Whether `name` is a temporary file a `write` or `copy` left (`call_tmp_name`'s
/// `<name>.<host>.<pid>.<n>.tmp`, or `tmp_name`'s `<name>.<host>.<pid>.tmp`: its
/// process ended, or its call was given up on, before its rename).
pub fn left_by_write(name: &str) -> bool {
    let Some(rest) = name.strip_suffix(".tmp") else { return false };
    let pid = rest.rsplit('.').next().unwrap_or_default();
    !name.ends_with(".aside.tmp") && !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit())
}

/// Removes what's in `dir` that `which` (its name, whether a folder) picks and that last changed
/// `older` ago or more; failures passed over. How many went.
fn sweep_where(dir: &Path, older: std::time::Duration, which: &dyn Fn(&str, bool) -> bool) -> usize {
    let now = std::time::SystemTime::now();
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // (Its type from the listing: a stat only for those picked.)
        if !which(&name, e.file_type().is_ok_and(|t| t.is_dir())) {
            continue;
        }
        let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };
        if aside_age(&m, now) < older {
            continue;
        }
        let r = if m.is_dir() { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
        n += r.is_ok() as usize;
    }
    n
}

/// `dir`'s day-old asides and temporary files its writes left (`left_by_write`: any Mac's or
/// process's, as the asides), removed when this process hasn't swept it within the hour: the
/// folder's writers sweep it (the pool's members folder, its members).
fn sweep_hourly(dir: &Path) {
    static SWEPT: std::sync::Mutex<Vec<(PathBuf, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
    let now = std::time::Instant::now();
    {
        let mut s = SWEPT.lock().unwrap();
        if s.iter().any(|(d, t)| d == dir && now.saturating_duration_since(*t) < std::time::Duration::from_secs(3600)) {
            return;
        }
        s.retain(|(d, _)| d != dir);
        s.push((dir.to_path_buf(), now));
    }
    sweep_where(dir, ASIDE_KEPT, &swept_hourly);
}

/// What `sweep_hourly` removes once old: asides, and files a write left.
fn swept_hourly(name: &str, folder: bool) -> bool {
    name.ends_with(".aside.tmp") || (!folder && left_by_write(name))
}

/// Copies `src` to `dst`, whole; the bytes copied.
pub fn copy(src: &Path, dst: &Path) -> Result<u64> {
    copy_timed(src, dst, &mut |_, _| {})
}

/// `copy`, `each` told the bytes as they're read, each read's with the time it took: a NAS file's
/// copy counts them as they come, the NAS's or this Mac's cache's (crate::nasfs's `copy_counter`).
pub fn copy_timed(src: &Path, dst: &Path, each: &mut dyn FnMut(u64, std::time::Duration)) -> Result<u64> {
    let tmp = call_tmp_name(dst);
    let r = (|| -> Result<u64> {
        let (mut n, mut want) = (0, 0);
        redone(&tmp, || {
            let from = std::fs::File::open(src)?;
            want = from.metadata()?.len();
            let mut to = std::fs::File::create(&tmp)?;
            n = std::io::copy(&mut Timed { r: from, each: &mut *each }, &mut to)?;
            to.sync_all()?;
            crate::sys::close(to, &tmp)
        })?;
        let got = std::fs::metadata(&tmp)?.len();
        ensure!(n == want && got == want, "{got} of {want} bytes copied");
        rename_or_aside(&tmp, dst)?;
        Ok(want)
    })();
    if r.is_err() {
        std::fs::remove_file(&tmp).ok();
    }
    r.with_context(|| format!("copy {} to {}", src.display(), dst.display()))
}

/// `copy`, `each` told the bytes as they're read (and written next): an upload to the NAS counts
/// them as they go (crate::nasfs's `copy_from_local`, task #990).
pub fn copy_told(src: &Path, dst: &Path, each: &mut dyn FnMut(u64)) -> Result<u64> {
    copy_timed(src, dst, &mut |k, _| each(k))
}

/// A reader telling `each` of the bytes each read gives and the time it took (`copy_timed`'s).
struct Timed<'a, R> {
    r: R,
    each: &'a mut dyn FnMut(u64, std::time::Duration),
}

impl<R: std::io::Read> std::io::Read for Timed<'_, R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let t = std::time::Instant::now();
        let k = self.r.read(b)?;
        if k > 0 {
            (self.each)(k as u64, t.elapsed());
        }
        Ok(k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Threads of one process writing the same file at once each use their own temporary file:
    /// all succeed and the file is one of the writes, whole.
    #[test]
    fn concurrent_writes_of_one_file_all_succeed() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.json");
        let bar = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for i in 0..8u8 {
                let (p, bar) = (&p, &bar);
                s.spawn(move || {
                    for _ in 0..50 {
                        bar.wait();
                        write(p, &[i; 4096]).unwrap();
                    }
                });
            }
        });
        let got = std::fs::read(&p).unwrap();
        assert!(got.len() == 4096 && got.iter().all(|b| *b == got[0]));
        // No temporary file left, and the sweep still knows one by its name (the call's number
        // after the pid), never the file itself.
        let names: Vec<String> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["x.json"]);
        let t = tmp_name(&p).with_extension("7.tmp");
        let t = t.file_name().unwrap().to_string_lossy();
        assert!(left_by_write(&t) && !left_by_write("x.json") && !left_by_write("x.json.aside.tmp"), "{t}");
    }

    /// A rename over a file held busy for good (as the NAS holds one another session left open)
    /// renames the held file aside and puts the new one in its place; the aside is removed, once
    /// it's no longer held, at a later fallback.
    #[test]
    fn a_rename_over_a_held_file_renames_it_aside() {
        use std::cell::RefCell;
        let d = tempfile::tempdir().unwrap();
        let to = d.path().join("m-1.json");
        std::fs::write(&to, b"old").unwrap();
        let held: RefCell<Vec<PathBuf>> = RefCell::new(vec![to.clone()]);
        let busy = || std::io::Error::from(std::io::ErrorKind::ResourceBusy);
        let over =
            |f: &Path, t: &Path| if held.borrow().iter().any(|p| p == t) { Err(busy()) } else { std::fs::rename(f, t) };
        let raw = |f: &Path, t: &Path| {
            let mut h = held.borrow_mut();
            if let Some(i) = h.iter().position(|p| p == f) {
                h[i] = t.to_path_buf(); // (the handle follows the file)
            }
            std::fs::rename(f, t)
        };
        let remove =
            |p: &Path| if held.borrow().iter().any(|h| h == p) { Err(busy()) } else { std::fs::remove_file(p) };
        let asides = std::sync::Mutex::new(Asides { held: Vec::new(), listed: None });
        let t0 = std::time::Instant::now();
        let tmp = d.path().join("a.tmp");
        std::fs::write(&tmp, b"new").unwrap();
        let aside = aside_with(&tmp, &to, &over, &raw, &remove, &asides, t0).unwrap().unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        assert_eq!(std::fs::read(&aside).unwrap(), b"old", "held, not removed");
        assert!(is_tmp(&aside));
        assert_eq!(asides.lock().unwrap().held, [aside.clone()]);
        // The next write isn't busy: a plain rename, the aside left for the next fallback.
        std::fs::write(&tmp, b"newer").unwrap();
        assert_eq!(aside_with(&tmp, &to, &over, &raw, &remove, &asides, t0).unwrap(), None);
        assert_eq!(std::fs::read(&to).unwrap(), b"newer");
        // Held again, the first aside let go: the fallback removes it.
        *held.borrow_mut() = vec![to.clone()];
        std::fs::write(&tmp, b"third").unwrap();
        let aside2 = aside_with(&tmp, &to, &over, &raw, &remove, &asides, t0).unwrap().unwrap();
        assert!(!aside.exists(), "freed aside removed");
        assert_eq!(asides.lock().unwrap().held, [aside2]);
        assert_eq!(std::fs::read(&to).unwrap(), b"third");
        // Another error isn't busy: no fallback.
        let gone = d.path().join("nope.tmp");
        assert!(aside_with(&gone, &d.path().join("x.json"), &|f, t| std::fs::rename(f, t), &raw, &remove, &asides, t0)
            .is_err());
        assert!(!d.path().join("x.json").exists());
    }

    /// Task #1593 review: a remove of a file another SMB session holds open (EBUSY, a Mac gone from
    /// the network with it open) renames it aside, or, that rename busy too, leaves it: never the
    /// caller's error. Gone already is none either; another error is.
    #[test]
    fn a_remove_of_a_held_file_renames_it_aside_or_leaves_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("fr.jsonl");
        let busy = |_: &Path| -> std::io::Result<()> { Err(std::io::Error::from(std::io::ErrorKind::ResourceBusy)) };
        let rename = |a: &Path, b: &Path| std::fs::rename(a, b);
        let busy2 = |_: &Path, _: &Path| -> std::io::Result<()> { Err(std::io::ErrorKind::ResourceBusy.into()) };
        let names = || -> Vec<String> {
            let mut v: Vec<String> =
                std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        };
        std::fs::write(&p, b"old").unwrap();
        // (Held: renamed aside, its name gone.)
        remove_aside_with(&p, &busy, &rename).unwrap();
        let left = names();
        assert!(
            !p.exists() && left.len() == 1 && left[0].starts_with("fr.jsonl.") && swept_hourly(&left[0], false),
            "{left:?}"
        );
        // (Held, its rename busy too: left where it is.)
        std::fs::write(&p, b"old").unwrap();
        remove_aside_with(&p, &busy, &busy2).unwrap();
        assert!(p.exists());
        // (Not held: removed; gone already: no error.)
        remove_aside_with(&p, &|p| std::fs::remove_file(p), &rename).unwrap();
        assert!(!p.exists());
        remove_aside_with(&p, &|p| std::fs::remove_file(p), &rename).unwrap();
        // (Another error: the caller's.)
        let denied = |_: &Path| -> std::io::Result<()> { Err(std::io::ErrorKind::PermissionDenied.into()) };
        assert_eq!(remove_aside_with(&p, &denied, &rename).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    }

    /// A read retries a busy file, waits out a missing one while an aside of it exists, then reads
    /// the newest aside; a file missing with no aside is missing at once.
    #[test]
    fn a_read_waits_out_busy_and_falls_back_to_the_newest_aside() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("manifest.json");
        let pause = std::time::Duration::ZERO;
        let tries = std::cell::Cell::new(0);
        let busy_twice = |q: &Path| {
            tries.set(tries.get() + 1);
            if tries.get() <= 2 {
                return Err(std::io::Error::from(std::io::ErrorKind::ResourceBusy));
            }
            std::fs::read(q)
        };
        std::fs::write(&p, b"m").unwrap();
        assert_eq!(retried_with(&p, &busy_twice, true, pause).unwrap(), b"m");
        assert_eq!(tries.get(), 3);
        // Busy for good: an error, once the tries are spent.
        let always = |_: &Path| -> std::io::Result<()> { Err(std::io::Error::from(std::io::ErrorKind::ResourceBusy)) };
        assert_eq!(retried_with(&p, &always, true, pause).unwrap_err().kind(), std::io::ErrorKind::ResourceBusy);
        // Missing, no aside: missing at once.
        std::fs::remove_file(&p).unwrap();
        tries.set(10);
        let counted = |q: &Path| {
            tries.set(tries.get() + 1);
            std::fs::read(q)
        };
        assert_eq!(retried_with(&p, &counted, true, pause).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert_eq!(tries.get(), 11);
        // Missing beside asides: the newest one's bytes, after the waits.
        let old = d.path().join("manifest.json.a.1.0.aside.tmp");
        let new = d.path().join("manifest.json.b.2.0.aside.tmp");
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&new, b"new").unwrap();
        let t = std::time::SystemTime::now();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(t - std::time::Duration::from_secs(60))
            .unwrap();
        std::fs::write(d.path().join("other.json.a.1.0.aside.tmp"), b"x").unwrap();
        assert_eq!(read_with_zero(&p), b"new");
        // A plain read (`read`, `retried`) never lists: missing is missing.
        let plain = retried_with(&p, &|q| std::fs::read(q), false, pause);
        assert_eq!(plain.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        // The file back (the writer's second rename landed): the file's bytes.
        std::fs::write(&p, b"m2").unwrap();
        assert_eq!(read_with_zero(&p), b"m2");
    }

    /// A sweep removes the asides (files and folders) put aside longer ago than its age, only those
    /// of its prefix, and keeps the younger ones and other files.
    #[test]
    fn a_sweep_removes_old_asides_only() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("m.json.a.1.0.aside.tmp"), b"x").unwrap();
        std::fs::create_dir_all(d.path().join("6-1-1.a.1.aside.tmp/sub")).unwrap();
        std::fs::write(d.path().join("6-1-1.a.1.aside.tmp/sub/f"), b"x").unwrap();
        std::fs::write(d.path().join("m.json"), b"x").unwrap();
        let hour = std::time::Duration::from_secs(3600);
        assert_eq!(sweep_asides(d.path(), "", hour), 0, "all younger than an hour");
        assert_eq!(sweep_asides(d.path(), "6-1-1.", std::time::Duration::ZERO), 1);
        assert!(!d.path().join("6-1-1.a.1.aside.tmp").exists());
        assert!(d.path().join("m.json.a.1.0.aside.tmp").exists(), "another prefix's kept");
        assert_eq!(sweep_asides(d.path(), "", std::time::Duration::ZERO), 1);
        assert!(d.path().join("m.json").exists());
    }

    /// The hourly sweep takes the temporary files writes left too (task #605: a members folder's
    /// heartbeats' from days before), not another program's or a folder.
    #[test]
    fn the_hourly_sweep_takes_writes_leftovers() {
        let d = tempfile::tempdir().unwrap();
        for f in ["m.json.Mac-mini.18643.tmp", "m.json.mac.5.0.aside.tmp", "m.json", "x.part", "notes.tmp", "a.b.tmp"] {
            std::fs::write(d.path().join(f), b"x").unwrap();
        }
        std::fs::create_dir_all(d.path().join("u.mac.7.tmp")).unwrap();
        assert_eq!(sweep_where(d.path(), std::time::Duration::from_secs(3600), &swept_hourly), 0, "all young");
        assert_eq!(sweep_where(d.path(), std::time::Duration::ZERO, &swept_hourly), 2);
        let mut left: Vec<String> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["a.b.tmp", "m.json", "notes.tmp", "u.mac.7.tmp", "x.part"]);
    }

    fn read_with_zero(p: &Path) -> Vec<u8> {
        retried_with(p, &|q| std::fs::read(q), true, std::time::Duration::ZERO).unwrap()
    }

    /// The second rename failing leaves the aside where it is (renaming it back could replace a
    /// newer file someone wrote meanwhile).
    #[test]
    fn a_failed_rename_after_the_aside_leaves_it() {
        let d = tempfile::tempdir().unwrap();
        let to = d.path().join("m.json");
        std::fs::write(&to, b"old").unwrap();
        let tries = std::cell::Cell::new(0);
        let over = |_: &Path, _: &Path| {
            tries.set(tries.get() + 1);
            Err(std::io::Error::from(if tries.get() == 1 {
                std::io::ErrorKind::ResourceBusy
            } else {
                std::io::ErrorKind::PermissionDenied
            }))
        };
        let raw = |f: &Path, t: &Path| {
            std::fs::rename(f, t)?;
            std::fs::write(f, b"newer").unwrap(); // (another write lands in between)
            Ok(())
        };
        let asides = std::sync::Mutex::new(Asides { held: Vec::new(), listed: None });
        let busy = |_: &Path| Err(std::io::Error::from(std::io::ErrorKind::ResourceBusy));
        assert!(aside_with(Path::new("x"), &to, &over, &raw, &busy, &asides, std::time::Instant::now()).is_err());
        assert_eq!(std::fs::read(&to).unwrap(), b"newer", "not replaced");
    }

    /// A fallback finds an earlier process's asides of the same file by a listing, at most once a
    /// minute, removes at most four a time, and remembers at most sixteen.
    #[test]
    fn asides_are_swept_bounded() {
        let d = tempfile::tempdir().unwrap();
        let to = d.path().join("m.json");
        for i in 0..30 {
            std::fs::write(d.path().join(format!("m.json.mac.{i}.0.aside.tmp")), b"x").unwrap();
        }
        std::fs::write(d.path().join("n.json.mac.1.0.aside.tmp"), b"x").unwrap();
        let count = || {
            std::fs::read_dir(d.path())
                .unwrap()
                .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("m.json."))
                .count()
        };
        let mut a = Asides { held: Vec::new(), listed: None };
        let t0 = std::time::Instant::now();
        let mine = d.path().join("m.json.me.1.0.aside.tmp");
        std::fs::write(&mine, b"x").unwrap();
        let rm = |p: &Path| std::fs::remove_file(p);
        a.sweep(&to, &mine, &rm, t0);
        assert_eq!(count(), 31 - 4, "four removed");
        assert_eq!(a.held.len(), ASIDES_KEPT, "kept bounded");
        // Within the minute: no listing, four more of those remembered.
        a.sweep(&to, &mine, &rm, t0 + std::time::Duration::from_secs(10));
        assert_eq!(count(), 31 - 8);
        // A minute on: listed again, the forgotten ones found.
        for i in 0..10 {
            a.sweep(&to, &mine, &rm, t0 + std::time::Duration::from_secs(70 * (i + 1)));
        }
        assert_eq!(count(), 0, "all removed in the end");
        assert!(a.held.is_empty());
        assert!(d.path().join("n.json.mac.1.0.aside.tmp").exists(), "another file's asides left");
    }

    #[test]
    fn a_write_writes_whole() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("m.json");
        write(&p, b"a").unwrap();
        write(&p, b"bb").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"bb");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1, "no temporary file left");
    }

    /// Task #1142: a whole write or copy whose temporary file's close fails as the share's for a
    /// moment is written again, WRITE_TRIES writes at most; another close error fails it at once.
    /// Either way nothing but the file is left.
    #[test]
    fn a_whole_write_whose_close_fails_is_written_again() {
        use crate::sys::close_fault::fail;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("m.json");
        let f = fail(d.path(), libc::ETIMEDOUT, WRITE_TRIES - 1);
        write(&p, b"abc").unwrap();
        assert_eq!((f.failed(), std::fs::read(&p).unwrap()), (WRITE_TRIES - 1, b"abc".to_vec()));
        drop(f);
        let f = fail(d.path(), libc::EIO, WRITE_TRIES);
        assert!(write(&p, b"de").is_err());
        assert_eq!((f.failed(), std::fs::read(&p).unwrap()), (WRITE_TRIES, b"abc".to_vec()));
        drop(f);
        let src = d.path().join("src");
        std::fs::write(&src, b"copied").unwrap();
        let (f, q) = (fail(&d.path().join("c"), libc::ETIMEDOUT, 1), d.path().join("c"));
        std::fs::create_dir(&q).unwrap();
        copy(&src, &q.join("x")).unwrap();
        assert_eq!((f.failed(), std::fs::read(q.join("x")).unwrap()), (1, b"copied".to_vec()));
        drop(f);
        let f = fail(d.path(), libc::ENOSPC, 3);
        assert!(write(&p, b"fg").is_err());
        assert_eq!(f.failed(), 1, "not written again");
        drop(f);
        let mut names: Vec<_> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["c", "m.json", "src"], "no temporary file left");
    }

    /// Threads of one process copying to the same file at once each use their own temporary file:
    /// all succeed, the copy is one of the sources whole, and no temporary file is left.
    #[test]
    fn concurrent_copies_to_one_file_all_succeed() {
        let d = tempfile::tempdir().unwrap();
        let srcs: Vec<PathBuf> = (0..8u8)
            .map(|i| {
                let p = d.path().join(format!("s{i}.bin"));
                std::fs::write(&p, [i; 4096]).unwrap();
                p
            })
            .collect();
        let q = d.path().join("q.bin");
        let bar = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for src in &srcs {
                let (q, bar) = (&q, &bar);
                s.spawn(move || {
                    for _ in 0..50 {
                        bar.wait();
                        assert_eq!(copy(src, q).unwrap(), 4096);
                    }
                });
            }
        });
        let got = std::fs::read(&q).unwrap();
        assert!(got.len() == 4096 && got.iter().all(|b| *b == got[0]));
        let left = std::fs::read_dir(d.path()).unwrap().filter(|e| is_tmp(&e.as_ref().unwrap().path())).count();
        assert_eq!(left, 0);
        let t = call_tmp_name(&q);
        assert!(left_by_write(&t.file_name().unwrap().to_string_lossy()), "{}", t.display());
    }

    #[test]
    fn copies_whole() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.bin");
        write(&p, b"abc").unwrap();
        let q = d.path().join("b.bin");
        assert_eq!(copy(&p, &q).unwrap(), 3);
        assert_eq!(std::fs::read(&q).unwrap(), b"abc");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2, "no temporary file left");
        assert!(is_tmp(&tmp_name(&p)) && !is_tmp(&p));
        assert!(copy(&d.path().join("none"), &d.path().join("c")).is_err());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2);
    }
}
