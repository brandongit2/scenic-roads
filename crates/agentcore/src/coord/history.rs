//! What happened in the build, in order (the build page's activity: docs/coordinator.md, The page):
//! each job the lead started and ended, each lease a worker took, handed back, failed or let
//! lapse, each task done or failed, the catalogues written and the map tiles planned, the pauses,
//! the workers first heard from, the devices let help or not, the agents started, the
//! lead's conditions changing, and each Mac's build caches cleared or freed (a member's: noted
//! to the lead with its beats, crate::coord::notes). Kept on the lead's disk, a file a UTC day
//! (`history/<day>.jsonl`, a line an event, every day kept for good: crate::agent::poolstore), and
//! in its coordinator's memory (the last week's, each event without its `data`), served from memory
//! by `/api/history` (the events after a number) and summed by the hour for the page (`rates`).

use crate::agent::poolstore;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// The days of history the coordinator's memory holds (today's and the six before); its files keep
/// every day (crate::agent::poolstore).
pub const DAYS: u64 = 7;
/// How long events are kept (seconds): the one bound of what memory holds. Measured 13 Nov on a
/// copy of the lead's file (task #1160 review, the M1): a week was 57,800 events, ~55 MB in memory
/// without their `data` (~0.95 KB an event, a copy's growth of the process; its JSON ~18 MB), the
/// process ~80 MB larger once loaded; ten times that, ~0.55 GB and ~0.75 GB. A reader holding the
/// last copy (`History::all`: the forecast, the swarm's rates) as an event comes makes another
/// (0.03 s, 0.3 s at ten times, under the coordinator's lock). The `data` (the catalogues', the
/// merges', the leases' grants) is read from the files, by publishing's times (crate::pubtimes)
/// and a job's page (its lease's grant: `data_in_file`), but what `keep` keeps in memory (a
/// "planned"'s, a lease's `sized_s`).
pub const KEEP_S: u64 = DAYS * 86400;

/// One thing that happened.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Its number: each event's is one more than the one before's, across restarts.
    #[serde(default)]
    pub seq: u64,
    /// When (unix seconds).
    #[serde(default)]
    pub t: u64,
    /// What: "start" and "end" (a lead's job), "lease", "done", "fail" and "lapse" (a worker's
    /// job), "task", "task-fail" and "task-back" (a task given back unfinished, not failed),
    /// "catalog" (a catalogue written: its `n`, its job's time and its crate::pubtimes::CatalogueStats),
    /// "merged" (journal entries merged: their keys), "brake" (a Mac's failed jobs of a
    /// step held the step from it, its note saying so: crate::coord::sched::brake_words), "refused" (a hand-off the lead's merge refused,
    /// its targets offered again: its member's Mac, job, targets and why, crate::coord::Coordinator::merged), "retry" (a page's retry: its
    /// step, none for any, and target, whose failures and refusals were forgotten, its note who asked: crate::coord::Coordinator::clear_failed), "adopt" (a Mac's map server at the map's `n`, its
    /// `worker` the Mac: crate::pubtimes::ADOPT), "mirror-start" and "mirror-end" (its mirror's round at
    /// `n` begun and through: crate::pubtimes::MIRROR_START, MIRROR_END), "planned" (map tiles first
    /// planned: crate::pubtimes::planned_event), "pause" and "resume", "worker" (first heard from), "device" (a device's ask to
    /// help accepted or declined, a device forgotten: its asks aren't), "agent" (one started),
    /// "conditions" (the lead's changed), "member" (a member coming into touch or going out of it,
    /// as the lead sees it: crate::agent::lead::membership), "caches" (a Mac's build caches cleared on its
    /// owner's ask, or freed toward its room target: what was freed, in the note).
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// The job run it's about (jobrt::jobid): a worker's job from its "lease" to its end, a lead's
    /// own from its "start" to its "end", a cancel, a task. Under the key `lease` in an event from
    /// before job ids, its lease's number alone, read as `0-<n>` (epoch 0: the one it was granted in
    /// unsaid); an app before them reads none from an event since.
    #[serde(default, alias = "lease", deserialize_with = "job_or_lease", skip_serializing_if = "Option::is_none")]
    pub job: Option<jobrt::jobid::JobId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// How long it took (an end, a done or fail: its job's run from its start, its lease's
    /// crate::coord::lease::Lease::ran, whatever restart or take-over came between; a task).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    /// On a lead's own job's "end": its targets not done are held against its Mac (it failed, or
    /// the memory guard stopped it: crate::coord::Coordinator::finish_failed), what the lead's
    /// restart recalls the hold from (crate::coord's `seed_backoff`). A member's job says so by
    /// its "done" (`ok` false) or "fail" (not "stopped: "). Events before task #1447 have none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// On a member's "done" well: its job did only some of its lease's targets (paused after
    /// them), `targets` those, its `secs` the whole run's, no target's own measure
    /// (crate::agent::forecast::ended leaves it out; task #1514 review).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Of a failed job's targets, those it failed on (crate::agent's `failed_on`: those it named,
    /// or the one under way as it was killed), held alone against its Mac: on the lead's own
    /// "end" that `held`, a member's "fail" not interrupted, its "done" that failed. None (an
    /// event before task #1567, or a job that named none): every target not done is held.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    /// Why a failed job's failure isn't its Mac's fault (crate::coord::Fail::excused: stopped by
    /// the memory guard, z6 tiles set aside alone), on the events `failed` is: not counted toward
    /// its Mac's brake on its step (crate::coord::sched::Brakes).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub excused: String,
    /// What the job does (its description), for a start and an end.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub what: String,
    /// In words: how it ended, why it failed, what changed, who paused.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// The catalogue it's about (a "catalog": the one written).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u64>,
    /// What else it says: a "catalog"'s crate::pubtimes::CatalogueStats and a "planned"'s units
    /// reaching each map tile, for publishing's times (crate::pubtimes); a "lease"'s grant
    /// (crate::coord's `granted_data`), for its job's page. In memory, only what `keep` keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// What a job waited on (a "start" or "lease", set by `History::add` from the forecast's
    /// dependencies: `Waits`): for each step its targets wait on, the job of that step that finished
    /// last among those they wait on, by its "end" or "done" event's number; sorted. Events before
    /// task #791 have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<u64>,
    /// The way its step ran (crate::coord::cost_version, the lead's code's), on an "end", "done" or "fail"
    /// of a step (a stopped run's progress is read only of the way its step runs now, `forecast::partials`): two runs of a target compare (crate::paces) only when it's the same. Events
    /// before task #926 have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<u32>,
    /// The longest its job went with nothing of its work moving, as the lead heard its beats (s:
    /// crate::coord::lease::Lease::still_most), on an "end" or "done" of a leased job the lead heard
    /// from its start (none of a lease `taken_up`, task #992): its step's usual stillness
    /// (`History::still_p90s`). Events before task #986 have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub still_s: Option<u64>,
    /// Its job's rate in each unit its progress line said (units a second over the time its parts
    /// in that unit took: crate::coord::lease::Pace::rates), on the same events as `still_s`:
    /// its step's usual rates (`History::paces`). Events before task #990 have none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rates: BTreeMap<String, f64>,
    /// The longest its job's progress went without going on (s: Pace::gap_most; none when it never
    /// said its progress), on the same events: its step's usual wait for progress (`History::paces`).
    /// Events before task #990 have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_s: Option<u64>,
    /// The most threads its job counted for while it said its progress (Pace::threads_most), on
    /// the same events: a step's usual pace for a job of so many threads is taken from its runs
    /// that had no more (`Paces`). Events before task #990 have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
    /// How far its job's progress had got when it stopped short (a pause, a lapse, a restart: its
    /// last part's done and total in its unit, and how long that part ran; crate::coord::lease::Pace::stopped_at):
    /// the forecast takes what is left of a target from it (`forecast::partials`). On a job's "end"
    /// (the lead's own) or "fail" that said its progress and didn't reach its total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    /// The times left its job's beats said by its progress against what was left in fact, its
    /// job ending then (s, [said, actual]: crate::coord::lease::Leases::take_left), on an "end" or
    /// "done" of a leased job: what a progress end is discounted by (`History::left_ratios`, task
    /// #1505 review). Events before it have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<[u64; 2]>,
    /// The member's note it was (crate::coord::notes), on an event a member noted to the lead: its
    /// line in the file is the lead's word that it took that note (`History::noted`), so a note is
    /// taken once whatever the lead's crashes. Events before task #1160 have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noted: Option<Box<super::notes::From>>,
    /// A "lease"'s time its grant was sized to (s: its `data`'s `sized_s`), in memory alone, where
    /// its `data` isn't kept (`keep`); None in the file, read from `data` there.
    #[serde(skip)]
    pub sized_s: Option<u32>,
}

/// Where a job's progress stood as it stopped (`Event::progress`): its last part (the target under
/// way, as its progress line's view said: a cost key, "<step> <target>", if any) stood at `done` of
/// `total` of its `unit`, having made `done` less `since` (what its first beat said already) in `secs`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub done: f64,
    pub total: f64,
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub since: f64,
    pub unit: String,
    pub secs: f64,
}

fn is_zero_f(x: &f64) -> bool {
    *x == 0.0
}

/// The fewest jobs a step's usual pace is taken from (`History::paces`): its 10th and 90th
/// percentiles each leave out a tenth of its jobs, the slowest or the longest, and with fewer than
/// ten that tenth is no whole job, the percentile its one slowest or longest job.
pub const ENOUGH: usize = 10;

