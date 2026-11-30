//! The forecasts (docs/pool.md §7.9, task #621): every forecast the lead makes, kept for the
//! accuracy work (`scenic forecast-check`, crate::agent::fccheck): its schedule (each target
//! placed, by lane, from and until when) and what shaped it (each step's time a target, the lanes and
//! their speeds, each Mac's slots, room and conditions, the NAS budget, the
//! forecast's code version and the app).
//!
//! - One file a day in the pool's store on the lead's disk (crate::agent::poolstore),
//!   `<agent>/coord/forecasts/<day>.jsonl.zst`: a forecast an `Entry` a line, the lines appended in
//!   batches, each batch a zstd frame of its own (the frames read back as one stream). Handed over
//!   by the lead's pool step alone, written on a thread of its own (`Archiver`): the agent's loop
//!   and the pool's lock only hand it the entry (a bounded channel, never waiting: full, the entry
//!   is dropped). A reader skips a damaged frame (one cut short by a crash) and resumes at the next
//!   frame's magic number (`entries_of`).
//!   A batch goes once `BATCH` entries wait or the oldest has waited `FLUSH`: a few appends an hour,
//!   never a file a forecast. A batch not yet written when the agent stops is lost (`FLUSH` at most).
//!   The same thread keeps each forecast's input, handed over with its entry, in frames of their own
//!   (crate::agent::fcinputs).
//! - A forecast whose schedule and inputs are those of the last one written (`Entry::key`: its
//!   times in `GRAIN`-long buckets, so two times either side of a bucket's edge differ: a repeat is
//!   sometimes written, never a changed forecast skipped; the measured NAS rates and the Macs' passing conditions left out) is not
//!   written again.
//! - Kept for good, every day in the same form (23 Oct 2026, ~6,000 targets placed a forecast:
//!   ~13 KB a forecast compressed, ~4 MB a day at one forecast in 5 minutes, 19 MB at one a minute;
//!   0.15 MB a day in late Nov, the forecasts mostly the same).

use super::forecast::{self, Forecast, MacRoom, Placed, Record};
use super::poolstore;
use crate::pool::journal;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The record's format (`Entry::v`).
pub const FORMAT: u32 = 1;
/// A batch is appended once this many entries wait…
const BATCH: usize = 30;
/// …or the oldest has waited this long.
const FLUSH: Duration = Duration::from_secs(600);
/// Entries kept while the disk can't be written (the oldest dropped past it, said).
const PENDING_MAX: usize = 300;
/// The times' grain in `Entry::key`: a forecast whose every time falls in the same `GRAIN`-long
/// bucket as the last one written's is the same forecast.
pub const GRAIN: u64 = 120;
/// Entries the channel holds for the thread (a forecast a minute at most: one is plenty; full while
/// the thread waits on the disk, the entry is dropped rather than held).
const CHANNEL: usize = 4;
/// zstd's level for a batch.
const LEVEL: i32 = 9;

/// A lane of the forecast (`forecast::Machine`): a slot of a Mac (the lead's first).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lane {
    pub name: String,
    pub mac: String,
    pub speed: f64,
    pub measured: bool,
    /// Seconds until it's free (its job under way), and until its slot opens.
    pub busy_s: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub from_s: f64,
    /// Its job under way that no target placed is: step and targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<(String, usize)>,
    /// The targets placed on it, in time order: [step (an index into `Entry::steps`), target, gap,
    /// time] (s: its start less the end of the one before it, `Entry::at` for the first; its end
    /// less its start). Lanes run their work back to back, so the gaps are mostly 0 and the times a
    /// step's few: a third of the size compressed of unix times (`Entry::placed` reads them).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<(usize, String, i64, u64)>,
}

/// A Mac as the forecast saw it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mac {
    /// Its lanes (slots) in the run.
    pub slots: usize,
    /// Its room when the scheduler had no ask of it (`Input::macs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<MacRoom>,
    /// Its last ask's capacity (crate::coord::Capacity, a few of its fields: its sustained best room
    /// the run took, memory and cores free, its limits, in use, on power, battery, NAS): its
    /// conditions. None: no ask recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<serde_json::Value>,
}

