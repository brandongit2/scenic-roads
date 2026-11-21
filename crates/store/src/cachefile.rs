//! The build agent's caches, read and written through one accessor (docs/building.md §2, Room on the
//! disk), so room-making may delete any file of them no job uses, at any moment, mid-job too.
//!
//! - A job holds each cache file it uses (`hold`): opened, with a shared advisory lock (`flock`
//!   LOCK_SH) on it, kept until the process ends or lets it go (`release_before`). Children that open
//!   it by name (osmium, the Python steps, scenic-metrics) are covered: the lock is on the file
//!   itself, whoever holds it. A file that isn't there is filled first (`refill`: from the NAS, or
//!   wherever that cache fills from), so a file deleted wrongly costs a fetch, never a failure.
//! - A folder staged as links to cache files (a z6 tile's roadside buildings) is read through its
//!   links by whatever reads the folder, for as long as it's kept: the files its links name are held
//!   with it (`hold_links`, until its `Linked` is dropped), whatever the process lets go of meanwhile.
//! - Room-making deletes a file only with an exclusive lock taken without waiting (`try_remove`:
//!   LOCK_EX|LOCK_NB), its name checked to still be that file, and unlinked while it's held; a file
//!   in use is skipped. Whether a file is in use (`held_by_job`, the caches' counts) is asked
//!   without a lock, so a count running beside a freeing never makes it skip one.
//! - Nothing in the caches is renamed over another file: a file is made by a temporary name, held
//!   from the start, and given its name only if the name is free (`create`), so a name, once there,
//!   names that file until it's deleted under the exclusive lock.
//!
//! The race (a job's "open, then lock" against a deleter's "lock exclusively, then unlink"): a job
//! that opened a file a deleter then unlinked takes its shared lock on a file with no name left
//! (`nlink` 0), lets it go and looks again (`hold`'s loop): it fills it again. A job never ends up
//! holding a name that's gone. (Deleting an open file is safe on macOS anyway: its bytes stay until
//! it's closed, and free nothing until then.)
//!
//! (A child process being started has copies of its parent's open files, their locks with them,
//! until it starts its program: so the deletes wait for this process's children being started
//! (store::spawn's `no_child_starting`), and a file only this process let go of is never passed
//! over as in use.)
//!
//! A cache file read whole at once (a raw terrain tile) is locked only while it's read (`read`).
//! Folders go file by file, then empty folders (`remove_tree`). On WebAssembly (no locks, no
//! deleter) it only reads and fills.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// What `try_remove` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removed {
    /// Deleted: its bytes (freed once no one has it open).
    Freed(u64),
    /// A job uses it (or it's a link, or it can't be opened to lock): it stays.
    InUse,
    /// It isn't there (any more).
    Gone,
}

/// A process's held files: by (device, inode), the open file (its lock with it), when it was held
/// (`mark`'s count) and its name.
struct Held {
    files: HashMap<(u64, u64), (File, u64, PathBuf)>,
    warned: bool,
}

fn held() -> &'static Mutex<Held> {
    static H: OnceLock<Mutex<Held>> = OnceLock::new();
    H.get_or_init(|| {
        raise_limit();
        Mutex::new(Held { files: HashMap::new(), warned: false })
    })
}

static GEN: AtomicU64 = AtomicU64::new(1);
static TMP: AtomicU64 = AtomicU64::new(0);

/// The bytes this process has added to the caches (each file it made, `publish`, at its size):
/// what a job's disk use is counted by (docs/pool.md §7.7: the accessors that write a job's files
/// count it; its step notes it per target, `written`).
static WRITTEN: AtomicU64 = AtomicU64::new(0);

/// The environment variable naming a file this process keeps its `written` bytes in, rewritten as
/// they pass each `WRITTEN_STEP` (a few small local writes a job): the agent's sampler reads it, to
/// see a job's disk growing while it runs.
pub const WRITTEN_ENV: &str = "SCENIC_WRITTEN";
/// How far the bytes written go between rewrites of `WRITTEN_ENV`'s file.
const WRITTEN_STEP: u64 = 64 << 20;

/// The bytes this process has added to the caches so far (`WRITTEN`).
pub fn written() -> u64 {
    WRITTEN.load(Ordering::Relaxed)
}

/// Counts `n` bytes added to the caches; their total kept in `WRITTEN_ENV`'s file as it passes each
/// step.
fn count_written(n: u64) {
    let before = WRITTEN.fetch_add(n, Ordering::Relaxed);
    let after = before + n;
    if before / WRITTEN_STEP != after / WRITTEN_STEP {
        if let Some(p) = std::env::var_os(WRITTEN_ENV) {
            std::fs::write(p, after.to_string()).ok();
        }
    }
}

/// The bytes written as a file named by `WRITTEN_ENV` says (0: none, or unreadable).
pub fn read_written(p: &Path) -> u64 {
    std::fs::read_to_string(p).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

/// The open files this process allows itself (RLIMIT_NOFILE, raised once to what the system allows).
static LIMIT: AtomicU64 = AtomicU64::new(256);

/// Raises this process's open-file limit to its hard limit (macOS: at most OPEN_MAX, 10240).
fn raise_limit() {
    #[cfg(unix)]
    unsafe {
        let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) == 0 {
            let want = if cfg!(target_os = "macos") { r.rlim_max.min(10240) } else { r.rlim_max };
            if want > r.rlim_cur {
                let n = libc::rlimit { rlim_cur: want, rlim_max: r.rlim_max };
                if libc::setrlimit(libc::RLIMIT_NOFILE, &n) == 0 {
                    r.rlim_cur = want;
                }
            }
            LIMIT.store(r.rlim_cur, Ordering::Relaxed);
        }
    }
}

