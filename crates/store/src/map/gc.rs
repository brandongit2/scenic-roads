//! GC's queue on the lead (docs/storage.md, GC), the map log's own store beside it: the
//! content names no longer held, each with the map's `seq` from which no map names it and when it
//! was freed; the holders' index (the map's names, the records', and the names a hand-off being
//! merged brings); the names being removed (told, not yet gone) and the names deleted, each with
//! the newest lease granted then. Told of each batch (`batch`) by the log's writer and of each
//! records save (`records`) by the lead's agent; the `gc` job takes its chunks (`chunk`) and says
//! what went (`gone`) through the lead's coordinator; the merge asks it of each hand-off
//! (`bringing`). Its users and the rules in full: pipeline's `agent::gcqueue`.
//!
//! One file of JSON lines in the log's folder (`FILE`), appended and `fsync`ed once per change,
//! rewritten whole once it has grown to four times what it holds; a last line cut short is dropped.
//! The holders' index is memory alone, made again at the open.

use super::{Batch, Cursor, Map};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The queue's file in the map log's folder.
pub const FILE: &str = "gc.jsonl";
/// How long a freed name waits once no client holds it (docs/storage.md, GC): a margin for readers
/// outside the cursor set, which hold a name for seconds to minutes (a request in flight as the map
/// server's cursor moves on, an ad-hoc script); browser tabs never hold one (the map server
/// resolves their tiles by its own map, a cursor). Not what keeps a hand-off safe: the merge
/// refuses one bringing a name deleted under its lease, however long it was held. Each day
/// of grace holds a day's freed files on the NAS.
pub const GRACE_S: u64 = 3600;
/// A client unheard this long no longer holds anything (docs/formats.md, The map and its log); on its return it
/// takes the batches since, or resets, and loses nothing (its mirror is its own). Live clients ask
/// far more often: a map server long-polls (`feed::WAIT_S`), a mirror asks each round (a minute
/// apart, longer only while a round copies). Each hour of it is an hour of freed files kept behind a client that
/// stopped asking: a laptop's map server runs on demand and quits, its cursor left at the map it
/// was at (task #1134: 7 days held 54,575 names on a NAS at 97%).
pub const CURSOR_TTL_S: u64 = 6 * 3600;

/// A lease as the pool orders them (its job run's id, jobrt::jobid::JobId): the epoch of the
/// lead's store it was granted in (under the key `term`, as when leases were numbered by the pool's
/// terms), then its number; later grants are greater.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Lease {
    #[serde(rename = "term")]
    pub epoch: u64,
    pub n: u64,
}

/// A queued name: the map's `seq` from which no map names it, and when it was freed (unix s).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub seq: u64,
    pub at: u64,
}

/// A line of the file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum Line {
    Queued {
        q: String,
        seq: u64,
        at: u64,
    },
    Taken {
        taken: String,
    },
    /// A mark kept: off the queue, marked (how a rewrite of the file writes each removal it keeps).
    Deleted {
        deleted: Vec<String>,
        at: u64,
        lease: Lease,
    },
    /// Told: marked (the merge refuses them from then on), being removed; still queued until gone.
    Removing {
        removing: Vec<String>,
        at: u64,
        lease: Lease,
    },
    /// Removed: off the queue, the mark's lease the newest granted when the removal ended.
    Gone {
        gone: Vec<String>,
        at: u64,
        lease: Lease,
    },
    /// Told and not removed (the job yielded first): queued again as they were, unmarked.
    Released {
        released: Vec<String>,
    },
    /// Told again (the job killed, or its gone not heard) and held now: no longer being removed,
    /// but still marked, since the job before may have removed them (the merge goes on refusing
    /// a hand-off of an older lease bringing one).
    Kept {
        kept: Vec<String>,
    },
    /// A member's beat (`GcQueue::beat`): the leases it may still hand off, all of them (seen).
    Owed {
        owed: String,
        leases: Vec<Lease>,
    },
    /// A lease granted to a member: it may hand off under it until a beat of its says otherwise.
    Granted {
        granted: String,
        lease: Lease,
    },
}

/// What holds a name besides the map and the records, as `due` is asked.
pub struct Holders<'a> {
    /// The clients' cursors (store::map::feed::Feed::cursors).
    pub cursors: &'a BTreeMap<String, Cursor>,
    /// When the oldest live lease was granted (None: none live).
    pub oldest_lease: Option<u64>,
    /// Now, unix seconds.
    pub now: u64,
}

/// What holds the queued names that aren't due (`GcQueue::holding`): how many, and how many each
/// holder keeps (a name under every holder keeping it).
#[derive(Debug, Default, PartialEq)]
pub struct Holding {
    /// The names queued and not due.
    pub queued: usize,
    /// The lead hasn't seen the records since it started: no name is due until it has.
    pub records_unseen: bool,
    /// Those freed under `GRACE_S` ago, and when the first of them is out of it.
    pub grace: usize,
    pub grace_ends: Option<u64>,
    /// The clients' cursors heard within `CURSOR_TTL_S` behind them: each name, its cursor and the
    /// names it holds, by name (agentcore::agent::gcqueue::holding_words says the most first).
    pub cursors: Vec<(String, Cursor, usize)>,
    /// Those freed since the oldest live lease was granted, and when that was
    /// (`Holders::oldest_lease`).
    pub lease: usize,
    pub lease_from: Option<u64>,
    /// Those no chunk takes yet (the `take` asked: a pass in progress's sources).
    pub not_taken: usize,
}