/// What a step's runs measured of their pace (`History::paces`), from its jobs kept that ended
/// well: by step, each run's threads (the most it had), its longest wait for progress (s) and its
/// rate in each unit. A job is held to the runs of its step that had no more threads than it
/// (`usual`): more threads may make a job faster, never slower, so one running on fewer isn't
/// held to runs that had more.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paces {
    pub runs: BTreeMap<String, Vec<PaceRun>>,
}

/// One run's pace (`Paces`): its `Event::threads`, `gap_s` and `rates`.
#[derive(Clone, Debug, PartialEq)]
pub struct PaceRun {
    pub threads: u32,
    pub gap_s: Option<u64>,
    pub rates: BTreeMap<String, f64>,
}

impl Paces {
    /// Step `step`'s usual for a job of `threads` threads at most, from its runs that had no more,
    /// each from `ENOUGH` of them at least: the 90th percentile of their longest wait for progress
    /// (s), and the 10th of their rate in each unit. None when fewer runs said either.
    pub fn usual(&self, step: &str, threads: u32) -> (Option<u64>, BTreeMap<String, f64>) {
        let runs = self.runs.get(step).map_or(&[][..], Vec::as_slice);
        let within = || runs.iter().filter(|r| r.threads <= threads);
        let gaps: Vec<u64> = within().filter_map(|r| r.gap_s).collect();
        let gap = (gaps.len() >= ENOUGH).then(|| crate::needs::p90(gaps)).flatten();
        let mut by: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for r in within() {
            for (u, &x) in &r.rates {
                by.entry(u.clone()).or_default().push(x);
            }
        }
        (gap, by.into_iter().filter_map(|(u, v)| Some((u, p10(v)?))).collect())
    }
}

/// The 10th percentile (nearest rank) of `v`, with at least `ENOUGH` of them.
fn p10(mut v: Vec<f64>) -> Option<f64> {
    if v.len() < ENOUGH {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len().div_ceil(10) - 1])
}

impl Event {
    pub fn new(kind: &str) -> Event {
        Event { kind: kind.into(), ..Default::default() }
    }
}

/// The events kept as `History::all` hands them out: the history as it was then, oldest first,
/// read as a slice; a later event doesn't change it.
#[derive(Clone, Debug, Default)]
pub struct Events(std::sync::Arc<VecDeque<Event>>);

impl std::ops::Deref for Events {
    type Target = [Event];
    fn deref(&self) -> &[Event] {
        // (`History::all` made them one run, and a shared deque is never changed in place.)
        let (run, rest) = self.0.as_slices();
        debug_assert!(rest.is_empty());
        run
    }
}

/// The events kept, the last week's, in order.
#[derive(Debug)]
pub struct History {
    the_plan: &'static dyn crate::agent::seam::Plan,
    /// The days' folder (`poolstore::HISTORY`; None: memory alone).
    dir: Option<PathBuf>,
    /// Shared with the copies `all` hands out: one is copied only when an event comes while
    /// another holds the last.
    events: std::sync::Arc<VecDeque<Event>>,
    seq: u64,
    /// Each target's last finishing job kept (step, target) → its "end" or "done" event's number.
    built: HashMap<(String, String), u64>,
    waits: std::sync::Arc<Waits>,
    /// The event number when the last `Graph` came (or the history was loaded): the next graph's
    /// items were made after it, so a job of theirs that finished by it is an older one (`Waits::from`).
    set_at: u64,
    /// When the waits were last kept beside the file (unix s; `WAITS_KEEP_S`), and whether a keeping
    /// is under way (`KeepWaits`, written off the coordinator's lock): one at a time.
    waits_kept: u64,
    waits_keeping: bool,
    /// The last note taken of each member (`Event::noted`, crate::coord::notes): from the file's
    /// lines as it loads, then as notes are taken.
    noted: HashMap<String, super::notes::Noted>,
    /// The days memory has let go of so far (`let_go`), and the oldest day it holds.
    let_go: u64,
    front_day: Option<u64>,
}

/// Event `e`'s step and its progress estimates' ratios, what was left in fact over what was said
/// (`Event::left`), on an "end" or "done" that ended well (`History::left_ratios`).
pub fn left_ratios_of(e: &Event) -> Option<(&str, Vec<f64>)> {
    let ok = matches!(e.kind.as_str(), "end" | "done") && e.ok == Some(true) && !e.left.is_empty();
    let r = e.left.iter().filter(|p| p[0] > 0).map(|&[said, actual]| actual as f64 / said as f64).collect();
    ok.then_some((e.step.as_deref()?, r))
}

/// What of event `e`'s `data` memory keeps (`add`, `load`): a "planned"'s whole (the map tiles'
/// keys a restarted lead reads back from its coordinator's memory:
/// crate::pubtimes::PlannedNotes::begin; a few hundred a week, ~0.3 MB), and a "lease"'s
/// `sized_s` as `Event::sized_s` (the forecast's crate::agent::forecast::needs_pace reads it). Every
/// other's `data`, a lease's whole among them (crate::coord's `granted_data`, which a job's page
/// shows), is read from the file alone (`since_in_file`, `data_in_file`). Measured 19 Nov (task
/// #1413 review, a counting allocator): a lease's whole `data` as a JSON map is ~800 B of heap, its
/// `sized_s` alone as a one-key map still ~640 B (the map's node); as the field, 8 B inline in every
/// event (~0.5 MB for a week's 57,800) and no heap.
fn keep(e: &mut Event) {
    if e.kind == "lease" {
        e.sized_s = e.data.as_ref().and_then(|d| d.get("sized_s")?.as_u64()).and_then(|s| u32::try_from(s).ok());
    }
    if e.kind != "planned" {
        e.data = None;
    }
}

/// An event's number and time, read from its line without the rest (`since_in_file`'s filter).
#[derive(Deserialize)]
struct SeqT {
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    t: u64,
}

/// The forecast's dependencies (crate::agent::forecast's items): each item (step, target), the
/// items it waits on (`deps`, indices into `keys`) and the sets it waits on whole (`sets`, into
/// `groups`, each a list of items).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub keys: Vec<(String, String)>,
    pub deps: Vec<Vec<u32>>,
    pub sets: Vec<Vec<u32>>,
    pub groups: Vec<Vec<u32>>,
}

impl Graph {
    /// The same waits in less (task #867, for `KeptWaits`): an item that waits on nothing, has
    /// nothing `resolved` and that nothing waits on left out (what a next graph's items waited on
    /// is read from the items it shares with this one: one with no waits adds none); the same
    /// list of deps (two or more) that many items have, one set (`groups`) each names.
    pub fn compact(&self, resolved: &HashMap<(String, String), BTreeMap<String, u64>>) -> Graph {
        let n = self.keys.len();
        let mut used = vec![false; n];
        for i in 0..n {
            let waits = !self.deps[i].is_empty()
                || self.sets[i].iter().any(|&s| self.groups.get(s as usize).is_some_and(|g| !g.is_empty()));
            if waits || resolved.contains_key(&self.keys[i]) {
                used[i] = true;
                for &d in &self.deps[i] {
                    used[d as usize] = true;
                }
                for &s in &self.sets[i] {
                    for &d in self.groups.get(s as usize).into_iter().flatten() {
                        used[d as usize] = true;
                    }
                }
            }
        }
        let mut new_of = vec![u32::MAX; n];
        let mut keys = Vec::new();
        for i in (0..n).filter(|&i| used[i]) {
            new_of[i] = keys.len() as u32;
            keys.push(self.keys[i].clone());
        }
        let map = |v: &[u32]| -> Vec<u32> { v.iter().map(|&d| new_of[d as usize]).collect() };
        // (The sets named still, renumbered; a list of deps as long and as many times a set too.)
        let mut group_of: HashMap<Vec<u32>, u32> = HashMap::new();
        let mut groups: Vec<Vec<u32>> = Vec::new();
        let mut old_group: HashMap<u32, u32> = HashMap::new();
        let mut set_of = |v: Vec<u32>, groups: &mut Vec<Vec<u32>>| -> u32 {
            *group_of.entry(v.clone()).or_insert_with(|| {
                groups.push(v);
                groups.len() as u32 - 1
            })
        };
        // (A list only once is shorter inline than as a set.)
        let mut times: HashMap<&[u32], usize> = HashMap::new();
        for i in (0..n).filter(|&i| used[i] && self.deps[i].len() > 1) {
            *times.entry(&self.deps[i][..]).or_default() += 1;
        }
        let (mut deps, mut sets) = (Vec::new(), Vec::new());
        for i in (0..n).filter(|&i| used[i]) {
            let mut s: Vec<u32> = Vec::new();
            for &g in &self.sets[i] {
                let k = match old_group.get(&g) {
                    Some(&k) => k,
                    None => {
                        let k = set_of(map(self.groups.get(g as usize).map_or(&[][..], |v| v)), &mut groups);
                        old_group.insert(g, k);
                        k
                    }
                };
                s.push(k);
            }
            let d = map(&self.deps[i]);
            if d.len() > 1 && times.get(&self.deps[i][..]).is_some_and(|&t| t > 1) {
                s.push(set_of(d, &mut groups));
                deps.push(Vec::new());
            } else {
                deps.push(d);
            }
            sets.push(s);
        }
        Graph { keys, deps, sets, groups }
    }
}