/// The files a process holds at most: a quarter of its open-file limit. Past it the earliest held
/// go (said once): a job that holds that many should hold them in turns (`mark`, `release_before`).
pub fn cap() -> usize {
    held();
    (LIMIT.load(Ordering::Relaxed) / 4).max(32) as usize
}

/// This process's open-file limit, raised once to what the system allows (`raise_limit`).
pub fn open_files_limit() -> u64 {
    held();
    LIMIT.load(Ordering::Relaxed)
}

/// A point in this process's holding: files held from now on are after it (`release_before`).
pub fn mark() -> u64 {
    GEN.fetch_add(1, Ordering::Relaxed)
}

/// Lets go of the files held before `mark` (and not held again since): a job done with them (a
/// unit's, once the next is under way). Room-making may delete them now.
pub fn release_before(mark: u64) {
    held().lock().unwrap().files.retain(|_, f| f.1 >= mark);
}

/// Lets go of the file at `path`, when this process holds it.
pub fn release(path: &Path) {
    if let Ok(m) = std::fs::metadata(path) {
        held().lock().unwrap().files.remove(&id(&m));
    }
}

/// The attempts a step racing room-making gets: as many as 30 s allow, each after the 8th a
/// millisecond or more later (to 50 ms). Counted spins alone ran out under load, while the deleter
/// that took the folder or file each time sat descheduled mid-delete (an APFS folder being
/// removed gives EINVAL until it's gone).
fn tries() -> impl Iterator<Item = ()> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    (0u32..).map_while(move |n| {
        if n >= 8 {
            if std::time::Instant::now() >= end {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(u64::from((n - 7).min(50))));
        }
        Some(())
    })
}

/// EINVAL's number.
fn libc_einval() -> i32 {
    #[cfg(unix)]
    return libc::EINVAL;
    #[cfg(not(unix))]
    22
}

/// `e`, saying what was done to which file.
fn with(e: io::Error, what: &str, p: &Path) -> io::Error {
    io::Error::new(e.kind(), format!("{what} {}: {e}", p.display()))
}

#[cfg(unix)]
fn id(m: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino())
}