/// An archived forecast: a line of a day's file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// `FORMAT`; the forecast's code version (forecast::VERSION); the app that made it.
    pub v: u32,
    pub code: u32,
    pub app: String,
    /// When it was made (unix s), and its answer: the finish and its range, or why none.
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[u64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    pub measured: f64,
    pub lanes: Vec<Lane>,
    pub macs: BTreeMap<String, Mac>,
    /// Each step's time a target at the lead's pace (s).
    pub each_s: BTreeMap<String, f64>,
    /// The NAS budget the scheduler held to (jobrt::budget::nas::Limits), when it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas: Option<serde_json::Value>,
    /// The steps the lanes' `jobs` name, by index.
    pub steps: Vec<String>,
}

fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

/// The capacity's fields kept as a Mac's conditions (`Mac::cond`).
const COND: [&str; 12] = [
    "best",
    "limit_mb",
    "build_mb",
    "mem_mb",
    "cores",
    "cores_free",
    "kept_cores",
    "disk_mb",
    "in_use",
    "ac",
    "battery",
    "nas",
];

impl Entry {
    /// The entry of forecast `f`, made of `r` by app `app`.
    pub fn of(r: &Record, f: &Forecast, app: &str) -> Entry {
        let inp = &r.input;
        let lanes: Vec<Lane> = inp
            .machines
            .iter()
            .map(|m| Lane {
                name: m.name.clone(),
                mac: m.mac.clone().unwrap_or_else(|| m.name.clone()),
                speed: round(m.speed, 1000.0),
                measured: m.measured,
                busy_s: m.busy_s.round(),
                from_s: m.from_s.round(),
                running: m.running.clone(),
                jobs: Vec::new(),
            })
            .collect();
        let mut macs: BTreeMap<String, Mac> = BTreeMap::new();
        for l in &lanes {
            macs.entry(l.mac.clone()).or_default().slots += 1;
        }
        for (name, m) in macs.iter_mut() {
            m.room = inp.macs.get(name).copied();
            m.cond = inp.sched.as_ref().and_then(|s| s.workers.iter().find(|w| &w.ask.worker == name)).and_then(|w| {
                let cap = serde_json::to_value(w.ask.cap.as_ref()?).ok()?;
                Some(COND.iter().filter_map(|k| Some((k.to_string(), cap.get(*k)?.clone()))).collect())
            });
        }
        let mut e = Entry {
            v: FORMAT,
            code: forecast::VERSION,
            app: app.to_string(),
            at: f.at,
            done_at: f.done_at,
            range: f.range,
            why: f.why.clone(),
            partial: f.partial,
            measured: f.measured,
            lanes,
            macs,
            each_s: r.each_s.iter().map(|(k, v)| (k.clone(), round(*v, 10.0))).collect(),
            nas: inp.sched.as_ref().and_then(|s| s.nas).and_then(|l| serde_json::to_value(l).ok()),
            steps: Vec::new(),
        };
        e.set_placed(&f.placed);
        e
    }

    /// `placed` as its lanes' `jobs` (and `steps`).
    pub fn set_placed(&mut self, placed: &[Placed]) {
        let mut ix: BTreeMap<&str, usize> = BTreeMap::new();
        let mut by_lane: BTreeMap<usize, Vec<&Placed>> = BTreeMap::new();
        for p in placed {
            by_lane.entry(p.lane).or_default().push(p);
            if !ix.contains_key(p.step.as_str()) {
                ix.insert(&p.step, self.steps.len());
                self.steps.push(p.step.clone());
            }
        }
        for (k, mut ps) in by_lane {
            ps.sort_by_key(|p| (p.from, p.until));
            let Some(lane) = self.lanes.get_mut(k) else { continue };
            let mut end = self.at;
            lane.jobs = ps
                .into_iter()
                .map(|p| {
                    let j = (
                        ix[p.step.as_str()],
                        p.target.clone(),
                        p.from as i64 - end as i64,
                        p.until.saturating_sub(p.from),
                    );
                    end = p.until;
                    j
                })
                .collect();
        }
    }