/// What the targets not yet started wait on: the last forecast's `Graph`, and for each of its items
/// what it waited on that finished before that forecast was made (an earlier forecast's
/// dependencies, done since: gone from the last one's), step → the last job's event number.
#[derive(Debug, Default)]
pub struct Waits {
    graph: Graph,
    /// Finishes this number or older aren't what the graph's items wait on: an item still to run
    /// when it was made finished after (one finished before an earlier lead's, a restart, or a
    /// `scenic redo` is passed over, none named rather than a wrong one).
    from: u64,
    index: HashMap<(String, String), u32>,
    resolved: HashMap<(String, String), BTreeMap<String, u64>>,
}

/// The waits in place and the targets' last finishes (`History::waits_basis`).
pub struct WaitsBasis {
    old: std::sync::Arc<Waits>,
    built: HashMap<(String, String), u64>,
}

impl WaitsBasis {
    /// The waits of `graph` (the forecast's items' last), with what the items of the last one
    /// still in it waited on that's finished since kept (gone from `graph`: done before it was made).
    pub fn next(self, graph: Graph) -> Waits {
        let index: HashMap<(String, String), u32> =
            graph.keys.iter().enumerate().map(|(i, k)| (k.clone(), i as u32)).collect();
        let mut sets = HashMap::new();
        let mut resolved = HashMap::new();
        for (k, &i) in &self.old.index {
            if !index.contains_key(k) {
                continue;
            }
            let r = self.old.of(i, &self.built, &mut sets);
            if !r.is_empty() {
                resolved.insert(k.clone(), r);
            }
        }
        Waits { graph, from: 0, index, resolved }
    }
}

/// Into `out`, for each step, the last finishing job (`built`, after `from`) of the items `of` names in `g`.
fn last_per_step(
    g: &Graph,
    of: impl Iterator<Item = u32>,
    built: &HashMap<(String, String), u64>,
    from: u64,
    out: &mut BTreeMap<String, u64>,
) {
    for d in of {
        let Some(k) = g.keys.get(d as usize) else { continue };
        if let Some(&seq) = built.get(k).filter(|&&s| s > from) {
            let e = out.entry(k.0.clone()).or_default();
            *e = (*e).max(seq);
        }
    }
}

/// The history's waits as kept beside its file (`WAITS_FILE`, task #863, #1487): so a lead's
/// restart doesn't forget what the targets still to come waited on that had finished (their
/// graph's items gone from the next forecast's, they would never be named again). When they were
/// kept (unix s), the history's number when they came (`History::set_at`) and their own `from`,
/// the graph (`Graph::compact`) and what its items waited on that had finished. The numbers are
/// the history's own, which go on across its restarts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct KeptWaits {
    made_t: u64,
    set_at: u64,
    from: u64,
    graph: Graph,
    resolved: Vec<((String, String), Vec<(String, u64)>)>,
}

/// The waits to keep beside the history's file, handed out under the coordinator's lock
/// (`History::set_waits`) and written once it's let go (`write`): where, the waits (shared), the
/// history's number when they came and the time.
pub struct KeepWaits {
    path: PathBuf,
    waits: std::sync::Arc<Waits>,
    set_at: u64,
    pub at: u64,
}

impl KeepWaits {
    /// Compacted, serialized and written whole (`store::whole::write`); whether it was (a failure
    /// said).
    pub fn write(&self) -> bool {
        let kept = serde_json::to_vec(&self.waits.keep(self.at, self.set_at))
            .map_err(anyhow::Error::from)
            .and_then(|b| store::whole::write(&self.path, &b));
        match kept {
            Ok(()) => true,
            Err(e) => {
                eprintln!("coordinator: the history's waits not kept at {}: {e:#}", self.path.display());
                false
            }
        }
    }
}

/// The kept waits' file, beside the history's days' folder (`History::dir`).
pub const WAITS_FILE: &str = "history-waits.json";

/// The waits are kept this often at most (s): each forecast brings new ones (a minute apart), and a
/// restart reads back the last kept, its items still to come named from it as before.
pub const WAITS_KEEP_S: u64 = 300;

/// Kept waits older than this (s) aren't read back: the build moved on.
pub const WAITS_KEPT_FOR_S: u64 = 86_400;

impl Waits {
    /// As kept (`KeptWaits`), at `made_t`, having come at the history's number `set_at`.
    fn keep(&self, made_t: u64, set_at: u64) -> KeptWaits {
        let resolved =
            self.resolved.iter().map(|(k, r)| (k.clone(), r.iter().map(|(s, &n)| (s.clone(), n)).collect())).collect();
        KeptWaits { made_t, set_at, from: self.from, graph: self.graph.compact(&self.resolved), resolved }
    }

    /// Kept waits back as they were.
    fn from_kept(k: KeptWaits) -> Waits {
        let index = k.graph.keys.iter().enumerate().map(|(i, key)| (key.clone(), i as u32)).collect();
        let resolved = k.resolved.into_iter().map(|(key, r)| (key, r.into_iter().collect())).collect();
        Waits { graph: k.graph, from: k.from, index, resolved }
    }

    /// For each of `jobs` jobs to come, the finished jobs its items waited on (the numbers `resolved` holds
    /// for them), per step the last, sorted: `item_job` each item's job (`forecast::Runs`).
    pub fn by_job(&self, item_job: &[Option<u32>], jobs: usize) -> Vec<Vec<u64>> {
        let mut out: Vec<BTreeMap<&str, u64>> = vec![BTreeMap::new(); jobs];
        for (key, r) in &self.resolved {
            let Some(job) = self.index.get(key).and_then(|&i| item_job.get(i as usize).copied().flatten()) else {
                continue;
            };
            let Some(m) = out.get_mut(job as usize) else { continue };
            for (step, &seq) in r {
                let e = m.entry(step.as_str()).or_default();
                *e = (*e).max(seq);
            }
        }
        out.into_iter()
            .map(|m| {
                let mut v: Vec<u64> = m.into_values().collect();
                v.sort_unstable();
                v
            })
            .collect()
    }

    /// What item `i` of the graph waits on that's finished, step → the last job's number.
    fn of(
        &self,
        i: u32,
        built: &HashMap<(String, String), u64>,
        sets: &mut HashMap<u32, BTreeMap<String, u64>>,
    ) -> BTreeMap<String, u64> {
        let g = &self.graph;
        let mut out = self.resolved.get(&g.keys[i as usize]).cloned().unwrap_or_default();
        last_per_step(g, g.deps[i as usize].iter().copied(), built, self.from, &mut out);
        for &s in &g.sets[i as usize] {
            // (A set is shared by many items: worked out once.)
            let r = sets.entry(s).or_insert_with(|| {
                let mut r = BTreeMap::new();
                last_per_step(g, g.groups.get(s as usize).into_iter().flatten().copied(), built, self.from, &mut r);
                r
            });
            for (k, &v) in r.iter() {
                let e = out.entry(k.clone()).or_default();
                *e = (*e).max(v);
            }
        }
        out
    }
}

/// The events summed by the hour, for the page's activity: what each worker finished (its targets,
/// by step) and how long it was busy, and the build paused.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Rates {
    pub bucket_s: u64,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Row {
    /// The hour's start (unix seconds).
    pub t: u64,
    /// By worker, by step: the targets it finished (a task: one of its kind's, "tail" or "bldtile").
    pub done: BTreeMap<String, BTreeMap<String, u32>>,
    /// By worker: the seconds of the hour it was working.
    pub busy_s: BTreeMap<String, u64>,
    pub paused_s: u64,
}

/// An event's `job` (`Event::job`): a job id, or under `lease` in an event from before job ids,
/// its lease's number alone (a JSON number), read as `0-<n>`.
fn job_or_lease<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<jobrt::jobid::JobId>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Said {
        Id(jobrt::jobid::JobId),
        Lease(u64),
    }
    Ok(Option::<Said>::deserialize(d)?.map(|s| match s {
        Said::Id(j) => j,
        Said::Lease(n) => jobrt::jobid::JobId { epoch: 0, n },
    }))
}