#[cfg(not(unix))]
fn id(_: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

#[cfg(unix)]
fn links(m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    m.nlink()
}

#[cfg(not(unix))]
fn links(_: &std::fs::Metadata) -> u64 {
    1
}

#[cfg(unix)]
fn lock(f: &File, how: libc::c_int) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    loop {
        // SAFETY: flock on a descriptor we own.
        if unsafe { libc::flock(f.as_raw_fd(), how) } == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// Whether open file `f` has a lock on it, shared or exclusive, of any process (this one's through
/// another descriptor too), asked without taking one: F_GETLK for an exclusive lock of the whole
/// file, which on macOS meets `flock`'s locks as it meets `fcntl`'s (the kernel keeps them as one).
/// An error where it can't be asked: smbfs (the NAS's share) refuses F_GETLK (ENOTSUP), and
/// `held_by_job` takes that as held.
#[cfg(unix)]
fn locked(f: &File) -> io::Result<bool> {
    use std::os::unix::io::AsRawFd;
    // SAFETY: a plain C struct, all zero a valid value (the whole file from its start).
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_WRLCK;
    fl.l_whence = libc::SEEK_SET as i16;
    loop {
        // SAFETY: fcntl on a descriptor we own, with a flock struct it fills in.
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &mut fl) } == 0 {
            return Ok(fl.l_type != libc::F_UNLCK);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// Opens `path` with a shared lock: the file, when its name still names it once locked; None when
/// it isn't there, or was deleted meanwhile (look again).
fn open_shared(path: &Path) -> io::Result<Option<File>> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(with(e, "open", path)),
    };
    #[cfg(unix)]
    lock(&f, libc::LOCK_SH).map_err(|e| with(e, "lock", path))?;
    let m = f.metadata()?;
    // (Deleted while it was being locked: no name left, or its name another file's now.)
    if links(&m) == 0 || std::fs::metadata(path).map(|n| id(&n)).ok() != Some(id(&m)) {
        return Ok(None);
    }
    Ok(Some(f))
}

/// Keeps `f` (`path`'s) held by this process.
fn keep(f: File, path: &Path) -> io::Result<()> {
    let m = f.metadata()?;
    let g = GEN.fetch_add(1, Ordering::Relaxed);
    let cap = cap();
    let mut h = held().lock().unwrap();
    h.files.insert(id(&m), (f, g, path.to_path_buf()));
    if h.files.len() > cap {
        // (The earliest held let go: a job past its cap. Said once.)
        let mut gens: Vec<u64> = h.files.values().map(|f| f.1).collect();
        gens.sort_unstable();
        let cut = gens[h.files.len() - cap * 3 / 4];
        if !h.warned {
            eprintln!("cache: this process holds {} cache files, past its cap of {cap}: the earliest let go (room-making may delete them; they're filled again if read through the accessor)", h.files.len());
            h.warned = true;
        }
        h.files.retain(|_, f| f.1 >= cut);
    } else if h.files.len() > cap * 4 / 5 && !h.warned {
        eprintln!("cache: this process holds {} cache files, near its cap of {cap}", h.files.len());
        h.warned = true;
    }
    Ok(())
}

/// Marks a cache file used now (its modification time: room-making deletes the least recently
/// used first). Failure costs only that order.
pub fn touch(path: &Path) {
    if let Ok(f) = File::options().append(true).open(path) {
        f.set_modified(std::time::SystemTime::now()).ok();
    }
}

/// Holds the cache file at `path` (shared lock, until the process ends or `release_before`),
/// filled first by `refill` when it isn't there (`create`); marked used. Its name, as given.
pub fn hold(path: &Path, refill: &mut dyn FnMut(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    for _ in tries() {
        if let Some(f) = open_shared(path)? {
            keep(f, path)?;
            touch(path);
            return Ok(path.to_path_buf());
        }
        if !path.exists() {
            create(path, refill)?;
        }
    }
    Err(io::Error::other(format!("{}: deleted each time it was opened", path.display())))
}

/// Holds the cache file at `path` when it's there (as `hold`, nothing filled): None when it isn't.
pub fn hold_existing(path: &Path) -> io::Result<Option<PathBuf>> {
    hold_there(path, true)
}

/// `hold_existing`, not marked used: a file of a folder this process doesn't own, read under its
/// owner's locking (the app's mirror, store::mirror, whose deletes take the exclusive lock).
pub fn hold_untouched(path: &Path) -> io::Result<Option<PathBuf>> {
    hold_there(path, false)
}

fn hold_there(path: &Path, mark_used: bool) -> io::Result<Option<PathBuf>> {
    let Some(f) = open_there(path)? else { return Ok(None) };
    keep(f, path)?;
    if mark_used {
        touch(path);
    }
    Ok(Some(path.to_path_buf()))
}

/// `path`'s file with a shared lock (`open_shared`, again while a deleter races it): None when it
/// isn't there.
fn open_there(path: &Path) -> io::Result<Option<File>> {
    for _ in tries() {
        match open_shared(path)? {
            Some(f) => return Ok(Some(f)),
            None if !path.exists() => return Ok(None),
            None => {}
        }
    }
    Err(io::Error::other(format!("{}: deleted each time it was opened", path.display())))
}

/// The files the links of a folder name, held (each its own shared lock) until this is dropped:
/// `hold_links`.
pub struct Linked {
    _files: Vec<File>,
}

/// Holds the file each link in folders `dirs` (and their subfolders) names, marked used, for as
/// long as the `Linked` is kept: a folder staged as links into the caches stays readable through
/// them, whatever this process lets go of meanwhile (`release_before`). A folder that isn't there
/// has none. An error when a link names a file that isn't there: the folder is to be staged again.
pub fn hold_links(dirs: &[&Path]) -> io::Result<Linked> {
    fn walk(d: &Path, top: bool, files: &mut Vec<File>) -> io::Result<()> {
        let es = match std::fs::read_dir(d) {
            Ok(es) => es,
            Err(e) if top && e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(with(e, "list", d)),
        };
        for e in es {
            let e = e.map_err(|x| with(x, "list", d))?;
            let p = e.path();
            let t = e.file_type().map_err(|x| with(x, "stat", &p))?;
            if t.is_dir() {
                walk(&p, false, files)?;
            } else if t.is_symlink() {
                let f = open_there(&p)?.ok_or_else(|| {
                    let to = std::fs::read_link(&p).unwrap_or_default();
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("{} links to {}, which isn't there", p.display(), to.display()),
                    )
                })?;
                touch(&p);
                files.push(f);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    for d in dirs {
        walk(d, true, &mut files)?;
    }
    Ok(Linked { _files: files })
}

/// The bytes of the cache file at `path`, read under a shared lock (let go once read: a file read
/// whole at once, as a raw tile); None when it isn't there.
pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    for _ in tries() {
        match open_shared(path)? {
            Some(mut f) => {
                let mut b = Vec::new();
                f.read_to_end(&mut b)?;
                crate::range::count_local(b.len() as u64);
                return Ok(Some(b));
            }
            None if !path.exists() => return Ok(None),
            None => {}
        }
    }
    Err(io::Error::other(format!("{}: deleted each time it was opened", path.display())))
}

/// A cache file mapped read-only (`map`), held while the mapping lives: its shared lock, as `hold`'s,
/// goes with its descriptor, so room-making leaves it until it's dropped. Its pages are the file
/// cache's, not the process's own memory (a footprint leaves them out; macOS drops them under
/// pressure and reads them again as they're asked), one copy for every process mapping the file.
pub struct Mapped {
    map: memmap2::Mmap,
    _file: File,
}

impl Mapped {
    pub fn bytes(&self) -> &[u8] {
        &self.map
    }
}

/// The cache file at `path` mapped (`Mapped`): a large file read in place, never copied into the
/// process (the regions' coverage, task #1109); None when it isn't there. Not marked used: its
/// folder isn't one room-making empties by use (the coverage's is kept, docs/macs.md). Safe because a cache file's bytes never change
/// once it has its name (`create`: made under a temporary name, never renamed over, never written
/// again; a delete unlinks it, its pages kept while it's mapped). Only on this Mac's own disk: a
/// file on a network filesystem is an `Unsupported` error, never mapped (a mapped NAS file's page
/// fault is a SIGBUS when the share drops, crate::range).
pub fn map(path: &Path) -> io::Result<Option<Mapped>> {
    for _ in tries() {
        match open_shared(path)? {
            Some(file) => {
                if let Some(fs) = crate::range::network_fs(&file).map_err(|e| with(e, "statfs", path))? {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        format!("{} is on a network filesystem ({fs}): never mapped", path.display()),
                    ));
                }
                // SAFETY: the file's bytes don't change while it's mapped (above).
                let map = unsafe { memmap2::Mmap::map(&file) }.map_err(|e| with(e, "map", path))?;
                crate::range::count_local(map.len() as u64);
                return Ok(Some(Mapped { map, _file: file }));
            }
            None if !path.exists() => return Ok(None),
            None => {}
        }
    }
    Err(io::Error::other(format!("{}: deleted each time it was opened", path.display())))
}

/// The making of cache file `path` held by this process among the Mac's (`making`): an exclusive
/// lock on `<path>.making` beside it, let go when dropped. (The lock file stays, empty: a sweep of
/// its folder may delete it once no one holds it, as each read of the kept coverage does.)
pub struct Making {
    _file: File,
}

/// Waits until no other process of the Mac is making cache file `path`, then holds its making
/// (`Making`): for a file each process would otherwise make itself at once, at a cost its memory
/// isn't booked for (the regions' coverage, task #1109's review). The caller looks for `path` again
/// once it holds it: the one before may have made it.
pub fn making(path: &Path) -> io::Result<Making> {
    let lock_path = path.with_file_name(format!(
        "{}.making",
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    ));
    for _ in tries() {
        if let Some(d) = lock_path.parent() {
            make_dir(d)?;
        }
        let f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| with(e, "open", &lock_path))?;
        #[cfg(unix)]
        lock(&f, libc::LOCK_EX).map_err(|e| with(e, "lock", &lock_path))?;
        // (Deleted while this waited for it, by a sweep once the one before let go:
        // a lock on a file with no name, while a process coming after locks the one now named.
        // Taken again on the file the name names.)
        let m = f.metadata()?;
        if links(&m) > 0 && std::fs::metadata(&lock_path).map(|n| id(&n)).ok() == Some(id(&m)) {
            return Ok(Making { _file: f });
        }
    }
    Err(io::Error::other(format!("{}: deleted each time it was locked", lock_path.display())))
}