    /// Every target placed (its lanes' `jobs` read back), lane by lane, each in time order.
    pub fn placed(&self) -> Vec<Placed> {
        let mut out = Vec::new();
        for (k, l) in self.lanes.iter().enumerate() {
            let mut end = self.at;
            for (s, target, gap, secs) in &l.jobs {
                let from = (end as i64 + gap).max(0) as u64;
                end = from + secs;
                out.push(Placed {
                    lane: k,
                    step: self.steps.get(*s).cloned().unwrap_or_default(),
                    target: target.clone(),
                    from,
                    until: end,
                });
            }
        }
        out
    }

    /// What makes it another forecast than the last written (`GRAIN`): its schedule and finish in
    /// unix seconds to the grain, its lanes and Macs (but their passing conditions and time left),
    /// each step's time, its code. Not its time made, nor the NAS's measured rates.
    pub fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let g = |t: u64| t / GRAIN;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let jobs: Vec<(usize, String, String, u64, u64)> =
            self.placed().into_iter().map(|p| (p.lane, p.step, p.target, g(p.from), g(p.until))).collect();
        let lanes: Vec<(&str, &str, String, bool, &Option<(String, usize)>)> = self
            .lanes
            .iter()
            .map(|l| (l.name.as_str(), l.mac.as_str(), format!("{:.2}", l.speed), l.measured, &l.running))
            .collect();
        let macs: Vec<(&str, usize, String)> = self
            .macs
            .iter()
            .map(|(n, m)| (n.as_str(), m.slots, serde_json::to_string(&m.room).unwrap_or_default()))
            .collect();
        let each: Vec<(&str, String)> = self.each_s.iter().map(|(k, v)| (k.as_str(), format!("{v:.1}"))).collect();
        (self.code, self.done_at.map(|t| t / GRAIN), &self.why, jobs, lanes, macs, each).hash(&mut h);
        h.finish()
    }

    /// Its day (`journal::day`): the file it goes to.
    pub fn day(&self) -> Option<String> {
        journal::day(self.at)
    }
}

fn round(x: f64, by: f64) -> f64 {
    if x.is_finite() {
        (x * by).round() / by
    } else {
        0.0
    }
}

/// A batch as a zstd frame, its window long enough to hold the whole batch (a forecast's line is
/// ~170 KB at live scale, the next much the same).
pub fn compress(b: &[u8]) -> io::Result<Vec<u8>> {
    use std::io::Write;
    let mut z = encoder()?;
    z.write_all(b)?;
    z.finish()
}

/// A frame's encoder as `compress`'s: long-distance matching over a `WINDOW_LOG` window, so a line
/// can refer to the lines before it in its frame.
pub(crate) fn encoder() -> io::Result<zstd::stream::write::Encoder<'static, Vec<u8>>> {
    let mut z = zstd::stream::write::Encoder::new(Vec::new(), LEVEL)?;
    z.long_distance_matching(true)?;
    z.window_log(WINDOW_LOG)?;
    Ok(z)
}

/// `compress`'s window: 64 MB (a reader's default limit is 128 MB).
pub(crate) const WINDOW_LOG: u32 = 26;

/// A day's file in the forecasts' folder `dir`.
pub fn day_path(dir: &Path, day: &str) -> PathBuf {
    poolstore::day_path(dir, day, poolstore::JSONL_ZST)
}

/// Appends `entries` (one day's) to its day's file in `dir`: one zstd frame, one write.
pub fn append(dir: &Path, day: &str, entries: &[Entry]) -> Result<()> {
    let mut b = Vec::new();
    for e in entries {
        b.extend(serde_json::to_vec(e)?);
        b.push(b'\n');
    }
    let p = day_path(dir, day);
    poolstore::append(&p, &compress(&b)?, false).with_context(|| format!("append to {}", p.display()))
}

/// The lead's forecasts' writer: a thread that takes each forecast's entry (`send`, never waiting),
/// passes over those like the last written (`Entry::key`) and appends the rest in batches
/// (`BATCH`, `FLUSH`).
pub struct Archiver {
    tx: mpsc::SyncSender<(Entry, Option<super::fcinputs::Given>)>,
}