fn now_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl History {
    /// What's kept in the days' folder `dir` (None: in memory alone), the last week's; its numbers
    /// going on from the highest its days' files name.
    pub fn load(the_plan: &'static dyn crate::agent::seam::Plan, dir: Option<&Path>) -> History {
        let mut h = History {
            the_plan,
            dir: dir.map(Path::to_path_buf),
            events: Default::default(),
            seq: 0,
            built: HashMap::new(),
            waits: Default::default(),
            set_at: 0,
            waits_kept: 0,
            waits_keeping: false,
            noted: HashMap::new(),
            let_go: 0,
            front_day: None,
        };
        let Some(dir) = dir else { return h };
        let from = now_s().saturating_sub(KEEP_S);
        let files = poolstore::days(dir, poolstore::JSONL);
        // (The week's days read whole; with none of them, the last day kept, for its numbers.)
        let first = crate::pool::journal::day(from).unwrap_or_default();
        let mut read: Vec<&PathBuf> = files.iter().filter(|(d, _)| *d >= first).map(|(_, p)| p).collect();
        if read.is_empty() {
            read.extend(files.last().map(|(_, p)| p));
        }
        let events = std::sync::Arc::make_mut(&mut h.events);
        for p in read {
            let Ok(f) = std::fs::File::open(p) else { continue };
            // (Read a line at a time: a week's files are tens of MB, held in memory as their events
            // alone.)
            for l in std::io::BufReader::new(f).split(b'\n') {
                let Ok(l) = l else { break };
                // (A line cut short by a crash is passed over.)
                let Ok(mut e) = serde_json::from_slice::<Event>(&l) else { continue };
                h.seq = h.seq.max(e.seq);
                if let Some(f) = &e.noted {
                    super::notes::taken(&mut h.noted, f);
                }
                if e.t >= from {
                    keep(&mut e);
                    events.push_back(e);
                }
            }
        }
        // (Each day's appended in their numbers' order; sorted by them whatever the files hold, as
        // `since` searches them.)
        events.make_contiguous().sort_by_key(|e| e.seq);
        mend_runs(events.make_contiguous());
        h.front_day = h.events.front().map(|e| e.t / 86_400);
        let ends: Vec<Event> = h.events.iter().filter(|e| finished(e)).cloned().collect();
        for e in &ends {
            h.note_built(e);
        }
        h.set_at = h.seq;
        // (The waits as last kept, when there are: what the targets still to come waited on that
        // had finished goes on being named across the restart. None kept, kept over a day ago, or
        // of numbers past the files' (a file lost): none, and the finishes before now are passed
        // over.)
        let kept = h
            .dir
            .as_deref()
            .and_then(|p| std::fs::read(p.with_file_name(WAITS_FILE)).ok())
            .and_then(|b| serde_json::from_slice::<KeptWaits>(&b).ok())
            .filter(|k| now_s().saturating_sub(k.made_t) < WAITS_KEPT_FOR_S && k.set_at <= h.seq);
        if let Some(k) = kept {
            h.set_at = k.set_at;
            h.waits_kept = k.made_t;
            h.waits = std::sync::Arc::new(Waits::from_kept(k));
        }
        h
    }

    /// The highest lease number its events name (`Event::job`): the coordinator's next grants go
    /// on past it (crate::coord::lease::Leases::past), whatever its clock says.
    pub fn highest_lease(&self) -> Option<u64> {
        self.events.iter().filter_map(|e| e.job).map(|j| j.n).max()
    }

    /// What `next_waits` works from (taken under the coordinator's lock, worked out off it).
    pub fn waits_basis(&self) -> WaitsBasis {
        WaitsBasis { old: self.waits.clone(), built: self.built.clone() }
    }

    /// The forecast's dependencies (`WaitsBasis::next`), what each start and lease from now on
    /// waited on is read from. Their keeping beside the file, when it's due (each `WAITS_KEEP_S` at
    /// most, a file kept and none under way): only decided here, under the coordinator's lock, and
    /// done by the caller once it has let go of it (`KeepWaits::write`, then `waits_kept`), as the
    /// compacting, serializing and the whole write (an fsync and a rename) take far longer than the
    /// lock may be held (task #1112). One at a time: none is handed out while another is under way.
    #[must_use = "the waits handed out are written off the lock, then told back (`waits_kept`)"]
    pub fn set_waits(&mut self, mut w: Waits) -> Option<KeepWaits> {
        w.from = self.set_at;
        self.waits = std::sync::Arc::new(w);
        self.set_at = self.seq;
        let now = now_s();
        let p = self.dir.as_ref().filter(|_| !self.waits_keeping && now >= self.waits_kept + WAITS_KEEP_S)?;
        self.waits_keeping = true;
        Some(KeepWaits { path: p.with_file_name(WAITS_FILE), waits: self.waits.clone(), set_at: self.set_at, at: now })
    }

    /// The waits as now (as kept, read back), their keeping due at once: a test's real waits to set
    /// again (the frozen harness's).
    #[cfg(test)]
    pub fn waits_due_for_test(&mut self) -> Waits {
        self.waits_kept = 0;
        Waits::from_kept(self.waits.keep(0, self.set_at))
    }

    /// A keeping handed out (`set_waits`) done: kept at `at` (unix s), or not (tried again once due).
    pub fn waits_kept(&mut self, at: Option<u64>) {
        self.waits_keeping = false;
        if let Some(t) = at {
            self.waits_kept = t;
        }
    }

    /// A finished job's targets, each its last job (`built`); those of jobs out of the week's
    /// history let go.
    fn note_built(&mut self, e: &Event) {
        let step = e.step.clone().unwrap_or_default();
        for t in &e.targets {
            self.built.insert((step.clone(), t.clone()), e.seq);
        }
    }

    /// The oldest event's time.
    pub fn oldest(&self) -> Option<u64> {
        self.events.front().map(|e| e.t)
    }

    /// The last event's number.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// How long each step's jobs go with nothing moving, as usual: the 90th percentile of the
    /// longest still stretch of each of its jobs kept that ended well (`Event::still_s`), by step;
    /// a step none of whose says isn't in it (crate::coord's `Coordinator::runs`).
    pub fn still_p90s(&self) -> std::collections::BTreeMap<String, u64> {
        let mut by: std::collections::BTreeMap<String, Vec<u64>> = Default::default();
        for e in self.events.iter().filter(|e| matches!(e.kind.as_str(), "end" | "done") && e.ok == Some(true)) {
            if let (Some(step), Some(s)) = (&e.step, e.still_s) {
                by.entry(step.clone()).or_default().push(s);
            }
        }
        by.into_iter().filter_map(|(step, v)| Some((step, crate::needs::p90(v)?))).collect()
    }

    /// How each step's progress estimates ended: what was left in fact over what its beats said, of
    /// each pair kept on a job's "end" or "done" that ended well (`Event::left`), by step
    /// (crate::coord::sched::Sched::set_lefts).
    pub fn left_ratios(&self) -> BTreeMap<String, Vec<f64>> {
        let mut by: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for (step, r) in self.events.iter().filter_map(left_ratios_of) {
            by.entry(step.to_string()).or_default().extend(r);
        }
        by
    }

    /// How many days memory has let go of, its oldest day's events older than the week: what the
    /// scheduler's discounts are made again from the history at (crate::coord's `Shared::note`).
    pub fn let_go(&self) -> u64 {
        self.let_go
    }

    /// What a running job's pace is held to (crate::agent::flags' slow): the runs kept that ended
    /// well and measured their pace (`Event::threads`, `gap_s`, `rates`), by step (`Paces`).
    pub fn paces(&self) -> Paces {
        let mut runs: BTreeMap<String, Vec<PaceRun>> = BTreeMap::new();
        for e in self.events.iter().filter(|e| matches!(e.kind.as_str(), "end" | "done") && e.ok == Some(true)) {
            let (Some(step), Some(threads)) = (&e.step, e.threads) else { continue };
            let run = PaceRun { threads, gap_s: e.gap_s, rates: e.rates.clone() };
            runs.entry(step.clone()).or_default().push(run);
        }
        Paces { runs }
    }

    /// Adds `e` (now, unless it says when), kept on disk at once; its number.
    pub fn add(&mut self, e: Event) -> u64 {
        self.add_at(e, now_s())
    }

    /// [`History::add`] at `now` (seconds): what's older than a week before it let go of.
    pub fn add_at(&mut self, mut e: Event, now: u64) -> u64 {
        self.seq += 1;
        e.seq = self.seq;
        if e.t == 0 {
            e.t = now;
        }
        if matches!(e.kind.as_str(), "start" | "lease") && e.after.is_empty() {
            e.after = self.after(e.step.as_deref().unwrap_or(""), &e.targets);
        }
        if matches!(e.kind.as_str(), "end" | "done" | "fail") && e.v.is_none() {
            e.v = e.step.as_deref().map(|s| self.the_plan.cost_version(s));
        }
        if finished(&e) {
            self.note_built(&e);
        }
        // (Into its day's file, by its time: a line appended in one write.)
        if let Some(dir) = &self.dir {
            let mut line = serde_json::to_vec(&e).unwrap_or_default();
            line.push(b'\n');
            let day = crate::pool::journal::day(e.t).unwrap_or_default();
            if let Err(err) = poolstore::append_lines(&poolstore::day_path(dir, &day, poolstore::JSONL), &line, false) {
                eprintln!("coordinator: keeping the history: {err}");
            }
        }
        if let Some(f) = &e.noted {
            super::notes::taken(&mut self.noted, f);
        }
        // (Its `data` in the file alone but what `keep` keeps.)
        keep(&mut e);
        let events = std::sync::Arc::make_mut(&mut self.events);
        events.push_back(e);
        let from = now.saturating_sub(KEEP_S);
        while events.front().is_some_and(|e| e.t < from) {
            events.pop_front();
        }
        // (A day let go: the jobs out of the week no longer the targets' last.)
        let front = self.events.front().map(|e| e.t / 86_400);
        if front.is_some() && front > self.front_day {
            if self.front_day.is_some() {
                self.let_go += 1;
                let first = self.events.front().map_or(0, |e| e.seq);
                self.built.retain(|_, &mut s| s >= first);
            }
            self.front_day = front;
        }
        self.seq
    }

    /// The last note taken of member `member` (crate::coord::notes).
    pub fn noted(&self, member: &str) -> Option<super::notes::Noted> {
        self.noted.get(member).copied()
    }

    /// Member `member`'s note `n` taken without an event of its own (a kind not noted to the
    /// history, crate::coord::notes::take): known until this coordinator stops, its member's next
    /// beat dropping it.
    pub fn set_noted(&mut self, member: &str, n: super::notes::Noted) {
        let e = self.noted.entry(member.to_string()).or_insert(n);
        *e = (*e).max(n);
    }

    /// What a job of `step` on `targets` waits on, as `Event::after` says.
    fn after(&self, step: &str, targets: &[String]) -> Vec<u64> {
        let mut sets = HashMap::new();
        let mut out: Vec<u64> = targets
            .iter()
            .filter_map(|t| self.waits.index.get(&(step.to_string(), t.clone())))
            .flat_map(|&i| self.waits.of(i, &self.built, &mut sets).into_values())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The events after number `seq`, oldest first, at most `max` (the earliest of them).
    pub fn since(&self, seq: u64, max: usize) -> Vec<Event> {
        let at = self.events.partition_point(|e| e.seq <= seq);
        self.events.range(at..).take(max).cloned().collect()
    }

    /// The days' folder it keeps (None: in memory alone).
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }
}