/// Why the merge refuses a hand-off (`GcQueue::bringing`).
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The name was deleted (told) at this time after the hand-off's lease was granted.
    Deleted(String, u64),
    /// The name is being removed now (told, not yet gone).
    Removing(String),
}

#[derive(Default)]
struct Inner {
    /// The file and its lines (None: not opened).
    path: Option<PathBuf>,
    file: Option<File>,
    lines: usize,
    queued: HashMap<String, Queued>,
    /// Told and not yet gone: the chunk in progress, in its order.
    removing: BTreeSet<String>,
    /// Those of them told more than once (a chunk told again: the job before killed, or its gone
    /// not heard), which it may have removed: never released unmarked, only kept.
    retold: HashSet<String>,
    /// Deleted (told) names: when, and the newest lease granted then (or when gone). Each kept
    /// while a lease up to its own may still be handed off (`floor`).
    deleted: HashMap<String, (u64, Lease)>,
    /// The leases each member may still hand off under (granted to it, and not since left out of
    /// a beat of its that listed neither it held nor a hand-off of it kept), and the members a beat
    /// has said so of since the queue began keeping them (`seen`).
    owed: BTreeMap<String, BTreeSet<Lease>>,
    seen: BTreeSet<String>,
    /// As the lead's coordinator last said (`GcQueue::leases`; memory alone, None until then): the
    /// members it knows, and the oldest job's lease it has now.
    known: Option<(BTreeSet<String>, Option<Lease>)>,
    /// The map's content names and its `seq`.
    map: HashSet<String>,
    map_seq: u64,
    /// The records' (term, seq) and content names, once seen.
    records: Option<((u64, u64), HashSet<String>)>,
    /// Names a hand-off being merged brings, and when: held until the records after it are seen
    /// (then queued again from that time unless they name them).
    brought: HashMap<String, u64>,
    /// The names a chunk may ever take (`GcQueue::taking`; None: every name): no other is queued.
    takes: Option<fn(&str) -> bool>,
    /// Lines not yet written.
    out: Vec<u8>,
}

/// The queue, shared by the map log's writer (batches), the agent's loop (records saves, the
/// merge's refusals) and the lead's coordinator (the `gc` job's chunks).
#[derive(Default)]
pub struct GcQueue {
    inner: Mutex<Inner>,
}

impl GcQueue {
    /// A queue that keeps only the names `takes` says a chunk may ever take (pipeline's
    /// agentcore::agent::gc::ever_by_the_queue): another is never queued, and one queued already
    /// leaves the queue as it opens (task #1136: never due, it held the queue for good).
    pub fn taking(takes: fn(&str) -> bool) -> GcQueue {
        GcQueue { inner: Mutex::new(Inner { takes: Some(takes), ..Default::default() }) }
    }
}

impl std::fmt::Debug for GcQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GcQueue({} queued)", self.len())
    }
}

impl Inner {
    fn start(&mut self, map: &Map) {
        self.map = map
            .entries()
            .iter()
            .filter(|(k, _)| k.starts_with("f/"))
            .filter_map(|(_, v)| super::content_of(v))
            .collect();
        self.map_seq = map.seq;
    }

    fn held(&self, n: &str) -> bool {
        self.map.contains(n)
            || self.records.as_ref().is_some_and(|(_, r)| r.contains(n))
            || self.brought.contains_key(n)
    }

    fn line(&mut self, l: &Line) {
        if let Ok(mut b) = serde_json::to_vec(l) {
            b.push(b'\n');
            self.out.extend(b);
        }
    }

    /// Whether a chunk may ever take `n` (`takes`).
    fn taken_ever(&self, n: &str) -> bool {
        self.takes.is_none_or(|t| t(n))
    }

    fn queue(&mut self, n: &str, seq: u64, at: u64) {
        if !self.taken_ever(n) || self.held(n) || self.queued.contains_key(n) || self.removing.contains(n) {
            return;
        }
        self.queued.insert(n.to_string(), Queued { seq, at });
        self.line(&Line::Queued { q: n.to_string(), seq, at });
    }

    fn take(&mut self, n: &str) {
        if self.queued.remove(n).is_some() {
            self.line(&Line::Taken { taken: n.to_string() });
        }
    }

    /// `l` written (once flushed) and applied.
    fn put(&mut self, l: Line) {
        self.line(&l);
        self.apply(l);
    }