/// The bytes the caches hold under `dir` of the entries whose names start with `prefix` (all of
/// them: ""), folders walked, temporary files (`tmp_of`'s, a copy not yet in place) left out; 0 when
/// it isn't there. Reads only sizes, never a file.
pub fn bytes_of(dir: &Path, prefix: &str) -> u64 {
    fn walk(p: &Path, n: &mut u64) {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let name = e.file_name();
            if name.to_string_lossy().ends_with(".tmp") {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => walk(&e.path(), n),
                Ok(_) => *n += e.metadata().map_or(0, |m| m.len()),
                Err(_) => {}
            }
        }
    }
    let mut n = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with(prefix) || name.ends_with(".tmp") {
            continue;
        }
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(&e.path(), &mut n),
            Ok(_) => n += e.metadata().map_or(0, |m| m.len()),
            Err(_) => {}
        }
    }
    n
}

/// A temporary name beside `path`, this process's own: `<name>.<pid>.<n>.tmp`.
pub fn tmp_of(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.{}.{}.tmp", crate::sys::pid(), TMP.fetch_add(1, Ordering::Relaxed)))
}

/// Makes folder `d` of the caches (and those above it), as `create_dir_all`, but made again when
/// room-making takes one, empty, as it's made (which `create_dir_all` gives up on: EEXIST, ENOENT,
/// or as it goes on macOS, EINVAL).
/// Any other error (a full disk, no permission, a file in the way) is returned at once.
pub fn make_dir(d: &Path) -> io::Result<()> {
    for _ in tries() {
        if make_once(d)? {
            return Ok(());
        }
    }
    Err(with(io::Error::other("taken each time it was made"), "make", d))
}

/// One try of `make_dir`: true when `d` is there, false when room-making raced it (try again), the
/// error when it's another.
fn make_once(d: &Path) -> io::Result<bool> {
    match std::fs::create_dir_all(d) {
        Ok(()) => Ok(true),
        Err(_) if d.is_dir() => Ok(true),
        Err(e)
            if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::AlreadyExists)
                || e.raw_os_error() == Some(libc_einval()) =>
        {
            Ok(false)
        }
        Err(e) => Err(with(e, "make", d)),
    }
}

/// A temporary file beside cache file `path` (`tmp_of`), made and locked (shared) at once, so
/// room-making never takes it while it's written: its name and the file (read and write). The
/// folder is made (again, if room-making took it meanwhile). Named with `publish`, or deleted.
pub fn scratch(path: &Path) -> io::Result<(PathBuf, File)> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut last = String::new();
    for _ in tries() {
        // (A folder room-making takes as it's made, empty: made again.)
        if !make_once(dir)? {
            last = format!(" (make {}: taken as it was made)", dir.display());
            continue;
        }
        let tmp = tmp_of(path);
        let f = match File::options().read(true).write(true).create_new(true).open(&tmp) {
            Ok(f) => f,
            // (Its folder taken meanwhile: gone, or, as it goes, EINVAL on macOS.)
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc_einval()) => {
                last = format!(" (make {}: {e})", tmp.display());
                continue;
            }
            Err(e) => return Err(with(e, "make", &tmp)),
        };
        #[cfg(unix)]
        lock(&f, libc::LOCK_SH)?;
        // (Taken between its making and its lock: another made.)
        if links(&f.metadata()?) == 0 {
            continue;
        }
        return Ok((tmp, f));
    }
    Err(io::Error::other(format!("{}: no temporary file could be kept beside it{last}", path.display())))
}

/// Gives scratch file `tmp` (its open file `f`, from `scratch`) the name `path` if that's free
/// (another process's copy made meanwhile wins: this one goes), held by this process (as `hold`);
/// the temporary name goes either way. (A writer that put another file at `tmp`: that one.)
pub fn publish(f: File, tmp: &Path, path: &Path) -> io::Result<()> {
    publish_counted(f, tmp, path, true)
}