/// The lines of the days' files in `dir` from `from`'s day to `to`'s (unix s) whose number and time
/// `keep` takes, each with its number; a line that doesn't read (cut short by a crash) passed over.
fn lines_of(dir: &Path, from: u64, to: u64, keep: impl Fn(&SeqT) -> bool) -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    for (_, p) in poolstore::days_in(dir, poolstore::JSONL, from, to) {
        let Ok(f) = std::fs::File::open(p) else { continue };
        for l in std::io::BufReader::new(f).split(b'\n').map_while(Result::ok) {
            if let Ok(h) = serde_json::from_slice::<SeqT>(&l) {
                if keep(&h) {
                    out.push((h.seq, l));
                }
            }
        }
    }
    out
}

/// `History::since` with each event's `data`, read from its days' files in `dir`
/// (`History::dir`): the week's events after number `seq`, at most `max`, by number. For
/// publishing's times on another Mac (`/api/history` asked with `data`, crate::pubtimes), never the
/// page's.
pub fn since_in_file(dir: &Path, seq: u64, max: usize) -> Vec<Event> {
    let now = now_s();
    let from = now.saturating_sub(KEEP_S);
    // (A day's lines read alone, their number and time; only those of the page parsed whole.)
    let mut lines = lines_of(dir, from, now + 86_400, |h| h.seq > seq && h.t >= from);
    lines.sort_by_key(|l| l.0);
    lines.dedup_by_key(|l| l.0);
    lines.into_iter().take(max).filter_map(|(_, l)| serde_json::from_slice::<Event>(&l).ok()).collect()
}

/// Event `seq`'s whole `data`, read from its days' files in `dir` (`History::dir`): what memory
/// leaves out (`keep`), a lease's grant for its job's page among it. None: no such event kept, or
/// none.
pub fn data_in_file(dir: &Path, seq: u64) -> Option<serde_json::Value> {
    let now = now_s();
    // (The week's days alone, the newest first, up to the first line of that number: a page asks of
    // a recent lease.)
    for (_, p) in poolstore::days_in(dir, poolstore::JSONL, now.saturating_sub(KEEP_S), now + 86_400).into_iter().rev()
    {
        let Ok(f) = std::fs::File::open(p) else { continue };
        for l in std::io::BufReader::new(f).split(b'\n').map_while(Result::ok) {
            if serde_json::from_slice::<SeqT>(&l).is_ok_and(|h| h.seq == seq) {
                return serde_json::from_slice::<Event>(&l).ok()?.data;
            }
        }
    }
    None
}

/// Every event of the days' files in `dir` (the lead's, `poolstore::HISTORY`) from `from` until
/// `to` (unix s), whatever its age, `data` and all, in the files' order: the span's readers'
/// (crate::pubtimes, crate::agent::fccheck).
pub fn read_span(dir: &Path, from: u64, to: u64) -> Vec<Event> {
    lines_of(dir, from, to, |h| (from..to).contains(&h.t))
        .into_iter()
        .filter_map(|(_, l)| serde_json::from_slice::<Event>(&l).ok())
        .collect()
}

impl History {
    /// Every event kept, oldest first, shared rather than copied (`Events`): what the forecast and
    /// placement read on nearly every pass of the lead's loop, where a copy was ~75 MB of a
    /// week's events (#930).
    pub fn all(&mut self) -> Events {
        // (Laid out in one run for the slice; only an event since the last call moved it, and a
        // copy is made only when another still holds the last.)
        if !self.events.as_slices().1.is_empty() {
            std::sync::Arc::make_mut(&mut self.events).make_contiguous();
        }
        Events(self.events.clone())
    }

    /// The last `hours` hours to `now`, an hour a row (`Rates`): each worker's targets finished
    /// (the lead's jobs' at their end, a worker's at its hand-off, a task at its end) and the
    /// seconds it was busy (a job from its start to its end, a lease from its grant to its end, a
    /// task its time back from its end), and the seconds the build was paused.
    pub fn rates(&self, now: u64, hours: u64) -> Rates {
        rates_of(self.events.iter(), now, hours)
    }
}

/// `History::rates` of `events` (oldest first): of a shared copy (`History::all`), summed off the
/// coordinator's lock.
pub fn rates_of<'a>(events: impl IntoIterator<Item = &'a Event>, now: u64, hours: u64) -> Rates {
    {
        const H: u64 = 3600;
        let first = (now / H).saturating_sub(hours.saturating_sub(1)) * H;
        let mut rows: Vec<Row> = (0..hours).map(|i| Row { t: first + i * H, ..Default::default() }).collect();
        let mut spans: Vec<(String, u64, u64)> = Vec::new();
        let mut paused: Vec<(u64, u64)> = Vec::new();
        // (Open spans: a job's start by its worker, a lease's grant by its id, the pause.)
        let mut started: BTreeMap<String, u64> = BTreeMap::new();
        let mut leased: BTreeMap<jobrt::jobid::JobId, (String, u64)> = BTreeMap::new();
        let mut pause_from: Option<u64> = None;
        for e in events {
            let w = e.worker.clone().unwrap_or_default();
            match e.kind.as_str() {
                "start" => {
                    started.insert(w.clone(), e.t);
                }
                // (An agent started: its worker's jobs ended with the agent before, whenever that was
                // (its other slots' too, by any name they went by: crate::agent::is_slot_of); they
                // count to here at most.)
                "agent" => {
                    let mine: Vec<String> =
                        started.keys().filter(|k| crate::agent::is_slot_of(k, &w)).cloned().collect();
                    for k in mine {
                        if let Some(t0) = started.remove(&k) {
                            spans.push((k, t0, e.t));
                        }
                    }
                }
                "end" => {
                    if let Some(t0) = started.remove(&w) {
                        spans.push((w.clone(), t0, e.t));
                    }
                }
                "lease" => {
                    if let Some(l) = e.job {
                        leased.insert(l, (w.clone(), e.t));
                    }
                }
                "done" | "fail" | "lapse" => {
                    if let Some((w, t0)) = e.job.and_then(|l| leased.remove(&l)) {
                        spans.push((w, t0, e.t));
                    }
                }
                "task" | "task-fail" | "task-back" => {
                    if let Some(s) = e.secs {
                        spans.push((w.clone(), e.t.saturating_sub(s as u64), e.t));
                    }
                }
                "pause" => {
                    pause_from.get_or_insert(e.t);
                }
                "resume" => {
                    if let Some(t0) = pause_from.take() {
                        paused.push((t0, e.t));
                    }
                }
                _ => {}
            }
            // What it finished.
            let finished = match e.kind.as_str() {
                "end" | "done" if e.ok != Some(false) || !e.targets.is_empty() => {
                    Some((e.step.clone().unwrap_or_default(), e.targets.len() as u32))
                }
                "task" => Some((e.step.clone().unwrap_or_else(|| "tail".into()), 1)),
                _ => None,
            };
            if let Some((step, n)) = finished.filter(|(_, n)| e.t >= first && *n > 0) {
                let row = &mut rows[((e.t - first) / H).min(hours - 1) as usize];
                *row.done.entry(w).or_default().entry(step).or_default() += n;
            }
        }
        // (What's still going counts to now.)
        spans.extend(started.into_iter().map(|(w, t0)| (w, t0, now)));
        spans.extend(leased.into_values().map(|(w, t0)| (w, t0, now)));
        paused.extend(pause_from.map(|t0| (t0, now)));
        let overlap = |a: u64, b: u64, r: u64| b.min(r + H).saturating_sub(a.max(r));
        for row in &mut rows {
            for (w, a, b) in &spans {
                let s = overlap(*a, *b, row.t);
                if s > 0 {
                    // (Two of a worker's at once, a page's slots: at most the hour.)
                    let e = row.busy_s.entry(w.clone()).or_default();
                    *e = (*e + s).min(H);
                }
            }
            row.paused_s = paused.iter().map(|(a, b)| overlap(*a, *b, row.t)).sum::<u64>().min(H);
        }
        Rates { bucket_s: H, rows }
    }
}