    fn apply(&mut self, l: Line) {
        match l {
            Line::Queued { q, seq, at } => {
                self.queued.insert(q, Queued { seq, at });
            }
            Line::Taken { taken } => {
                self.queued.remove(&taken);
            }
            Line::Deleted { deleted: names, at, lease } | Line::Gone { gone: names, at, lease } => {
                for n in names {
                    self.queued.remove(&n);
                    self.removing.remove(&n);
                    self.retold.remove(&n);
                    self.deleted.insert(n, (at, lease));
                }
            }
            Line::Removing { removing, at, lease } => {
                for n in removing {
                    self.deleted.insert(n.clone(), (at, lease));
                    if !self.removing.insert(n.clone()) {
                        self.retold.insert(n);
                    }
                }
            }
            Line::Released { released } => {
                for n in released {
                    // (One told again may have been removed by the job before: kept, still marked.)
                    if self.removing.remove(&n) && !self.retold.remove(&n) {
                        self.deleted.remove(&n);
                    }
                }
            }
            Line::Kept { kept } => {
                for n in kept {
                    self.removing.remove(&n);
                    self.retold.remove(&n);
                }
            }
            Line::Owed { owed, leases } => {
                self.owed.insert(owed.clone(), leases.into_iter().collect());
                self.seen.insert(owed);
            }
            Line::Granted { granted, lease } => {
                self.owed.entry(granted).or_default().insert(lease);
            }
        }
    }

    /// The oldest lease any member may still hand off under (`owed`, and the coordinator's
    /// leases): Some(None) when none may; None while that isn't known (the coordinator hasn't said
    /// since the open, or a member it knows hasn't beaten since the queue began keeping what each
    /// owes: it may hold any lease from before).
    fn lease_floor(&self) -> Option<Option<Lease>> {
        let (known, live) = self.known.as_ref()?;
        if known.iter().any(|m| !self.seen.contains(m)) {
            return None;
        }
        Some(self.owed.values().flatten().copied().chain(*live).min())
    }

    /// The deletions no lease that may still be handed off is as old as (`lease_floor`) let go: a hand-off
    /// they'd refuse can't come any more (but those being removed, or kept and still queued).
    fn prune(&mut self) {
        let Some(floor) = self.lease_floor() else { return };
        let (removing, queued) = (&self.removing, &self.queued);
        self.deleted
            .retain(|n, (_, l)| removing.contains(n) || queued.contains_key(n) || floor.is_some_and(|f| f <= *l));
    }

    /// The lines made written and `fsync`ed (once per change); the file rewritten whole once it
    /// has grown to four times what it holds. Whether they're on the disk.
    fn flush(&mut self) -> bool {
        if self.out.is_empty() {
            return true;
        }
        let out = std::mem::take(&mut self.out);
        let Some(path) = self.path.clone() else { return false };
        self.lines += out.iter().filter(|&&c| c == b'\n').count();
        let r = (|| -> Result<()> {
            let f = match self.file.as_mut() {
                Some(f) => f,
                None => self.file.insert(OpenOptions::new().create(true).append(true).open(&path)?),
            };
            f.write_all(&out)?;
            crate::seglog::flush(f, true)?;
            Ok(())
        })();
        let written = r.is_ok();
        if let Err(e) = r {
            eprintln!("maplog: GC's queue: can't write {}: {e:#} (held in memory)", path.display());
            self.file = None;
        }
        if self.lines > 4 * (self.queued.len() + self.deleted.len() + self.owed.len()) + 10_000 {
            self.prune();
            if let Err(e) = self.rewrite(&path) {
                eprintln!("maplog: GC's queue: can't rewrite {}: {e:#}", path.display());
            }
        }
        written
    }

    /// The oldest `seq` a client heard within `CURSOR_TTL_S` is at.
    fn floor(h: &Holders) -> Option<u64> {
        h.cursors.values().filter(|c| h.now.saturating_sub(c.heard) < CURSOR_TTL_S).map(|c| c.seq).min()
    }

    /// Whether queued `q` has outlasted its holders: `GRACE_S`, every cursor (`floor`), every live
    /// lease.
    fn outlasted(q: &Queued, floor: Option<u64>, h: &Holders) -> bool {
        h.now.saturating_sub(q.at) >= GRACE_S
            && floor.is_none_or(|s| s >= q.seq)
            && h.oldest_lease.is_none_or(|t| t > q.at)
    }

    /// Whether `n` is held now, as a tell is answered: a holder names it, or it's queued and
    /// hasn't outlasted its grace, a cursor or a live lease.
    fn holds(&self, n: &str, floor: Option<u64>, h: &Holders) -> bool {
        self.held(n) || self.queued.get(n).is_some_and(|q| !Self::outlasted(q, floor, h))
    }

    /// The names due by the queue's rules, by `take`, sorted (not those being removed).
    fn due_by(&self, h: &Holders, take: &dyn Fn(&str) -> bool) -> Vec<String> {
        if self.records.is_none() {
            return Vec::new();
        }
        let floor = Self::floor(h);
        let mut v: Vec<String> = self
            .queued
            .iter()
            .filter(|(n, q)| !self.removing.contains(*n) && Self::outlasted(q, floor, h) && !self.held(n) && take(n))
            .map(|(n, _)| n.clone())
            .collect();
        v.sort();
        v
    }