impl Archiver {
    /// Its thread started, writing into the lead's coordinator's folder `coord`
    /// (`poolstore::FORECASTS` and `poolstore::INPUTS` in it).
    pub fn start(coord: &Path) -> io::Result<Archiver> {
        let (tx, rx) = mpsc::sync_channel(CHANNEL);
        let (dir, inputs) = (coord.join(poolstore::FORECASTS), coord.join(poolstore::INPUTS));
        std::thread::Builder::new().name("forecasts".into()).spawn(move || {
            let inputs = super::fcinputs::Batch::new(inputs);
            Batcher::new(dir).run(rx, inputs)
        })?;
        Ok(Archiver { tx })
    }

    /// `e` handed to the thread with its forecast's input (crate::agent::fcinputs), never
    /// waiting: dropped (said) while the thread is behind.
    pub fn send(&self, e: Entry, input: Option<super::fcinputs::Given>) {
        if let Err(mpsc::TrySendError::Full(_)) = self.tx.try_send((e, input)) {
            eprintln!("agent: the forecasts' thread is behind (the disk): a forecast not kept");
        }
    }
}

/// The writer's thread's state.
struct Batcher {
    dir: PathBuf,
    last: Option<u64>,
    pending: Vec<Entry>,
    since: Option<Instant>,
}

impl Batcher {
    fn new(dir: PathBuf) -> Batcher {
        Batcher { dir, last: None, pending: Vec::new(), since: None }
    }

    /// The entries and the inputs (`inputs`, batched apart: crate::agent::fcinputs) taken until
    /// the agent lets go of its `Archiver`, then what waits written.
    fn run(mut self, rx: mpsc::Receiver<(Entry, Option<super::fcinputs::Given>)>, mut inputs: super::fcinputs::Batch) {
        loop {
            let wait = self.since.map_or(FLUSH, |s| FLUSH.saturating_sub(s.elapsed())).min(inputs.wait());
            match rx.recv_timeout(wait) {
                Ok((e, input)) => {
                    if let Some(i) = input {
                        inputs.take(i);
                    }
                    self.take(e);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.flush();
                    inputs.flush();
                    return;
                }
            }
            if self.pending.len() >= BATCH || self.since.is_some_and(|s| s.elapsed() >= FLUSH) {
                self.flush();
            }
            if inputs.due() {
                inputs.flush();
            }
        }
    }

    /// `e` kept unless it's the last one's forecast again.
    fn take(&mut self, e: Entry) {
        let k = e.key();
        if self.last == Some(k) {
            return;
        }
        self.last = Some(k);
        self.since.get_or_insert_with(Instant::now);
        self.pending.push(e);
        if self.pending.len() > PENDING_MAX {
            let n = self.pending.len() - PENDING_MAX;
            self.pending.drain(..n);
            eprintln!("agent: the forecasts dropped {n} forecast(s): the disk isn't taking them");
        }
    }

    /// The entries waiting appended, a day's at a time; those not written kept for the next.
    fn flush(&mut self) {
        let mut by_day: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
        for e in std::mem::take(&mut self.pending) {
            by_day.entry(e.day().unwrap_or_default()).or_default().push(e);
        }
        for (day, es) in by_day {
            if day.is_empty() {
                continue;
            }
            if let Err(e) = append(&self.dir, &day, &es) {
                eprintln!("agent: the forecasts, {day}: {e:#} (kept for the next batch)");
                self.pending.extend(es);
            }
        }
        self.since = (!self.pending.is_empty()).then(Instant::now);
    }
}

/// zstd's frame magic number, little-endian on disk.
const MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// The entries of a file's bytes (zstd frames of lines: `frames_of`).
pub fn entries_of(b: &[u8], what: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    frames_of(b, what, |_, v| {
        for l in lines(&v) {
            match serde_json::from_slice::<Entry>(l) {
                Ok(e) => out.push(e),
                Err(e) => eprintln!("{what}: a line not read: {e}"),
            }
        }
    });
    out
}

/// A frame's lines, blank ones left out.
pub(crate) fn lines(v: &[u8]) -> impl Iterator<Item = &[u8]> {
    v.split(|c| *c == b'\n').filter(|l| !l.iter().all(u8::is_ascii_whitespace))
}