/// `publish`, its bytes counted as this process's (`written`) when `count`.
fn publish_counted(f: File, tmp: &Path, path: &Path, count: bool) -> io::Result<()> {
    let r = (|| -> io::Result<()> {
        let f = match std::fs::metadata(tmp) {
            Ok(m) if id(&m) == id(&f.metadata()?) => f,
            Ok(_) => open_shared(tmp)?
                .ok_or_else(|| io::Error::other(format!("{}: gone as it was written", tmp.display())))?,
            Err(e) => return Err(e),
        };
        match std::fs::hard_link(tmp, path) {
            Ok(()) => {
                if count {
                    count_written(f.metadata().map(|m| m.len()).unwrap_or(0));
                }
                keep(f, path)
            }
            // (Another copy made meanwhile: that one's used.)
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(with(e, "name", path)),
        }
    })();
    std::fs::remove_file(tmp).ok();
    r
}

/// Makes the cache file at `path` when it isn't there: a scratch file beside it (`scratch`), written
/// by `fill` in place (it may truncate and rewrite it, never rename another file onto it: a writer
/// that does is followed to its file), then named (`publish`).
pub fn create(path: &Path, fill: &mut dyn FnMut(&Path) -> io::Result<()>) -> io::Result<()> {
    let (tmp, f) = scratch(path)?;
    if let Err(e) = fill(&tmp) {
        std::fs::remove_file(&tmp).ok();
        return Err(with(e, "fill", &tmp));
    }
    publish(f, &tmp, path)
}

/// Locks open cache file `f` shared, as `scratch` does: one a job writes under a name of its own
/// (a spool), which room-making then leaves.
pub fn lock_shared(f: &File) -> io::Result<()> {
    #[cfg(unix)]
    lock(f, libc::LOCK_SH)?;
    #[cfg(not(unix))]
    let _ = f;
    Ok(())
}

/// Makes the cache file at `path` with bytes `b` when it isn't there, not held after (a small file
/// read whole when it's read: a raw tile, a "none there" marker).
pub fn put(path: &Path, b: &[u8]) -> io::Result<()> {
    create_bytes(path, b)?;
    release(path);
    Ok(())
}

/// Makes the cache file at `path` with bytes `b` when it isn't there (`create`).
pub fn create_bytes(path: &Path, b: &[u8]) -> io::Result<()> {
    create(path, &mut |t| {
        use std::io::Write;
        let mut f = File::options().write(true).truncate(true).open(t)?;
        f.write_all(b)
    })
}

/// `put`, not counted as this process's disk (`written`): a file made only into the room past the
/// owner's room target, which room-making frees as any other (the fetcher's kept ranges,
/// buildstore::fetch::kept). A job's disk is what it needs; this it never needs, so it never
/// raises what a job is granted.
pub fn put_spare(path: &Path, b: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let (tmp, mut f) = scratch(path)?;
    if let Err(e) = f.write_all(b) {
        std::fs::remove_file(&tmp).ok();
        return Err(with(e, "fill", &tmp));
    }
    publish_counted(f, &tmp, path, false)?;
    release(path);
    Ok(())
}

/// Deletes the cache file at `path` unless a job holds it (an exclusive lock, not waited for; the
/// name checked to still be that file; unlinked while locked). Never through a link.
pub fn try_remove(path: &Path) -> Removed {
    #[cfg(unix)]
    return crate::spawn::no_child_starting(|| {
        use std::os::unix::fs::OpenOptionsExt;
        let f = match File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Removed::Gone,
            // (A link, or not to be opened: left.)
            Err(_) => return Removed::InUse,
        };
        let Ok(m) = f.metadata() else { return Removed::InUse };
        if !m.is_file() {
            return Removed::InUse;
        }
        if lock(&f, libc::LOCK_EX | libc::LOCK_NB).is_err() {
            return Removed::InUse;
        }
        match std::fs::symlink_metadata(path) {
            Ok(n) if id(&n) == id(&m) => {}
            Ok(_) => return Removed::InUse,
            Err(_) => return Removed::Gone,
        }
        match std::fs::remove_file(path) {
            Ok(()) => Removed::Freed(m.len()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Removed::Gone,
            Err(_) => Removed::InUse,
        }
    });
    #[cfg(not(unix))]
    match std::fs::metadata(path) {
        Ok(m) => std::fs::remove_file(path).map_or(Removed::InUse, |_| Removed::Freed(m.len())),
        Err(_) => Removed::Gone,
    }
}

/// Whether a job holds the cache file at `path` now, so `try_remove` would leave it: a lock on it,
/// any (a job's shared one; an exclusive one is a freeing's, a moment, or a making's), as
/// `try_remove`'s exclusive one would meet. Asked without taking one (#1491: `fcntl`'s F_GETLK,
/// which on macOS sees `flock`'s locks), so a freeing beside a count never meets the count's own.
/// Where F_GETLK can't be asked (smbfs, the NAS's share: ENOTSUP), held: Some(true).
/// Some(false): no job holds it (not there either). None: a link, or a file not to be opened, which
/// `try_remove` leaves too though no job holds it, and no job's end lets go (`in_use` counts it in
/// use).
pub fn held_by_job(path: &Path) -> Option<bool> {
    #[cfg(unix)]
    return crate::spawn::no_child_starting(|| {
        use std::os::unix::fs::OpenOptionsExt;
        match File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
            Ok(f) => Some(locked(&f).unwrap_or(true)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(false),
            Err(_) => None,
        }
    });
    #[cfg(not(unix))]
    {
        let _ = path;
        Some(false)
    }
}

/// Whether `try_remove` would leave the cache file at `path` now: a job holds it, or it's a link
/// or a file not to be opened (`held_by_job`). Not there: not in use.
pub fn in_use(path: &Path) -> bool {
    held_by_job(path) != Some(false)
}