/// A worker's job's end ("done", "fail") whose lease began before a coordinator's start ("agent")
/// in `events`: its time (`secs`) the time since its "lease" event, when that's longer. Before
/// task #992 such an end put the time since its lease was read back at the restart, not its
/// job's run (`Lease::ran`): 326 of the lead's 5,830 "done" events to 6 Nov, a median quarter of
/// their runs, 107 of 150 hours. One written since is its job's run, begun just after its grant:
/// it reads its lease's time, a few seconds more at most.
pub fn mend_runs(events: &mut [Event]) {
    let mut starts: Vec<u64> = events.iter().filter(|e| e.kind == "agent").map(|e| e.t).collect();
    starts.sort_unstable();
    let mut leased: HashMap<jobrt::jobid::JobId, u64> = HashMap::new();
    for e in events.iter().filter(|e| e.kind == "lease") {
        if let Some(l) = e.job {
            leased.entry(l).and_modify(|t| *t = (*t).min(e.t)).or_insert(e.t);
        }
    }
    for e in events.iter_mut().filter(|e| matches!(e.kind.as_str(), "done" | "fail")) {
        let Some(&from) = e.job.and_then(|l| leased.get(&l)) else { continue };
        let restarted = starts.get(starts.partition_point(|&t| t <= from)).is_some_and(|&t| t < e.t);
        let whole = e.t.saturating_sub(from) as f64;
        if restarted && e.secs.is_some_and(|s| s < whole) {
            e.secs = Some(whole);
        }
    }
}