    fn rewrite(&mut self, path: &Path) -> Result<()> {
        let mut b = Vec::new();
        let mut q: Vec<_> = self.queued.iter().collect();
        q.sort_by(|a, b| a.0.cmp(b.0));
        for (n, x) in q {
            serde_json::to_writer(&mut b, &Line::Queued { q: n.clone(), seq: x.seq, at: x.at })?;
            b.push(b'\n');
        }
        // (Each mark as the lines that make it: gone, a `Deleted`; being removed, a `Removing`, twice
        // when told again; kept and still queued, a `Removing` and a `Kept`.)
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        enum Is {
            Gone,
            Removing,
            Retold,
            Kept,
        }
        let mut by: BTreeMap<(Is, u64, Lease), Vec<String>> = BTreeMap::new();
        for (n, (at, lease)) in &self.deleted {
            let is = if self.retold.contains(n) {
                Is::Retold
            } else if self.removing.contains(n) {
                Is::Removing
            } else if self.queued.contains_key(n) {
                Is::Kept
            } else {
                Is::Gone
            };
            by.entry((is, *at, *lease)).or_default().push(n.clone());
        }
        for ((is, at, lease), mut names) in by {
            names.sort();
            let lines = match is {
                Is::Gone => vec![Line::Deleted { deleted: names, at, lease }],
                Is::Removing => vec![Line::Removing { removing: names, at, lease }],
                Is::Retold => vec![
                    Line::Removing { removing: names.clone(), at, lease },
                    Line::Removing { removing: names, at, lease },
                ],
                Is::Kept => vec![Line::Removing { removing: names.clone(), at, lease }, Line::Kept { kept: names }],
            };
            for l in lines {
                serde_json::to_writer(&mut b, &l)?;
                b.push(b'\n');
            }
        }
        for (m, leases) in &self.owed {
            let lines = if self.seen.contains(m) {
                vec![Line::Owed { owed: m.clone(), leases: leases.iter().copied().collect() }]
            } else {
                leases.iter().map(|l| Line::Granted { granted: m.clone(), lease: *l }).collect()
            };
            for l in lines {
                serde_json::to_writer(&mut b, &l)?;
                b.push(b'\n');
            }
        }
        for m in self.seen.iter().filter(|m| !self.owed.contains_key(*m)) {
            serde_json::to_writer(&mut b, &Line::Owed { owed: m.clone(), leases: Vec::new() })?;
            b.push(b'\n');
        }
        self.file = None;
        crate::seglog::write_durable(path, &b)?;
        self.lines = b.iter().filter(|&&c| c == b'\n').count();
        Ok(())
    }
}