/// One frame as `encoder` wrote it, decoded.
pub(crate) fn decode(frame: &[u8]) -> io::Result<Vec<u8>> {
    let mut d = zstd::stream::read::Decoder::new(frame)?.single_frame();
    d.window_log_max(WINDOW_LOG)?;
    let mut v = Vec::new();
    io::Read::read_to_end(&mut d, &mut v)?;
    Ok(v)
}

/// A file's zstd frames in order, each handed to `each` as written and decoded: a frame that
/// doesn't read (cut short by a stopped write, or two Macs' appends crossed over SMB) is skipped,
/// said, and reading resumes at the next frame's magic number after its start.
pub(crate) fn frames_of(b: &[u8], what: &str, each: impl FnMut(&[u8], Vec<u8>)) {
    frames_with(b, what, decode, each);
}

/// `frames_of` with each frame read by `read` (its bytes as written) rather than decoded whole: a
/// frame `read` fails on is skipped as one that doesn't decode. The damaged frames skipped.
pub(crate) fn frames_with<T>(
    b: &[u8],
    what: &str,
    mut read: impl FnMut(&[u8]) -> io::Result<T>,
    mut each: impl FnMut(&[u8], T),
) -> u64 {
    let (mut at, mut skipped) = (0, 0);
    while at < b.len() {
        let rest = &b[at..];
        let frame =
            zstd::zstd_safe::find_frame_compressed_size(rest).ok().and_then(|n| Some((n, read(&rest[..n]).ok()?)));
        match frame {
            Some((n, v)) => {
                each(&rest[..n], v);
                at += n.max(1);
            }
            None => {
                skipped += 1;
                let next = b[at + 1..].windows(4).position(|w| w == MAGIC).map(|k| at + 1 + k);
                eprintln!(
                    "{what}: a damaged frame at byte {at} skipped{}",
                    if next.is_some() { "" } else { " (the file's end)" }
                );
                match next {
                    Some(k) => at = k,
                    None => break,
                }
            }
        }
    }
    skipped
}