/// Whether `e` is a job's end with targets it finished (a lead's "end", a worker's "done"; one
/// that failed names those it finished first).
pub(crate) fn finished(e: &Event) -> bool {
    matches!(e.kind.as_str(), "end" | "done") && !e.targets.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Task #992: an end written before it, of a lease that began before the lead's restart, put
    /// the time since the restart: read back, its time since its lease. One with no restart
    /// between, or no lease event kept, is as written.
    #[test]
    fn a_run_across_a_restart_is_mended() {
        let at = |kind: &str, t: u64, lease: Option<u64>, secs: Option<f64>| Event {
            t,
            job: lease.map(|n| jobrt::jobid::JobId { epoch: 0, n }),
            secs,
            ..Event::new(kind)
        };
        let mut es = vec![
            at("lease", 100, Some(1), None),
            at("lease", 100, Some(2), None),
            at("lease", 1500, Some(3), None),
            at("agent", 1000, None, None),
            at("done", 1200, Some(1), Some(200.0)),
            at("fail", 1300, Some(2), Some(300.0)),
            at("done", 1600, Some(3), Some(100.0)),
            at("done", 1700, Some(4), Some(50.0)),
        ];
        mend_runs(&mut es);
        let secs: Vec<_> = es[4..].iter().map(|e| e.secs.unwrap()).collect();
        assert_eq!(secs, [1100.0, 1200.0, 100.0, 50.0]);
    }

    fn ev(kind: &str, t: u64, worker: &str) -> Event {
        Event { kind: kind.into(), t, worker: Some(worker.into()), ..Default::default() }
    }

    /// Task #990: a step's usual pace, from its jobs that ended well: the 10th percentile of their
    /// rate in each unit and the 90th of their longest wait for progress, each from `ENOUGH` jobs
    /// (fewer: none, the percentile no more than its one slowest or longest job), of those that had
    /// no more threads than the job judged (one on fewer isn't held to runs on more).
    #[test]
    fn a_steps_usual_pace_is_its_jobs_slowest_tenth_from_enough_of_them() {
        let mut h = History::load(crate::agent::seam::for_tests(), None);
        let done = |rate: f64, gap: u64, ok: bool, threads: u32| Event {
            step: Some("terrain-hi".into()),
            ok: Some(ok),
            rates: BTreeMap::from([("tiles".to_string(), rate)]),
            gap_s: Some(gap),
            threads: Some(threads),
            ..Event::new("done")
        };
        for i in 1..ENOUGH {
            h.add(done(i as f64, 60 * i as u64, true, 1));
        }
        h.add(done(0.001, 99_999, false, 1));
        h.add(Event { threads: None, ..done(0.001, 99_999, true, 1) });
        assert_eq!(
            h.paces().usual("terrain-hi", 1),
            (None, BTreeMap::new()),
            "nine that ended well and said their threads: not enough"
        );
        h.add(done(10.0, 600, true, 1));
        let (gap, rates) = h.paces().usual("terrain-hi", 1);
        assert_eq!(rates.get("tiles"), Some(&1.0), "the slowest of ten");
        assert_eq!(gap, Some(540), "the 9th longest of ten");
        // (Ten faster runs on four threads: a job on one isn't held to them, one on four is.)
        for _ in 0..10 {
            h.add(done(5.0, 60, true, 4));
        }
        let p = h.paces();
        assert_eq!(p.usual("terrain-hi", 1).1.get("tiles"), Some(&1.0), "on one thread: its ten alone");
        assert_eq!(p.usual("terrain-hi", 4).1.get("tiles"), Some(&2.0), "the 2nd slowest of twenty");
        assert_eq!((p.usual("terrain-hi", 1).0, p.usual("terrain-hi", 4).0), (Some(540), Some(480)), "its wait too");
        assert_eq!(p.usual("pack", 4), (None, BTreeMap::new()), "a step never measured");
    }

    #[test]
    fn events_are_kept_numbered_and_read_back() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!(h.add(Event::new("agent")), 1);
        assert_eq!(h.add(Event { step: Some("unit".into()), ..Event::new("start") }), 2);
        // A line cut short (a crash) is passed over; numbers go on.
        let today = poolstore::day_path(&p, &crate::pool::journal::day(now_s()).unwrap(), poolstore::JSONL);
        poolstore::append_lines(&today, b"{\"seq\":3,\"t\":", false).unwrap();
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!(h.seq(), 2);
        assert_eq!(h.since(1, 10).iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["start"]);
        assert_eq!(h.add(Event::new("end")), 3);
        assert_eq!(h.since(0, 2).len(), 2);
        // A week old: gone.
        let mut old = History::load(crate::agent::seam::for_tests(), None);
        old.add(Event { t: now_s() - KEEP_S - 10, ..Event::new("agent") });
        old.add(Event::new("agent"));
        assert_eq!(old.since(0, 10).len(), 1);
    }

    /// What `all` hands out is shared, not copied, while no event comes; an event after doesn't
    /// change it; and it reads in order as one slice after the oldest have gone (task #930).
    #[test]
    fn every_event_is_handed_out_shared() {
        let mut h = History::load(crate::agent::seam::for_tests(), None);
        let now = now_s();
        for t in 0..4 {
            h.add_at(Event { t: now - KEEP_S + 10 + t, ..Event::new("lease") }, now);
        }
        let a = h.all();
        assert!(std::sync::Arc::ptr_eq(&a.0, &h.all().0), "no event since: the same events, not a copy");
        // (The oldest let go as time passes, the newest added at the end: the deque wraps.)
        for t in 4..10 {
            h.add_at(Event { t: now + t, ..Event::new("lease") }, now + 12);
        }
        assert_eq!(a.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3, 4], "as it was handed out");
        let b = h.all();
        assert_eq!(b.iter().map(|e| e.seq).collect::<Vec<_>>(), (3..=10).collect::<Vec<_>>());
        drop(a);
        h.add_at(Event { t: now + 20, ..Event::new("lease") }, now + 30);
        assert_eq!(b.len(), 8, "held: unchanged by the event after");
        assert_eq!(h.all().iter().map(|e| e.seq).collect::<Vec<_>>(), (5..=11).collect::<Vec<_>>());
    }

    #[test]
    fn rates_by_the_hour() {
        let mut h = History::load(crate::agent::seam::for_tests(), None);
        // (Hours of a day ago: kept, as the last week's are.)
        let t = (now_s() / 3600 - 24) * 3600;
        // The lead's job over the hour's end, a worker's lease within the first, a worker's task.
        h.add(Event { step: Some("unit".into()), ..ev("start", t + 1800, "m4") });
        h.add(Event {
            step: Some("unit".into()),
            targets: vec!["6/1/1".into(), "6/1/2".into()],
            ok: Some(true),
            ..ev("end", t + 4500, "m4")
        });
        h.add(Event {
            job: Some(jobrt::jobid::JobId { epoch: 2, n: 7 }),
            step: Some("terrain".into()),
            ..ev("lease", t + 600, "m1")
        });
        h.add(Event {
            job: Some(jobrt::jobid::JobId { epoch: 2, n: 7 }),
            step: Some("terrain".into()),
            targets: vec!["3/1/1".into()],
            ..ev("done", t + 1200, "m1")
        });
        h.add(Event { secs: Some(60.0), ..ev("task", t + 4000, "ipad") });
        h.add(ev("pause", t + 5000, "m4"));
        let r = h.rates(t + 5400, 2);
        assert_eq!(r.rows.len(), 2);
        assert_eq!((r.rows[0].t, r.rows[1].t), (t, t + 3600));
        assert_eq!(r.rows[0].busy_s["m4"], 1800);
        assert_eq!(r.rows[1].busy_s["m4"], 900);
        assert_eq!(r.rows[0].busy_s["m1"], 600);
        assert_eq!(r.rows[0].done["m1"]["terrain"], 1);
        assert_eq!(r.rows[1].done["m4"]["unit"], 2);
        assert_eq!((r.rows[1].done["ipad"]["tail"], r.rows[1].busy_s["ipad"]), (1, 60));
        // Paused from 5000 s into the second hour, to now.
        assert_eq!(r.rows[1].paused_s, 400);
    }

    /// The waits of `g` set, and kept when due, as the coordinator does (off its lock).
    fn set(h: &mut History, g: Graph) {
        let w = h.waits_basis().next(g);
        if let Some(k) = h.set_waits(w) {
            let ok = k.write();
            h.waits_kept(ok.then_some(k.at));
        }
    }

    #[test]
    fn a_start_names_what_it_waited_on() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        let k = |s: &str, t: &str| (s.to_string(), t.to_string());
        let done = |h: &mut History, step: &str, targets: &[&str]| {
            h.add(Event {
                step: Some(step.into()),
                targets: targets.iter().map(|t| t.to_string()).collect(),
                ..ev("done", 0, "m1")
            })
        };
        // A z6 tile waits on its slope-deep (its own) and on its region's terrain (a set).
        set(
            &mut h,
            Graph {
                keys: vec![
                    k("terrain-hi", "6/1/1"),
                    k("terrain-hi", "6/1/2"),
                    k("slope-deep", "10/1/1"),
                    k("unit", "6/1/1"),
                ],
                deps: vec![vec![], vec![], vec![], vec![2]],
                sets: vec![vec![], vec![], vec![], vec![0]],
                groups: vec![vec![0, 1]],
            },
        );
        let t1 = done(&mut h, "terrain-hi", &["6/1/1"]);
        let t2 = done(&mut h, "terrain-hi", &["6/1/2"]);
        // A later forecast: the terrain done is in none of its sets, still waited on.
        set(
            &mut h,
            Graph {
                keys: vec![k("slope-deep", "10/1/1"), k("unit", "6/1/1")],
                deps: vec![vec![], vec![0]],
                sets: vec![vec![], vec![]],
                groups: vec![],
            },
        );
        let s = done(&mut h, "slope-deep", &["10/1/1"]);
        // (The terrain step's last alone is named.)
        assert!(t1 < t2 && t2 < s);
        let start = h.add(Event { step: Some("unit".into()), targets: vec!["6/1/1".into()], ..ev("start", 0, "m4") });
        let e = h.since(start - 1, 1).remove(0);
        assert_eq!(e.after, [t2, s]);
        // Kept on disk, read back; a lease of a target nothing waits for names none.
        let h2 = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!(h2.since(start - 1, 1)[0].after, [t2, s]);
        let lease = h.add(Event { step: Some("trees".into()), targets: vec!["6/1/1".into()], ..ev("lease", 0, "m1") });
        assert!(h.since(lease - 1, 1)[0].after.is_empty());
        // An event of before #791 (no field) reads back with none, and none written.
        let old: Event = serde_json::from_str(r#"{"seq":1,"t":5,"kind":"start","step":"unit"}"#).unwrap();
        assert!(old.after.is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("after"));
    }

    /// A forecast's run names the finished jobs its items waited on (task #797), per step the last.
    #[test]
    fn a_run_names_the_finished_jobs_its_items_waited_on() {
        let mut h = History::load(crate::agent::seam::for_tests(), None);
        let k = |s: &str, t: &str| (s.to_string(), t.to_string());
        let g = || Graph {
            keys: vec![k("slope-deep", "10/1/1"), k("unit", "6/1/1"), k("unit", "6/1/2")],
            deps: vec![vec![], vec![0], vec![0]],
            sets: vec![vec![], vec![], vec![]],
            groups: vec![],
        };
        set(&mut h, g());
        let s = h.add(Event { step: Some("slope-deep".into()), targets: vec!["10/1/1".into()], ..ev("done", 0, "m1") });
        // The next forecast has the units alone (runs 0 and 1; the third item's none): both name it.
        let g2 = Graph {
            keys: vec![k("unit", "6/1/1"), k("unit", "6/1/2"), k("unit", "6/1/3")],
            deps: vec![vec![]; 3],
            sets: vec![vec![]; 3],
            groups: vec![],
        };
        let w = h.waits_basis().next(g2);
        assert_eq!(w.by_job(&[Some(0), Some(0), None], 2), vec![vec![s], vec![]]);
    }

    /// Kept waits compact (task #867): items with no waits nothing waits on left out, a list many
    /// items share kept once; what each item waits on, as before.
    #[test]
    fn compact_waits_wait_on_the_same() {
        let k = |s: &str, t: &str| (s.to_string(), t.to_string());
        let n = 50u32;
        let mut keys: Vec<(String, String)> = (0..n).map(|i| k("pois", &format!("6/{i}/0"))).collect();
        keys.extend((0..n).map(|i| k("peaks", &format!("6/{i}/0"))));
        keys.push(k("idle", "x"));
        keys.push(k("unit", "6/9/9"));
        let all: Vec<u32> = (0..n).collect();
        let mut deps: Vec<Vec<u32>> = vec![vec![]; n as usize];
        deps.extend((0..n).map(|_| all.clone()));
        deps.push(vec![]);
        deps.push(vec![]);
        let mut sets = vec![vec![]; keys.len()];
        *sets.last_mut().unwrap() = vec![0];
        let g = Graph { keys, deps, sets, groups: vec![vec![3, 4]] };
        let mut resolved = HashMap::new();
        resolved.insert(k("unit", "6/9/9"), BTreeMap::from([("terrain-hi".to_string(), 1u64)]));
        let c = g.compact(&resolved);
        assert!(!c.keys.contains(&k("idle", "x")), "{:?}", c.keys);
        let size = |g: &Graph| serde_json::to_vec(g).unwrap().len();
        assert!(size(&c) * 3 < size(&g), "{} vs {}", size(&c), size(&g));
        // (The same finishes named for every item kept.)
        let built: HashMap<(String, String), u64> =
            [(k("pois", "6/7/0"), 9), (k("pois", "6/3/0"), 4), (k("pois", "6/4/0"), 7)].into_iter().collect();
        let w = |g: Graph| {
            let index = g.keys.iter().enumerate().map(|(i, key)| (key.clone(), i as u32)).collect();
            Waits { graph: g, from: 0, index, resolved: resolved.clone() }
        };
        let (a, b) = (w(g.clone()), w(c));
        for (key, &i) in &a.index {
            let r = a.of(i, &built, &mut HashMap::new());
            let r2 = b.index.get(key).map(|&j| b.of(j, &built, &mut HashMap::new())).unwrap_or_default();
            assert_eq!(r, r2, "{key:?}");
        }
    }

    /// Task #1487 (#863): the waits are kept beside the history's file, so a job that finished
    /// before the lead's restart is still named after it by a target still to come that waited on
    /// it (its item gone from the next graph: done). Without them (none kept), none named.
    #[test]
    fn a_job_finished_before_a_restart_is_named_after_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let k = |s: &str, t: &str| (s.to_string(), t.to_string());
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        set(
            &mut h,
            Graph {
                keys: vec![k("depth", "6/1/0"), k("depth-lo", "3/0/0")],
                deps: vec![vec![], vec![0]],
                sets: vec![vec![], vec![]],
                groups: vec![],
            },
        );
        assert!(d.path().join(WAITS_FILE).exists(), "kept at the first");
        let done = h.add(Event { step: Some("depth".into()), targets: vec!["6/1/0".into()], ..ev("done", 0, "m4") });
        drop(h);
        // (The lead restarts; its next forecast has depth-lo alone, its depth job done.)
        let after_restart = |h: &History| {
            let g =
                Graph { keys: vec![k("depth-lo", "3/0/0")], deps: vec![vec![]], sets: vec![vec![]], groups: vec![] };
            h.waits_basis().next(g).by_job(&[Some(0)], 1)
        };
        let h = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!(after_restart(&h), vec![vec![done]], "named after the restart");
        // (Its start names it too, and a forecast after that.)
        let mut h = h;
        set(
            &mut h,
            Graph { keys: vec![k("depth-lo", "3/0/0")], deps: vec![vec![]], sets: vec![vec![]], groups: vec![] },
        );
        let s = h.add(Event { step: Some("depth-lo".into()), targets: vec!["3/0/0".into()], ..ev("start", 0, "m4") });
        assert_eq!(h.since(s - 1, 1)[0].after, [done]);
        std::fs::remove_file(d.path().join(WAITS_FILE)).unwrap();
        let h = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!(after_restart(&h), vec![Vec::<u64>::new()], "none kept: none named");
    }

    /// Kept waits are read back only when they're of this history and lately kept: a file kept over
    /// `WAITS_KEPT_FOR_S` ago, or one naming a number past the history's last (its file lost), is
    /// passed over (none read, the finishes before the load not named).
    #[test]
    fn kept_waits_too_old_or_past_the_history_are_not_read_back() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let k = |s: &str, t: &str| (s.to_string(), t.to_string());
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        let graph = Graph {
            keys: vec![k("depth", "6/1/0"), k("depth-lo", "3/0/0")],
            deps: vec![vec![], vec![0]],
            sets: vec![vec![], vec![]],
            groups: vec![],
        };
        set(&mut h, graph);
        let done = h.add(Event { step: Some("depth".into()), targets: vec!["6/1/0".into()], ..ev("done", 0, "m4") });
        let wp = d.path().join(WAITS_FILE);
        let good: KeptWaits = serde_json::from_slice(&std::fs::read(&wp).unwrap()).unwrap();
        let named = || {
            let h = History::load(crate::agent::seam::for_tests(), Some(&p));
            let g =
                Graph { keys: vec![k("depth-lo", "3/0/0")], deps: vec![vec![]], sets: vec![vec![]], groups: vec![] };
            h.waits_basis().next(g).by_job(&[Some(0)], 1).remove(0)
        };
        assert_eq!(named(), [done], "as kept: read back");
        let put = |kw: &KeptWaits| std::fs::write(&wp, serde_json::to_vec(kw).unwrap()).unwrap();
        put(&KeptWaits { made_t: now_s() - WAITS_KEPT_FOR_S - 1, ..good.clone() });
        assert!(named().is_empty(), "kept over a day ago: passed over");
        put(&KeptWaits { set_at: done + 1, ..good.clone() });
        assert!(named().is_empty(), "a number past the history's: passed over");
    }

    /// Task #1487 review: a keeping under way (written off the coordinator's lock) holds back
    /// another, due or not, until it's told done; one not kept is tried again at the next.
    #[test]
    fn one_keeping_of_the_waits_at_a_time() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        let w = || Waits::default();
        let first = h.set_waits(w()).expect("due at the first");
        h.waits_kept = 0;
        assert!(h.set_waits(w()).is_none(), "none while one is under way");
        h.waits_kept(None);
        let again = h.set_waits(w()).expect("not kept: due again");
        h.waits_kept(Some(again.at));
        assert!(h.set_waits(w()).is_none(), "kept: not due before `WAITS_KEEP_S`");
        drop(first);
    }

    #[test]
    fn a_finish_from_before_the_graph_is_not_named() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let k = |s: &str, t: &str| (s.to_string(), t.to_string());
        let ev_of = |kind: &str, step: &str, t: &str| Event {
            step: Some(step.into()),
            targets: vec![t.into()],
            ..ev(kind, 0, "m4")
        };
        let graph = || Graph {
            keys: vec![k("slope-deep", "10/1/1"), k("unit", "6/1/1")],
            deps: vec![vec![], vec![0]],
            sets: vec![vec![], vec![]],
            groups: vec![],
        };
        // The slope's job of before the history was loaded (an earlier lead's: one since may have
        // been another's) is not what the unit waits on, through a later graph too.
        History::load(crate::agent::seam::for_tests(), Some(&p)).add(ev_of("end", "slope-deep", "10/1/1"));
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        set(&mut h, graph());
        set(&mut h, graph());
        let s = h.add(ev_of("start", "unit", "6/1/1"));
        assert!(h.since(s - 1, 1)[0].after.is_empty());
        // Its job since is, through a later graph too.
        let d = h.add(ev_of("end", "slope-deep", "10/1/1"));
        set(&mut h, graph());
        let s = h.add(ev_of("start", "unit", "6/1/1"));
        assert_eq!(h.since(s - 1, 1)[0].after, [d]);
    }

    /// Task #1160: no count bounds what memory holds, the week (`KEEP_S`) its one bound: far more
    /// events than any count a cap would have been set at are all kept (in memory alone, no file).
    #[test]
    fn no_count_bounds_the_events_the_week_holds() {
        let now = now_s();
        let mut h = History::load(crate::agent::seam::for_tests(), None);
        for _ in 0..60_000 {
            h.add_at(Event::new("task"), now);
        }
        assert_eq!((h.since(0, usize::MAX).len(), h.seq()), (60_000, 60_000));
    }

    /// Task #1160, #1600: memory holds the week's events each without its `data`; the days' files
    /// keep their `data` (`since_in_file`) and every day for good, in the one form whatever its
    /// age (`read_span` reads a span of them); loaded again, the same events and numbers.
    #[test]
    fn the_week_is_held_in_memory_without_data_and_every_day_in_the_files_with_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let now = now_s();
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        let with = |t: u64, i: u64| Event { t, data: Some(serde_json::json!({ "i": i })), ..Event::new("merged") };
        // (Over a week old: let go of by memory at once, kept in its day's file.)
        let old = now - KEEP_S - 10 * 86_400;
        for i in 0..100 {
            h.add_at(with(old, i), now);
        }
        let new: Vec<u64> = (0..3).map(|i| h.add_at(with(now - 5, 100 + i), now)).collect();
        for _ in 0..100 {
            h.add_at(Event::new("task"), now);
        }
        let kept = h.since(0, usize::MAX);
        assert_eq!(kept.len(), 103);
        assert_eq!(kept[..3].iter().map(|e| e.seq).collect::<Vec<_>>(), new);
        assert!(kept.iter().all(|e| e.data.is_none()), "no data in memory");
        assert_eq!(poolstore::days(&p, poolstore::JSONL).len(), 2, "a file a day: the old one's and today's");
        let span = read_span(&p, old, old + 1);
        assert_eq!(span.len(), 100, "the old day kept whole");
        assert_eq!(span[7].data.as_ref().unwrap()["i"], 7);
        let filed = since_in_file(&p, 0, 3);
        assert_eq!(
            filed.iter().map(|e| e.data.as_ref().unwrap()["i"].as_u64().unwrap()).collect::<Vec<_>>(),
            [100, 101, 102]
        );
        assert_eq!(since_in_file(&p, new[1], 1)[0].seq, new[2]);
        let again = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!((again.seq(), again.since(0, usize::MAX)), (h.seq(), kept));
        assert_eq!(again.since(new[0], 1)[0].seq, new[1], "after a number, by its search");
    }

    /// Task #1600: with no day of the week kept (the lead idle a week and more), its numbers still
    /// go on from the last day kept: a job's id is never given twice.
    #[test]
    fn numbers_go_on_from_the_last_day_kept_past_the_week() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let now = now_s();
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        for _ in 0..5 {
            h.add_at(Event { t: now - KEEP_S - 3 * 86_400, ..Event::new("pause") }, now);
        }
        let again = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!((again.seq(), again.since(0, 10).len()), (5, 0));
    }

    /// Task #1600: memory letting go of a day is counted (what the scheduler's discounts are made
    /// again at), once a day, not at each event.
    #[test]
    fn a_day_let_go_is_counted_once() {
        let mut h = History::load(crate::agent::seam::for_tests(), None);
        let day = 86_400;
        let t0 = now_s() / day * day;
        for k in 0..3 {
            h.add_at(Event { t: t0 + k * day + 10, ..Event::new("pause") }, t0 + k * day + 10);
        }
        assert_eq!(h.let_go(), 0);
        h.add_at(Event { t: t0 + KEEP_S + 20, ..Event::new("pause") }, t0 + KEEP_S + 20);
        h.add_at(Event { t: t0 + KEEP_S + 30, ..Event::new("pause") }, t0 + KEEP_S + 30);
        assert_eq!(h.let_go(), 1, "the first day gone");
        h.add_at(Event { t: t0 + KEEP_S + day + 20, ..Event::new("pause") }, t0 + KEEP_S + day + 20);
        assert_eq!(h.let_go(), 2, "the next");
    }

    /// Task #1160 review: a "planned"'s `data` is kept in memory, loaded again too: a restarted
    /// lead reads the map tiles noted planned since the last catalogue from its coordinator's
    /// memory (crate::pubtimes::PlannedNotes::begin), where without it every tile was noted again.
    #[test]
    fn a_planned_event_keeps_its_data_in_memory() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        let mut planned =
            crate::pubtimes::planned_event(&[("6/1/1".into(), "aaaaaaaaaaaaaaaa".into())], Default::default());
        planned.t = now_s();
        h.add(planned);
        let noted = |h: &mut History| crate::pubtimes::planned_since(h.all().iter(), 0);
        assert_eq!(noted(&mut h).len(), 1);
        let mut again = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!(noted(&mut again).len(), 1, "loaded again");
    }

    /// Task #1413 review: a lease keeps its grant's `sized_s` in memory as a field, its `data` in
    /// the file alone, whole (`data_in_file`, what its job's page reads), loaded again too.
    #[test]
    fn a_lease_keeps_its_sizing_in_memory_and_its_grant_in_the_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let mut h = History::load(crate::agent::seam::for_tests(), Some(&p));
        let data = serde_json::json!({ "threads": 4, "mem_mb": 2000, "sized_s": 600, "why": "the only Mac" });
        let seq = h.add(Event { t: now_s(), data: Some(data.clone()), ..Event::new("lease") });
        let held = |h: &mut History| {
            let e = h.all().iter().find(|e| e.seq == seq).cloned().unwrap();
            (e.sized_s, e.data)
        };
        assert_eq!(held(&mut h), (Some(600), None));
        assert_eq!(data_in_file(&p, seq), Some(data));
        let mut again = History::load(crate::agent::seam::for_tests(), Some(&p));
        assert_eq!(held(&mut again), (Some(600), None), "loaded again");
    }

    /// `since_in_file` reads its page from the week's days' files, by number whatever the files'
    /// order (a day's lines appended after others, as the import's are: crate::agent::nasimport):
    /// the same events as reading them all, after any number, past a line cut short, one line twice
    /// once.
    #[test]
    fn since_in_file_reads_its_page_across_the_days() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history");
        let now = now_s();
        for seq in (1..=4000u64).rev() {
            let t = now - 3 * 86_400 + seq * 60;
            let e = Event { seq, t, note: "x".repeat(100), ..Event::new("pause") };
            let day = crate::pool::journal::day(t).unwrap();
            let mut line = serde_json::to_vec(&e).unwrap();
            line.push(b'\n');
            if seq == 2500 {
                line.extend(b"{\"seq\":2500,\"t\n");
                line.extend(serde_json::to_vec(&e).unwrap());
                line.push(b'\n');
            }
            poolstore::append_lines(&poolstore::day_path(&p, &day, poolstore::JSONL), &line, false).unwrap();
        }
        assert!(poolstore::days(&p, poolstore::JSONL).len() >= 3, "over several days");
        for since in [0, 1, 999, 2499, 2500, 2501, 3999, 4000, 5000] {
            let got: Vec<u64> = since_in_file(&p, since, 300).iter().map(|e| e.seq).collect();
            let want: Vec<u64> = (since + 1..=4000).take(300).collect();
            assert_eq!(got, want, "after {since}");
        }
    }
}