/// Deletes the cache files at `paths` together, or none: each locked exclusively first (not
/// waited for), all unlinked only when every one could be (a set whose files mean something only
/// together: the DEM seed). Their bytes when deleted; None when one is in use.
pub fn try_remove_all(paths: &[PathBuf]) -> Option<u64> {
    #[cfg(unix)]
    return crate::spawn::no_child_starting(|| {
        use std::os::unix::fs::OpenOptionsExt;
        let mut locked = Vec::new();
        for p in paths {
            let f = match File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            let m = f.metadata().ok()?;
            if !m.is_file() || lock(&f, libc::LOCK_EX | libc::LOCK_NB).is_err() {
                return None;
            }
            if std::fs::symlink_metadata(p).ok().map(|n| id(&n)) != Some(id(&m)) {
                return None;
            }
            locked.push((f, m.len(), p));
        }
        let mut n = 0;
        for (_, len, p) in &locked {
            if std::fs::remove_file(p).is_ok() {
                n += len;
            }
        }
        Some(n)
    });
    #[cfg(not(unix))]
    Some(
        paths
            .iter()
            .map(|p| match try_remove(p) {
                Removed::Freed(n) => n,
                _ => 0,
            })
            .sum(),
    )
}

/// Deletes a damaged cache file a job found (cut short: no use to anyone), so it's filled again:
/// with the exclusive lock when it can be had within seconds (a deleter's is momentary), else
/// anyway (another job holding it holds bytes no one can use: its own open file stays readable).
/// This process's own hold on it goes first. Only while its name still names the file looked at.
pub fn discard(path: &Path) {
    release(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let Ok(f) = File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) else {
            return;
        };
        let Ok(m) = f.metadata() else { return };
        let t = std::time::Instant::now();
        while lock(&f, libc::LOCK_EX | libc::LOCK_NB).is_err() && t.elapsed() < std::time::Duration::from_secs(3) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if std::fs::symlink_metadata(path).ok().map(|n| id(&n)) == Some(id(&m)) {
            std::fs::remove_file(path).ok();
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::remove_file(path).ok();
    }
}

/// What `remove_tree` did: the bytes freed, and those left (in use, or not to be deleted).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    pub freed: u64,
    pub left: u64,
}