/// The forecasts in the folder `dir` made from `from` until `to` (unix s), by time made, whatever
/// their age: their days' files. One there twice (an import's frame beside its own:
/// crate::agent::nasimport) is read once.
pub fn read(dir: &Path, from: u64, to: u64) -> Vec<Entry> {
    let mut out = Vec::new();
    for (d, p) in poolstore::days_in(dir, poolstore::JSONL_ZST, from, to) {
        if let Ok(b) = std::fs::read(p) {
            out.extend(entries_of(&b, &d));
        }
    }
    out.retain(|e| e.at >= from && e.at < to);
    out.sort_by_key(|e| e.at);
    out.dedup_by(|a, b| a.at == b.at && a.key() == b.key());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const NOW: u64 = 1_791_600_000; // 2026-10-10

    fn entry(at: u64, until: u64) -> Entry {
        Entry {
            v: FORMAT,
            code: forecast::VERSION,
            app: "test".into(),
            at,
            lanes: vec![Lane {
                name: "a".into(),
                mac: "a".into(),
                speed: 1.0,
                measured: true,
                jobs: vec![(0, "6/1/2".into(), 0, until)],
                ..Default::default()
            }],
            steps: vec!["unit".into()],
            ..Default::default()
        }
    }

    #[test]
    fn batches_append_as_frames_and_read_back_as_one_stream() {
        let r = tempfile::tempdir().unwrap();
        let day = journal::day(NOW).unwrap();
        append(r.path(), &day, &[entry(NOW, 600), entry(NOW + 60, 900)]).unwrap();
        append(r.path(), &day, &[entry(NOW + 120, 1200)]).unwrap();
        let got = read(r.path(), NOW - 10, NOW + 3600);
        assert_eq!(got.iter().map(|e| e.at).collect::<Vec<_>>(), [NOW, NOW + 60, NOW + 120]);
        assert_eq!(got[2], entry(NOW + 120, 1200));
        // A frame cut short: the frames before it read.
        let p = day_path(r.path(), &day);
        let b = std::fs::read(&p).unwrap();
        std::fs::write(&p, &b[..b.len() - 5]).unwrap();
        assert_eq!(read(r.path(), NOW - 10, NOW + 3600).len(), 2);
    }

    #[test]
    fn a_damaged_frame_is_skipped_and_the_frames_after_it_read() {
        let r = tempfile::tempdir().unwrap();
        let day = journal::day(NOW).unwrap();
        append(r.path(), &day, &[entry(NOW, 600)]).unwrap();
        let p = day_path(r.path(), &day);
        let one = std::fs::read(&p).unwrap().len();
        append(r.path(), &day, &[entry(NOW + 60, 900)]).unwrap();
        append(r.path(), &day, &[entry(NOW + 120, 1200)]).unwrap();
        let mut b = std::fs::read(&p).unwrap();
        // The second frame's middle overwritten: the first and third read.
        let mid = one + (b.len() - one) / 4;
        b[mid..mid + 8].copy_from_slice(&[0xAA; 8]);
        // And junk before a frame's start.
        let mut junk = vec![1, 2, 3];
        junk.extend(&b);
        std::fs::write(&p, &junk).unwrap();
        let got: Vec<u64> = read(r.path(), NOW - 10, NOW + 3600).iter().map(|e| e.at).collect();
        assert_eq!(got, [NOW, NOW + 120]);
    }

    #[test]
    fn the_same_forecast_again_is_not_kept() {
        let r = tempfile::tempdir().unwrap();
        let mut b = Batcher::new(r.path().to_path_buf());
        b.take(entry(NOW, 6000));
        // A minute on, the same target ending at the same time: the same forecast.
        b.take(entry(NOW + 60, 5940));
        assert_eq!(b.pending.len(), 1);
        b.take(entry(NOW + 120, 9000));
        assert_eq!(b.pending.len(), 2);
        b.flush();
        assert!(b.pending.is_empty() && b.since.is_none());
        assert_eq!(read(r.path(), NOW, NOW + 3600).len(), 2);
    }

    /// A frame whose stored bytes end a line (a raw block of one line) appended after another frame
    /// is appended as it is: both read back, none taken for damaged.
    #[test]
    fn a_frame_ending_a_line_is_appended_as_it_is() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("2026-11-02.jsonl.zst");
        let big: Vec<u8> = (0..200).flat_map(|i| format!("{{\"n\":{i}}}\n").into_bytes()).collect();
        let raw = compress(b"{\"x\":1}\n").unwrap();
        assert!(raw.ends_with(b"}\n"), "a raw block: its content as it is, at the frame's end");
        poolstore::append(&p, &compress(&big).unwrap(), true).unwrap();
        poolstore::append(&p, &raw, true).unwrap();
        let b = std::fs::read(&p).unwrap();
        let mut lines = 0;
        let skipped = frames_with(&b, "test", decode, |_, v| lines += super::lines(&v).count());
        assert_eq!((skipped, lines), (0, 201));
    }

    /// Task #1600: every day is kept as its own file for good, in the one form whatever its age,
    /// and read back over any span; a day's forecast there twice (an import's frame beside its own)
    /// is read once.
    #[test]
    fn every_day_is_kept_as_a_file_for_good() {
        let r = tempfile::tempdir().unwrap();
        let d = |back: u64| journal::day(NOW - back * 86_400).unwrap();
        for back in [40, 20, 9, 8, 0] {
            append(r.path(), &d(back), &[entry(NOW - back * 86_400, 60)]).unwrap();
        }
        append(r.path(), &d(20), &[entry(NOW - 20 * 86_400, 60)]).unwrap();
        assert_eq!(poolstore::days(r.path(), poolstore::JSONL_ZST).len(), 5);
        assert_eq!(read(r.path(), NOW - 41 * 86_400, NOW + 60).len(), 5);
        assert_eq!(read(r.path(), NOW - 21 * 86_400, NOW - 19 * 86_400).len(), 1);
    }

    #[test]
    fn lanes_jobs_read_back_as_placed_gaps_and_overlaps_kept() {
        let mut e = Entry { at: NOW, lanes: vec![Lane::default(), Lane::default()], ..Default::default() };
        let p = |lane: usize, step: &str, t: &str, from: u64, until: u64| Placed {
            lane,
            step: step.into(),
            target: t.into(),
            from: NOW + from,
            until: NOW + until,
        };
        let placed = vec![
            p(0, "unit", "a", 0, 100),
            p(0, "unit", "b", 100, 250),
            p(0, "pack", "c", 400, 410),
            p(1, "pack", "d", 50, 70),
            p(1, "pack", "e", 60, 90),
        ];
        e.set_placed(&placed);
        assert_eq!(e.steps, ["unit", "pack"]);
        assert_eq!(e.lanes[0].jobs[2], (1, "c".to_string(), 150, 10));
        assert_eq!(e.lanes[1].jobs[1], (1, "e".to_string(), -10, 30));
        assert_eq!(e.placed(), placed);
    }

    #[test]
    fn an_entry_is_made_of_the_forecast_and_its_record() {
        let inp = forecast::Input {
            now: NOW,
            before: vec![],
            drops: vec![],
            regions: Default::default(),
            costs: Default::default(),
            cadence: Default::default(),
            blind: None,
            chains: vec![],
            after: vec![],
            idle: vec![],
            machines: vec![
                forecast::Machine { name: "m".into(), mac: Some("m".into()), speed: 1.0, ..Default::default() },
                forecast::Machine { name: "m #2".into(), mac: Some("m".into()), speed: 0.95123, ..Default::default() },
            ],
            running: Default::default(),
            macs: [("m".to_string(), MacRoom { mem_mb: 1000, cores: 8 })].into(),
            sched: None,
            needs_pace: Default::default(),
            pace: None,
            unknown: Vec::new(),
            paused: false,
            along: Default::default(),
            code: crate::agent::forecast::VERSION,
        };
        let rec = Record { input: inp, each_s: [("unit".to_string(), 191.23)].into(), waiting: Default::default() };
        let f = Forecast {
            at: NOW,
            placed: vec![Placed {
                lane: 1,
                step: "unit".into(),
                target: "6/1/2".into(),
                from: NOW + 10,
                until: NOW + 200,
            }],
            ..Default::default()
        };
        let e = Entry::of(&rec, &f, "app");
        assert_eq!(e.lanes[1].jobs, [(0, "6/1/2".to_string(), 10, 190)]);
        assert_eq!(e.placed(), f.placed);
        assert_eq!(e.macs["m"].slots, 2);
        assert_eq!(e.macs["m"].room, Some(MacRoom { mem_mb: 1000, cores: 8 }));
        assert_eq!(e.lanes[1].speed, 0.951);
        assert_eq!(e.each_s["unit"], 191.2);
    }

    /// Recorded forecasts (SCENIC_FORECAST_RECORD: forecast-input.json files, ':' between, in the
    /// order made) as entries: their sizes, the ones kept (`Entry::key`), and those kept as one
    /// batch's frame; with SCENIC_FCARCHIVE_DIR, appended in that folder. For measuring at live
    /// scale (unset: nothing).
    #[test]
    fn recorded_size() {
        let Ok(ps) = std::env::var("SCENIC_FORECAST_RECORD") else { return };
        let mut b = Batcher::new(PathBuf::new());
        let (mut n, mut raw, mut alone) = (0, 0, 0);
        for p in ps.split(':') {
            let r = Record::from_bytes(&std::fs::read(p).unwrap()).unwrap();
            let e = Entry::of(&r, &r.forecast(crate::agent::seam::for_tests()), "recorded");
            let one = serde_json::to_vec(&e).unwrap();
            (n, raw, alone) = (n + 1, raw + one.len(), alone + compress(&one).unwrap().len());
            eprintln!(
                "{p}: at {}, jobs {}, {} B, {} B zstd",
                e.at,
                e.placed().len(),
                one.len(),
                compress(&one).unwrap().len()
            );
            b.take(e);
        }
        let mut batch = Vec::new();
        for e in &b.pending {
            batch.extend(serde_json::to_vec(e).unwrap());
            batch.push(b'\n');
        }
        eprintln!(
            "{n} forecasts, {raw} B, {alone} B compressed alone; {} kept, one batch's frame {} B",
            b.pending.len(),
            compress(&batch).unwrap().len()
        );
        if let Ok(dir) = std::env::var("SCENIC_FCARCHIVE_DIR") {
            b.dir = PathBuf::from(dir);
            b.flush();
            assert!(b.pending.is_empty());
        }
    }
}