impl GcQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens the queue in `dir` (the map log's folder), its holders' index started from `map`.
    /// What was queued in memory before (a records save seen first) is kept and written. A last
    /// line cut short (a write stopped midway) is dropped; another that doesn't read is an error.
    pub fn open(&self, dir: &Path, map: &Map) -> Result<()> {
        let path = dir.join(FILE);
        let text = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let mut lines = Vec::new();
        let parts: Vec<&[u8]> = text.split(|&c| c == b'\n').collect();
        let last = parts.len().saturating_sub(1);
        let mut good = 0;
        for (i, l) in parts.iter().enumerate() {
            if i == last {
                // (A last line with no newline: a write cut short.)
                if !l.is_empty() {
                    eprintln!("maplog: GC's queue: a torn last line of {} dropped", path.display());
                }
                break;
            }
            if !l.is_empty() {
                lines.push(
                    serde_json::from_slice::<Line>(l).with_context(|| format!("{}: line {}", path.display(), i + 1))?,
                );
            }
            good += l.len() + 1;
        }
        if good < text.len() {
            OpenOptions::new().write(true).open(&path)?.set_len(good as u64)?;
        }
        let mut g = self.lock();
        let before = std::mem::take(&mut g.queued);
        g.lines = lines.len();
        for l in lines {
            g.apply(l);
        }
        g.start(map);
        g.path = Some(path);
        g.file = None;
        for (n, q) in before {
            g.queue(&n, q.seq, q.at);
        }
        // (A name the map or the records name now leaves the queue: taken while the lead was down;
        // so does one no chunk ever takes, queued before the queue kept them out.)
        let held: Vec<String> = g.queued.keys().filter(|n| g.held(n) || !g.taken_ever(n)).cloned().collect();
        for n in held {
            g.take(&n);
        }
        g.flush();
        Ok(())
    }

    /// The map's log started at `map` (seeded): its names the map's holders.
    pub fn start(&self, map: &Map) {
        self.lock().start(map);
    }

    /// Batch `b` appended to the map's log (at `now`): the names it sets taken, those it frees
    /// queued unless the records name them.
    pub fn batch(&self, b: &Batch, now: u64) {
        let mut g = self.lock();
        g.map_seq = b.seq;
        for (k, v) in &b.set {
            if let Some(n) = k.starts_with("f/").then(|| super::content_of(v)).flatten() {
                g.take(&n);
                g.map.insert(n);
            }
        }
        for n in &b.freed {
            g.map.remove(n);
            g.queue(n, b.seq, now);
        }
        g.flush();
    }

    /// The records as saved now (`id`: their term and number; `names`: the content names they
    /// hold; at `now`): the names they've dropped since the last seen are queued unless the map
    /// names them, those they name now taken; the names hand-offs brought before them (`bringing`)
    /// that they don't name queued again from when they were brought. The first seen only start
    /// the index (what was dropped before them is the orphan sweep's). The same `id` again
    /// changes nothing.
    pub fn records<'a>(&self, id: (u64, u64), names: impl Iterator<Item = &'a String>, now: u64) {
        let mut g = self.lock();
        if g.records.as_ref().is_some_and(|(k, _)| *k == id) {
            return;
        }
        let names: HashSet<String> = names.cloned().collect();
        let was = g.records.replace((id, names)).map(|(_, w)| w);
        let (added, dropped): (Vec<String>, Vec<String>) = {
            let now_names = &g.records.as_ref().expect("set above").1;
            match &was {
                Some(w) => (
                    now_names.iter().filter(|n| !w.contains(*n)).cloned().collect(),
                    w.iter().filter(|n| !now_names.contains(*n)).cloned().collect(),
                ),
                None => (g.queued.keys().filter(|n| now_names.contains(*n)).cloned().collect(), Vec::new()),
            }
        };
        for n in &added {
            g.take(n);
        }
        let seq = g.map_seq;
        for n in &dropped {
            g.queue(n, seq, now);
        }
        for (n, at) in std::mem::take(&mut g.brought) {
            g.queue(&n, seq, at);
        }
        g.flush();
    }

    /// The names due now (sorted): none while the records haven't been seen (a holder unknown),
    /// nor those being removed.
    pub fn due(&self, h: &Holders) -> Vec<String> {
        self.lock().due_by(h, &|_| true)
    }

    /// Those due now that `take` lets a chunk take (the queue's own: agentcore::agent::gc::by_the_queue
    /// in pipeline), sorted.
    pub fn due_by(&self, h: &Holders, take: &dyn Fn(&str) -> bool) -> Vec<String> {
        self.lock().due_by(h, take)
    }

    /// What holds the queued names that aren't due (`due_by`'s rules, by `take`; not those being
    /// removed), for the status (task #1136: a laptop's map server's cursor held GC for days and
    /// nothing said so). A name counts under each holder keeping it.
    pub fn holding(&self, h: &Holders, take: &dyn Fn(&str) -> bool) -> Holding {
        let g = self.lock();
        let floor = Inner::floor(h);
        let live: Vec<(&String, &Cursor)> =
            h.cursors.iter().filter(|(_, c)| h.now.saturating_sub(c.heard) < CURSOR_TTL_S).collect();
        let mut out = Holding { records_unseen: g.records.is_none(), ..Default::default() };
        let mut by_cursor: BTreeMap<&String, usize> = BTreeMap::new();
        // (No name queued is held: queueing refuses one, and one the map, the records or a
        // hand-off names comes off the queue.)
        for (n, q) in g.queued.iter().filter(|(n, _)| !g.removing.contains(*n)) {
            if !out.records_unseen && Inner::outlasted(q, floor, h) && take(n) {
                continue;
            }
            out.queued += 1;
            if h.now.saturating_sub(q.at) < GRACE_S {
                out.grace += 1;
                let ends = q.at + GRACE_S;
                out.grace_ends = Some(out.grace_ends.map_or(ends, |e| e.min(ends)));
            }
            for (name, _) in live.iter().filter(|(_, c)| c.seq < q.seq) {
                *by_cursor.entry(name).or_default() += 1;
            }
            if h.oldest_lease.is_some_and(|t| t <= q.at) {
                out.lease += 1;
            }
            if !take(n) {
                out.not_taken += 1;
            }
        }
        out.lease_from = h.oldest_lease.filter(|_| out.lease > 0);
        out.cursors = by_cursor.into_iter().map(|(n, k)| (n.clone(), h.cursors[n].clone(), k)).collect();
        out
    }

    /// The `gc` job's next chunk, up to `max` names: first those of a chunk told and not
    /// gone (the job killed, or its gone not heard), told again, the rest of the chunk the names
    /// due that `take` lets it take. Each is checked against its holders as of now (the map, the
    /// records, a hand-off being merged, or queued and not outlasted `h`): held, a name of a chunk
    /// before is kept (no longer being removed, taken off the queue when the map or the records
    /// name it, but still marked: the job before may have removed it, so a hand-off of an older
    /// lease bringing it is still refused); the others are marked deleted, `lease` the newest
    /// granted now, on the disk before this answers. An error, nothing marked, while the records
    /// haven't been seen (a holder unknown) or the marks can't be written.
    pub fn chunk(&self, h: &Holders, lease: Lease, max: usize, take: &dyn Fn(&str) -> bool) -> Result<Vec<String>> {
        let mut g = self.lock();
        anyhow::ensure!(g.records.is_some(), "the lead hasn't seen the records yet");
        let floor = Inner::floor(h);
        let (mut out, mut freed) = (Vec::new(), Vec::new());
        for n in g.removing.iter() {
            if out.len() >= max {
                break;
            }
            if g.holds(n, floor, h) {
                freed.push(n.clone());
            } else {
                out.push(n.clone());
            }
        }
        if !freed.is_empty() {
            // (Not released: the job before may have removed them, so their marks stay.)
            g.put(Line::Kept { kept: freed.clone() });
            for n in &freed {
                if g.held(n) {
                    g.take(n);
                }
            }
        }
        let left = max.saturating_sub(out.len());
        out.extend(g.due_by(h, take).into_iter().take(left));
        if !out.is_empty() {
            g.put(Line::Removing { removing: out.clone(), at: h.now, lease });
        }
        anyhow::ensure!(g.flush(), "the marks aren't on the lead's disk");
        Ok(out)
    }

    /// A sweep's `names` about to be removed (by its own rules: the gate's copies): those
    /// something holds as of now answered (the map, the records or a hand-off name them, or
    /// they're queued and haven't outlasted `h`: the sweep's roots are as old as its run), the rest
    /// marked as `chunk` marks them. Errors as `chunk`'s.
    pub fn removing(&self, names: &[String], h: &Holders, lease: Lease) -> Result<Vec<String>> {
        let mut g = self.lock();
        anyhow::ensure!(g.records.is_some(), "the lead hasn't seen the records yet");
        let floor = Inner::floor(h);
        let (held, free): (Vec<String>, Vec<String>) = names.iter().cloned().partition(|n| g.holds(n, floor, h));
        if !free.is_empty() {
            g.put(Line::Removing { removing: free, at: h.now, lease });
        }
        anyhow::ensure!(g.flush(), "the marks aren't on the lead's disk");
        Ok(held)
    }

    /// The job's `gone`, removed (or not there), at `at`: off the queue, each mark's lease
    /// `lease`, the newest granted now (a lease granted while it went refused too); and its
    /// `released`, told and not removed (it yielded first): queued again, unmarked, but those told
    /// more than once, which the job before may have removed, kept marked. An error when
    /// that can't be on the disk (the names then stay being removed: the next chunk takes them
    /// again).
    pub fn gone(&self, gone: &[String], released: &[String], at: u64, lease: Lease) -> Result<()> {
        let mut g = self.lock();
        if !gone.is_empty() {
            g.put(Line::Gone { gone: gone.to_vec(), at, lease });
        }
        let released: Vec<String> = released.iter().filter(|n| g.removing.contains(*n)).cloned().collect();
        if !released.is_empty() {
            g.put(Line::Released { released });
        }
        anyhow::ensure!(g.flush(), "what went isn't on the lead's disk");
        Ok(())
    }

    /// The orphan sweep's `names` (content-named files on the NAS old enough that no job
    /// still holds them by its upload): those nothing holds and not queued queued, freed `now` at
    /// the map's `seq` (so a lease granted before they were found holds them, and every cursor
    /// must reach the map they were found at). How many. An error while the records haven't been
    /// seen.
    pub fn orphans(&self, names: &[String], now: u64) -> Result<usize> {
        let mut g = self.lock();
        anyhow::ensure!(g.records.is_some(), "the lead hasn't seen the records yet");
        let (seq, before) = (g.map_seq, g.queued.len());
        for n in names {
            g.queue(n, seq, now);
        }
        let added = g.queued.len() - before;
        g.flush();
        Ok(added)
    }

    /// Hand-off names `names` as the merge takes it (its lease `lease`, at `now`): why it's
    /// refused (a name being removed, or deleted after its lease was granted: its job may have
    /// found the file on the NAS before it went); else they're held (off the queue) until
    /// the records after it are seen (`records`), so no chunk takes one meanwhile.
    pub fn bringing<'a>(
        &self,
        names: impl Iterator<Item = &'a String> + Clone,
        lease: Lease,
        now: u64,
    ) -> Option<Refused> {
        let mut g = self.lock();
        for n in names.clone() {
            if g.removing.contains(n) {
                return Some(Refused::Removing(n.clone()));
            }
            if let Some((at, l)) = g.deleted.get(n) {
                if *l >= lease {
                    return Some(Refused::Deleted(n.clone(), *at));
                }
            }
        }
        for n in names {
            g.brought.insert(n.clone(), now);
            g.take(n);
        }
        g.flush();
        None
    }

    /// The first of `names` deleted after lease `lease` was granted (the deletion's newest lease is
    /// it or after it), and when.
    pub fn deleted_under<'a>(&self, names: impl Iterator<Item = &'a String>, lease: Lease) -> Option<(String, u64)> {
        let g = self.lock();
        for n in names {
            if let Some((at, l)) = g.deleted.get(n) {
                if *l >= lease {
                    return Some((n.clone(), *at));
                }
            }
        }
        None
    }

    /// Lease `lease` granted to `member`: owed until a beat of its leaves it out.
    pub fn granted(&self, member: &str, lease: Lease) {
        let mut g = self.lock();
        if g.owed.get(member).is_some_and(|o| o.contains(&lease)) {
            return;
        }
        g.put(Line::Granted { granted: member.to_string(), lease });
        g.flush();
    }

    /// `member`'s beat: `leases`, every lease it may still hand off under (those it
    /// holds, those it keeps a hand-off of, those the coordinator holds for it), all it owes now.
    /// Its owner's release of it (gone for good) says none.
    pub fn beat(&self, member: &str, leases: BTreeSet<Lease>) {
        let mut g = self.lock();
        let empty = BTreeSet::new();
        if g.seen.contains(member) && g.owed.get(member).unwrap_or(&empty) == &leases {
            return;
        }
        g.put(Line::Owed { owed: member.to_string(), leases: leases.into_iter().collect() });
        g.owed.retain(|_, o| !o.is_empty());
        g.prune();
        g.flush();
    }

    /// What the lead's coordinator holds now: the members it knows (each of which must have beaten
    /// since the queue began keeping what each owes before any deletion is let go), and its oldest
    /// job's lease. The deletions no lease that may still hand off is as old as then let go.
    pub fn leases(&self, known: BTreeSet<String>, oldest: Option<Lease>) {
        let mut g = self.lock();
        g.known = Some((known, oldest));
        g.prune();
    }

    /// How many deletions are kept for the merge's refusal.
    pub fn deletions_kept(&self) -> usize {
        self.lock().deleted.len()
    }

    /// The top folders of what the map and the records name (the orphan sweep's).
    pub fn tops(&self) -> BTreeSet<String> {
        let g = self.lock();
        let records = g.records.iter().flat_map(|(_, r)| r.iter());
        g.map.iter().chain(records).filter_map(|n| n.split_once('/').map(|(t, _)| t.to_string())).collect()
    }

    /// The names queued (those being removed among them).
    pub fn len(&self) -> usize {
        self.lock().queued.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The names told and not yet gone.
    pub fn removing_now(&self) -> Vec<String> {
        self.lock().removing.iter().cloned().collect()
    }

    /// When the oldest queued name was freed.
    pub fn oldest(&self) -> Option<u64> {
        self.lock().queued.values().map(|q| q.at).min()
    }

    /// Whether `n` is queued.
    pub fn queued(&self, n: &str) -> Option<Queued> {
        self.lock().queued.get(n).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file rewritten whole keeps every mark as it was: gone, being removed, told again (never
    /// released unmarked), and kept while still queued.
    #[test]
    fn a_rewrite_keeps_every_mark() {
        let d = tempfile::tempdir().unwrap();
        let m = Map::new(1, "t1".into(), Default::default());
        let q = GcQueue::default();
        q.open(d.path(), &m).unwrap();
        q.records((1, 1), std::iter::empty(), 100);
        let names: Vec<String> = ["a", "b", "c", "d", "e"].map(|n| format!("{n}.0000000000000000.pack")).to_vec();
        q.orphans(&names, 100).unwrap();
        let none = BTreeMap::new();
        let h = Holders { cursors: &none, oldest_lease: None, now: 100 + GRACE_S };
        let (l1, l2) = (Lease { epoch: 1, n: 1 }, Lease { epoch: 1, n: 2 });
        assert_eq!(q.chunk(&h, l1, 4, &|_| true).unwrap(), names[..4]);
        // (a gone; b, c, d told again, e first told; then c let go (kept: told twice) and d kept.)
        q.gone(&names[..1], &[], 100 + GRACE_S, l1).unwrap();
        assert_eq!(q.chunk(&h, l2, 4, &|_| true).unwrap(), names[1..]);
        q.gone(&[], &names[2..3], 100 + GRACE_S, l2).unwrap();
        {
            let mut g = q.lock();
            g.put(Line::Kept { kept: vec![names[3].clone()] });
            let path = g.path.clone().unwrap();
            g.rewrite(&path).unwrap();
        }
        let back = GcQueue::default();
        back.open(d.path(), &m).unwrap();
        let (a, b) = (q.lock(), back.lock());
        assert_eq!(a.removing, b.removing);
        assert_eq!(a.retold, b.retold);
        assert_eq!(a.deleted, b.deleted);
        assert_eq!(a.queued, b.queued);
        assert_eq!(b.removing.iter().cloned().collect::<Vec<_>>(), [names[1].clone(), names[4].clone()]);
        assert!(b.retold.contains(&names[1]) && !b.retold.contains(&names[4]));
        assert!(b.deleted.contains_key(&names[2]) && b.queued.contains_key(&names[2]), "kept, still queued");
    }

    /// What holds the names queued and not due (task #1136): each holder with the names it keeps,
    /// a cursor unheard `CURSOR_TTL_S` none, the due names counted under nothing; nothing held,
    /// nothing said.
    #[test]
    fn holding_says_what_keeps_each_name() {
        let d = tempfile::tempdir().unwrap();
        let m = Map::new(5, "t5".into(), Default::default());
        let q = GcQueue::default();
        q.open(d.path(), &m).unwrap();
        let none = BTreeMap::new();
        let names: Vec<String> = ["a", "b", "c"].map(|n| format!("{n}.0000000000000000.pack")).to_vec();
        q.records((1, 1), std::iter::empty(), 100);
        // (Queued at the map's seq 5: a and b freed at 100, c at 5000.)
        q.orphans(&names[..2], 100).unwrap();
        q.orphans(&names[2..], 5000).unwrap();
        let now = 100 + CURSOR_TTL_S;
        let cursor = |seq, heard| Cursor { seq, heard, at: heard, ..Default::default() };
        // (m1 one behind the names' seq holds them; m6 at it holds none; m4's, behind, lapsed.)
        let cursors: BTreeMap<String, Cursor> = [
            ("server/m1".into(), cursor(4, now - 60)),
            ("server/m6".into(), cursor(5, now - 60)),
            ("mirror/m4".into(), cursor(0, now - CURSOR_TTL_S)),
        ]
        .into();
        // (The oldest live lease granted as c was freed: c held, a and b not.)
        let h = Holders { cursors: &cursors, oldest_lease: Some(5000), now };
        let held = q.holding(&h, &|n| !n.starts_with('b'));
        assert_eq!(held.queued, 3);
        assert!(!held.records_unseen);
        assert_eq!(
            held.cursors,
            vec![("server/m1".to_string(), cursors["server/m1"].clone(), 3)],
            "m6 at their seq holds none, the mirror's lapsed"
        );
        assert_eq!((held.lease, held.lease_from), (1, Some(5000)), "c freed as the lease was granted");
        assert_eq!((held.grace, held.not_taken), (0, 1));
        // (The cursor gone and the lease ended: a and c due, not counted; b, which no chunk takes, alone.)
        let h = Holders { cursors: &none, oldest_lease: None, now: 5000 + GRACE_S - 1 };
        let held = q.holding(&h, &|n| !n.starts_with('b'));
        assert_eq!((held.queued, held.grace, held.grace_ends, held.not_taken), (2, 1, Some(5000 + GRACE_S), 1));
        assert!(held.cursors.is_empty() && held.lease == 0 && held.lease_from.is_none());
        let h = Holders { cursors: &none, oldest_lease: None, now: 5000 + GRACE_S };
        assert_eq!(q.holding(&h, &|_| true), Holding::default(), "every name due");
    }

    /// Task #1136: a queue `taking` only some names never queues another (a batch's, a records
    /// save's, an orphan), and one queued before (a file of a queue that kept every name) leaves
    /// it as it opens, said so in its file.
    #[test]
    fn a_name_no_chunk_ever_takes_is_never_queued() {
        let d = tempfile::tempdir().unwrap();
        let m = Map::new(1, "t1".into(), Default::default());
        let (kept, never) =
            ("work/a.0000000000000000.pack".to_string(), "sources/inputs/b.0000000000000000.zip".to_string());
        let every = GcQueue::default();
        every.open(d.path(), &m).unwrap();
        every.records((1, 1), std::iter::empty(), 100);
        every.orphans(&[kept.clone(), never.clone()], 100).unwrap();
        assert_eq!(every.len(), 2);
        let takes: fn(&str) -> bool = |n| !n.starts_with("sources/");
        let q = GcQueue::taking(takes);
        q.open(d.path(), &m).unwrap();
        assert!(q.queued(&kept).is_some() && q.queued(&never).is_none(), "dropped as it opened");
        let back = GcQueue::taking(takes);
        back.open(d.path(), &m).unwrap();
        assert_eq!(back.len(), 1, "its file says it went");
        q.records((1, 1), std::iter::empty(), 100);
        q.orphans(std::slice::from_ref(&never), 200).unwrap();
        q.records((1, 2), [never.clone()].iter(), 200);
        q.records((1, 3), std::iter::empty(), 300);
        let freed = Batch { seq: 2, freed: vec![never.clone()], ..Default::default() };
        q.batch(&freed, 400);
        assert!(q.queued(&never).is_none() && q.len() == 1, "never queued");
    }

    /// A deletion is kept while a lease up to its own may still be handed off: not known while a
    /// member the coordinator knows hasn't beaten since the queue began keeping what each owes; a
    /// lease granted owed until a beat of its member leaves it out; across a restart. Then let go.
    #[test]
    fn deletions_go_once_no_older_lease_is_owed() {
        let d = tempfile::tempdir().unwrap();
        let m = Map::new(1, "t1".into(), Default::default());
        let q = GcQueue::default();
        q.open(d.path(), &m).unwrap();
        q.records((1, 1), std::iter::empty(), 100);
        let x = vec!["x.0000000000000000.pack".to_string()];
        let none = BTreeMap::new();
        let h = Holders { cursors: &none, oldest_lease: None, now: 100 };
        let mark = Lease { epoch: 1, n: 5 };
        q.removing(&x, &h, mark).unwrap();
        q.gone(&x, &[], 100, mark).unwrap();
        let known: BTreeSet<String> = ["m2".to_string(), "m4".to_string()].into();
        // (Not known yet: kept.)
        q.leases(known.clone(), None);
        assert_eq!(q.deletions_kept(), 1, "m2 and m4 not heard since");
        q.granted("m4", Lease { epoch: 1, n: 3 });
        q.beat("m2", BTreeSet::new());
        assert_eq!(q.deletions_kept(), 1, "m4 not heard since");
        q.beat("m4", [Lease { epoch: 1, n: 3 }].into());
        assert_eq!(q.deletions_kept(), 1, "m4 owes 1-3, older than the mark");
        // (A lease of the coordinator's as old holds it too.)
        q.leases(known.clone(), Some(Lease { epoch: 1, n: 4 }));
        q.beat("m4", BTreeSet::new());
        assert_eq!(q.deletions_kept(), 1);
        // Across a restart, what each owes: m4 granted 1-6 (newer), owes nothing older.
        q.granted("m4", Lease { epoch: 1, n: 6 });
        let back = GcQueue::default();
        back.open(d.path(), &m).unwrap();
        back.leases(known.clone(), None);
        assert_eq!(back.deletions_kept(), 0, "no lease as old as it may be handed off");
        assert_eq!(back.lock().owed.get("m4").cloned().unwrap_or_default(), [Lease { epoch: 1, n: 6 }].into());
        q.leases(known, None);
        assert_eq!(q.deletions_kept(), 0);
    }
}