/// Deletes the files under folder `dir` that no job holds (`try_remove`; nothing through a link),
/// then the folders left empty; a file, alone.
pub fn remove_tree(dir: &Path) -> Tree {
    let mut t = Tree::default();
    let Ok(m) = std::fs::symlink_metadata(dir) else { return t };
    if m.file_type().is_symlink() {
        return t;
    }
    if !m.is_dir() {
        match try_remove(dir) {
            Removed::Freed(n) => t.freed += n,
            Removed::InUse => t.left += m.len(),
            Removed::Gone => {}
        }
        return t;
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let s = remove_tree(&e.path());
        t.freed += s.freed;
        t.left += s.left;
    }
    std::fs::remove_dir(dir).ok();
    t
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// An error that isn't room-making's race (a file where a folder goes: ENOTDIR) is returned at
    /// once, not retried for `tries`' 30 s.
    #[test]
    fn a_folder_that_cant_be_made_fails_at_once() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("f"), b"").unwrap();
        let t = std::time::Instant::now();
        assert!(make_dir(&d.path().join("f/a")).is_err());
        assert!(scratch(&d.path().join("f/a/b.bin")).is_err());
        crate::testkit::ended_before(t, std::time::Duration::from_secs(30), "failed without retrying");
    }

    #[test]
    fn a_held_file_stays_and_one_let_go_goes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b.bin");
        let mut fills = 0;
        let mut fill = |t: &Path| {
            fills += 1;
            std::fs::write(t, b"bytes")
        };
        hold(&p, &mut fill).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"bytes");
        assert_eq!(try_remove(&p), Removed::InUse);
        assert!(p.exists());
        release(&p);
        assert_eq!(try_remove(&p), Removed::Freed(5));
        assert_eq!(try_remove(&p), Removed::Gone);
        // Wrongly deleted: filled again when next held.
        hold(&p, &mut fill).unwrap();
        assert_eq!(fills, 2);
        release(&p);
        // (No temporary files left.)
        assert_eq!(std::fs::read_dir(d.path().join("a")).unwrap().count(), 1);
    }

    /// A job's hold is told from a file no job holds that can't be opened (a link, unreadable):
    /// both are in use, as `try_remove` leaves them, but only the first is held by a job.
    #[cfg(unix)]
    #[test]
    fn a_file_not_to_be_opened_is_in_use_but_held_by_no_job() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let (p, q, l) = (d.path().join("p.bin"), d.path().join("q.bin"), d.path().join("l.bin"));
        hold(&p, &mut |t: &Path| std::fs::write(t, b"bytes")).unwrap();
        std::fs::write(&q, b"bytes").unwrap();
        std::os::unix::fs::symlink(&q, &l).unwrap();
        assert_eq!((held_by_job(&p), held_by_job(&q), held_by_job(&l)), (Some(true), Some(false), None));
        assert_eq!(held_by_job(&d.path().join("gone")), Some(false));
        std::fs::set_permissions(&q, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(held_by_job(&q), None);
        assert!(in_use(&p) && in_use(&q) && in_use(&l));
        assert_eq!(try_remove(&q), Removed::InUse);
        release(&p);
        std::fs::set_permissions(&q, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    /// A mapped cache file (`map`, task #1109) is held while mapped, so a sweep leaves it; its
    /// making is one process's at a time (`making`), the next waiting.
    #[test]
    fn a_mapped_file_is_held_and_made_by_one_at_a_time() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c/x.cov");
        assert!(map(&p).unwrap().is_none());
        create_bytes(&p, b"in place").unwrap();
        release(&p);
        let m = map(&p).unwrap().unwrap();
        assert_eq!(m.bytes(), b"in place");
        assert_eq!(try_remove(&p), Removed::InUse);
        drop(m);
        assert_eq!(try_remove(&p), Removed::Freed(8));
        let first = making(&p).unwrap();
        let let_go = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let next = std::thread::spawn({
            let (p, let_go) = (p.clone(), let_go.clone());
            move || {
                let _m = making(&p).unwrap();
                let_go.load(Ordering::SeqCst)
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(200)); // (sleep ok: the next asks meanwhile; checked by the flag it reads)
        let_go.store(true, Ordering::SeqCst);
        drop(first);
        assert!(next.join().unwrap(), "the next made only once the first let go");
        // Its lock file deleted while one waits on it (a sweep of its folder) and a third process
        // making it meanwhile: the one waiting, let go, waits for the third, never making at once.
        let first = making(&p).unwrap();
        let next = std::thread::spawn({
            let p = p.clone();
            move || drop(making(&p).unwrap())
        });
        std::thread::sleep(std::time::Duration::from_millis(200)); // (sleep ok: the next waits on the first meanwhile)
        std::fs::remove_file(d.path().join("c/x.cov.making")).unwrap();
        let third = making(&p).unwrap();
        drop(first);
        std::thread::sleep(std::time::Duration::from_millis(300)); // (absence) it doesn't take the lock meanwhile
        assert!(!next.is_finished(), "waits for the one making it now");
        drop(third);
        next.join().unwrap();
    }

    #[test]
    fn the_bytes_a_process_adds_to_the_caches_are_counted() {
        let d = tempfile::tempdir().unwrap();
        let before = written();
        create_bytes(&d.path().join("w"), &vec![7u8; 5000]).unwrap();
        // (A copy that loses to one made first adds nothing.)
        create_bytes(&d.path().join("w"), &vec![7u8; 5000]).unwrap();
        // (Other tests count theirs meanwhile: at least this one's.)
        assert!(written() - before >= 5000);
        release(&d.path().join("w"));
        let f = d.path().join("written");
        std::fs::write(&f, "123\n").unwrap();
        assert_eq!((read_written(&f), read_written(&d.path().join("none"))), (123, 0));
    }

    #[test]
    fn a_spare_file_is_made_but_not_counted_nor_held() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("spare");
        let n = 32 << 20;
        let before = written();
        put_spare(&p, &vec![7u8; n]).unwrap();
        // (Other tests count theirs meanwhile, never this much.)
        assert!(written() - before < n as u64, "not counted");
        assert_eq!(std::fs::read(&p).unwrap().len(), n);
        assert_eq!(try_remove(&p), Removed::Freed(n as u64), "not held: room-making may free it");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0, "no temporary file left");
    }

    #[test]
    fn a_file_being_made_is_never_deleted_and_a_name_is_never_replaced() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x");
        let seen = std::sync::Mutex::new(Vec::new());
        create(&p, &mut |t| {
            // (Mid-write: room-making can't take the temporary file.)
            seen.lock().unwrap().push(try_remove(t));
            std::fs::write(t, b"first")
        })
        .unwrap();
        assert_eq!(seen.lock().unwrap()[0], Removed::InUse);
        // A second maker's copy loses: the name keeps the first's file.
        create(&p, &mut |t| std::fs::write(t, b"second")).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"first");
        release(&p);
    }

    #[test]
    fn a_writer_that_renames_onto_the_temporary_name_is_followed() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("y");
        create(&p, &mut |t| {
            let other = t.with_extension("other");
            std::fs::write(&other, b"renamed")?;
            std::fs::rename(&other, t)
        })
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"renamed");
        assert_eq!(try_remove(&p), Removed::InUse);
        release(&p);
        assert_eq!(try_remove(&p), Removed::Freed(7));
    }

    #[test]
    fn a_reader_racing_a_deleter_never_keeps_a_name_that_is_gone() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("r");
        std::fs::write(&p, b"0123456789").unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    try_remove(&p);
                }
            });
            for _ in 0..2000 {
                hold(&p, &mut |t| std::fs::write(t, b"0123456789")).unwrap();
                // Held: its name is there and is the file, until it's let go.
                assert_eq!(std::fs::read(&p).unwrap(), b"0123456789");
                release(&p);
            }
            stop.store(true, Ordering::Relaxed);
        });
    }

    /// Counts' probes (`held_by_job`) in other processes, asking of a file over and over as a
    /// freeing comes to it, never make the freeing skip it, as a probe that took a lock would
    /// (#1491): each of 300 files freed at once, four probing processes beside it (a process's
    /// probes take turns: store::spawn's gap). The steps go in lockstep (every probe on a file,
    /// then its freeing), with no clock: a child ends when its file is gone or its parent is.
    #[cfg(unix)]
    #[test]
    fn a_probe_beside_a_freeing_never_makes_it_skip_a_file() {
        use std::io::BufRead;
        const N: usize = 300;
        const PROBES: usize = 4;
        const DIR: &str = "SCENIC_TEST_PROBE_DIR";
        let name = |d: &Path, i: usize| d.join(format!("{i}.bin"));
        // The child: each file in turn asked of until it's gone, saying so once it has asked ten
        // times; its parent gone (it's another's child then), it stops.
        if let Some(d) = std::env::var_os(DIR).map(PathBuf::from) {
            let parent = std::os::unix::process::parent_id();
            for i in 0..N {
                let mut n = 0;
                while name(&d, i).exists() {
                    if std::os::unix::process::parent_id() != parent {
                        return;
                    }
                    held_by_job(&name(&d, i));
                    n += 1;
                    if n == 10 {
                        println!("probing {i}");
                    }
                }
            }
            return;
        }
        // A child outlives no failed parent: it's killed by its own PID, and its stderr isn't the
        // runner's, so none holds the runner's pipe open.
        struct Kid(std::process::Child);
        impl Drop for Kid {
            fn drop(&mut self) {
                if self.0.try_wait().ok().flatten().is_none() {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
        }
        let d = tempfile::tempdir().unwrap();
        for i in 0..N {
            std::fs::write(name(d.path(), i), b"bytes").unwrap();
        }
        let mut kids: Vec<_> = (0..PROBES)
            .map(|_| {
                let mut c = crate::spawn::spawn(
                    crate::spawn::command(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "cachefile::tests::a_probe_beside_a_freeing_never_makes_it_skip_a_file",
                            "--nocapture",
                        ])
                        .env(DIR, d.path())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::null()),
                )
                .unwrap();
                let said = std::io::BufReader::new(c.stdout.take().unwrap()).lines();
                (Kid(c), said)
            })
            .collect();
        let mut left = Vec::new();
        for i in 0..N {
            // (Every probe on this file, then the freeing beside them.)
            let want = format!("probing {i}");
            for (_, said) in &mut kids {
                assert!(said.by_ref().map_while(Result::ok).any(|l| l == want), "a probe ended before file {i}");
            }
            if try_remove(&name(d.path(), i)) != Removed::Freed(5) {
                left.push(i);
                std::fs::remove_file(name(d.path(), i)).unwrap();
            }
        }
        for (c, _) in &mut kids {
            assert!(c.0.wait().unwrap().success());
        }
        assert!(left.is_empty(), "{} of {N} files skipped as in use beside the probe: {left:?}", left.len());
    }

    #[test]
    fn a_child_process_reads_by_name_what_its_parent_holds() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c");
        hold(&p, &mut |t| std::fs::write(t, b"child")).unwrap();
        assert_eq!(try_remove(&p), Removed::InUse);
        // A child (cat) opens it by name, while a deleter tries in between.
        let out = crate::spawn::output(crate::spawn::command("cat").arg(&p)).unwrap();
        assert_eq!(out.stdout, b"child");
        // And the lock is the file's, not the name's: a child's own lock on it, shared, is no conflict.
        assert_eq!(try_remove(&p), Removed::InUse);
        release(&p);
    }

    #[test]
    fn a_set_goes_together_or_not_at_all() {
        let d = tempfile::tempdir().unwrap();
        let ps: Vec<PathBuf> = ["k", "e", "s"].iter().map(|n| d.path().join(n)).collect();
        for p in &ps {
            std::fs::write(p, b"12").unwrap();
        }
        hold_existing(&ps[1]).unwrap();
        assert_eq!(try_remove_all(&ps), None);
        assert!(ps.iter().all(|p| p.exists()));
        release(&ps[1]);
        assert_eq!(try_remove_all(&ps), Some(6));
        assert!(ps.iter().all(|p| !p.exists()));
    }

    #[test]
    fn a_tree_loses_what_no_job_holds() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("t");
        for n in ["a/1", "a/2", "b/3"] {
            std::fs::create_dir_all(t.join(n).parent().unwrap()).unwrap();
            std::fs::write(t.join(n), b"xyz").unwrap();
        }
        hold_existing(&t.join("a/2")).unwrap();
        // (A sibling test's child may hold a copy of a descriptor a moment, between its fork and
        // its exec: removed again until only the held file is left, five minutes a watchdog.)
        let mut freed = 0;
        let left = crate::testkit::wait_for("only the held file left", || {
            let r = remove_tree(&t);
            freed += r.freed;
            Some(r.left).filter(|&l| l == 3)
        });
        assert_eq!(Tree { freed, left }, Tree { freed: 6, left: 3 });
        assert!(t.join("a/2").exists() && !t.join("b").exists());
        release(&t.join("a/2"));
    }

    /// A folder of links into the caches holds what they name until its `Linked` goes, though the
    /// process lets go of its own holds; a link naming a file that's gone is an error.
    #[test]
    fn a_folders_links_hold_what_they_name() {
        let d = tempfile::tempdir().unwrap();
        let (cache, staged) = (d.path().join("cache"), d.path().join("staged"));
        std::fs::create_dir_all(staged.join("sub")).unwrap();
        for (n, at) in [("a", "a.f32"), ("b", "sub/b.f32")] {
            hold(&cache.join(n), &mut |t: &Path| std::fs::write(t, n)).unwrap();
            std::os::unix::fs::symlink(cache.join(n), staged.join(at)).unwrap();
        }
        std::fs::write(staged.join("plain"), b"x").unwrap();
        let linked = hold_links(&[&staged, &d.path().join("none")]).unwrap();
        release(&cache.join("a"));
        release(&cache.join("b"));
        assert_eq!(remove_tree(&cache).freed, 0, "held by the folder's links");
        assert_eq!(std::fs::read(staged.join("sub/b.f32")).unwrap(), b"b");
        drop(linked);
        // (A sibling test's child may hold a copy of a descriptor a moment: five minutes a watchdog.)
        crate::testkit::wait_for("both let go", || Some(remove_tree(&cache).freed).filter(|&n| n > 0));
        let e = hold_links(&[&staged]).err().expect("a link to a file that's gone");
        assert_eq!(e.kind(), io::ErrorKind::NotFound, "{e}");
    }
}
