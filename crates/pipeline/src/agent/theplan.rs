//! The plan's side of the seam (docs/crates.md §6.3, 6f2): the runtime's questions (seam::Plan)
//! answered from the steps table and build.rs. The binaries hand `the_plan()` to the runtime.

use super::build::{self, KeyCtx, KeyMemo};
use super::steps::{self, Kind, Read};
use super::tiles::TerrainTiles;
use agentcore::agent::forecast::ReadTarget;
use agentcore::agent::jobs::Work;
use agentcore::agent::nasread;
use agentcore::agent::progress::{Item, Line};
use agentcore::agent::seam::{
    Along, NamesTodo, PassAsk, PassWork, Plan, PlanHeld, Planned, Publish, RegionCounts, Round, Shadow,
};
use agentcore::pool::records::Keys;
use roads::reach::Reaches;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use store::nasfs::{NasPath, NasRoot};

/// The plan, as the runtime holds it.
pub fn the_plan() -> &'static dyn Plan {
    &ThePlan
}

struct ThePlan;

impl Plan for ThePlan {
    fn step_names(&self) -> Vec<&'static str> {
        steps::TABLE.iter().map(|r| r.name).collect()
    }
    fn is_step(&self, step: &str) -> bool {
        steps::row(step).is_some()
    }
    fn shared(&self) -> &'static [&'static str] {
        &steps::SHARED
    }
    fn answered(&self, step: &str) -> bool {
        steps::ANSWERED.contains(&step)
    }
    fn alone(&self, step: &str) -> bool {
        steps::alone(step)
    }
    fn records_only(&self, step: &str) -> bool {
        steps::records_only(step)
    }
    fn fetches(&self, step: &str) -> bool {
        steps::row(step).is_some_and(|r| r.kind == Kind::Fetch)
    }
    fn publishes(&self, step: &str) -> bool {
        steps::row(step).is_some_and(|r| r.kind == Kind::Pack)
    }
    fn cost_version(&self, step: &str) -> u32 {
        steps::cost_version(step)
    }
    fn sources_naming(&self, step: &str, target: &str) -> Vec<&'static str> {
        let reads = steps::row(step).map_or(&[][..], |r| r.reads);
        reads
            .iter()
            .filter_map(|r| match r {
                Read::Targets { step: src, of, .. } if of(target).iter().any(|t| t == target) => Some(*src),
                _ => None,
            })
            .collect()
    }
    fn noun(&self, step: &str) -> &'static str {
        steps::noun(step)
    }
    fn said(&self, step: &str, n: usize) -> String {
        steps::said(step, n)
    }
    fn task_kinds(&self) -> Vec<&'static str> {
        steps::TASKS.iter().map(|t| t.name).collect()
    }
    fn task_disk(&self, kind: &str) -> Option<u64> {
        steps::task(kind).map(|t| t.disk)
    }
    fn is_none_key(&self, step: &str, t: &str, key: &str) -> bool {
        build::is_none_key(step, t, key)
    }
    fn output_named(&self, step: &str, target: &str, m: &BTreeMap<String, String>) -> Option<bool> {
        steps::output_named(step, target, m)
    }
    fn output_names(&self, step: &str, target: &str) -> Option<Vec<String>> {
        steps::output_names(step, target)
    }
    fn saves(&self, step: &str, target: &str, l: &str) -> bool {
        steps::saves(step, target, l)
    }
    fn writes(&self) -> buildstore::out::Writes {
        steps::writes
    }
    fn outside(&self, e: &agentcore::pool::journal::Entry) -> Option<String> {
        steps::outside(e)
    }
    fn outside_by(
        &self,
        e: &agentcore::pool::journal::Entry,
        writes: &dyn Fn(&str, bool) -> Option<bool>,
    ) -> Option<String> {
        steps::outside_by(e, writes)
    }
    fn read_steps(&self, step: &str) -> Vec<(&'static str, bool)> {
        steps::read_steps(step)
    }
    fn read_targets_passing(&self, step: &str, t: &str, along: Option<&Along>) -> Vec<(ReadTarget, bool)> {
        steps::read_targets_passing(step, t, along)
    }
    fn input_readers(&self, name: &str) -> Vec<&'static str> {
        steps::input_readers(name).collect()
    }
    fn table_json(&self) -> serde_json::Value {
        serde_json::json!({ "steps": steps::table(), "stages": steps::STAGES })
    }
    fn reads_sources(&self, step: &str) -> bool {
        build::reads_sources(step)
    }
    fn reads_lakefill(&self, step: &str) -> bool {
        build::reads_lakefill(step)
    }
    fn catalogue_waits_for(&self, step: &str) -> bool {
        build::CATALOGUE_GATE.contains(&step)
    }
    fn job_of(&self, w: Work) -> Work {
        build::job_of(w)
    }
    fn worldwide_steps(&self) -> &'static [&'static str] {
        &build::WORLDWIDE_STEPS
    }
    fn fold(&self, items: &[Item], next: &BTreeMap<&str, Vec<String>>, notes: &BTreeMap<&str, String>) -> Vec<Line> {
        build::fold(items, next, notes)
    }
    fn checklist_to_come(&self) -> Vec<Item> {
        build::checklist_to_come()
    }
    fn depth_layers(&self) -> [&'static str; 3] {
        [terrain::depth::LAYER, terrain::depth::CLASS_LAYER, terrain::depth::SHADE_LAYER]
    }
    fn terrain_peak(&self, z6: usize) -> u64 {
        terrain::terrain_pack::piece_peak_mb()
            + (z6 as u64).saturating_sub(1) * 20
            + z6 as u64 * terrain::terrain_pack::DEEP_MIDS_MB
            + buildstore::out::UPLOAD_HELD.div_ceil(1 << 20)
    }
    fn task_what(&self, kind: &str, task: &serde_json::Value, unit: &str) -> String {
        match kind {
            bld::bld::task::KIND => format!("{kind}: z8 tile {unit}"),
            trees::trees::task::KIND => format!("{kind}: blocks {}", task["blocks"].as_str().unwrap_or(unit)),
            terrain::terrain_task::KIND => format!("{kind}: subtrees {}", task["subtrees"].as_str().unwrap_or(unit)),
            _ => format!("tail {unit}"),
        }
    }
    fn tree_task_kind(&self) -> &'static str {
        trees::trees::task::KIND
    }
    /// By its first step: "tail" (a z6 tile's last steps), or the 3D buildings', tree cover's or
    /// terrain's (bld::bld::task::KIND, trees::trees::task::KIND, terrain::terrain_task::KIND).
    fn task_kind(&self, spec: &serde_json::Value) -> String {
        let first = &spec["runs"][0];
        if first["prog"] == bld::bld::task::KIND {
            bld::bld::task::KIND.to_string()
        } else if first["what"] == trees::trees::task::KIND {
            trees::trees::task::KIND.to_string()
        } else if first["what"] == terrain::terrain_task::KIND {
            terrain::terrain_task::KIND.to_string()
        } else {
            "tail".to_string()
        }
    }
    fn names_todo_inputs(&self) -> &'static [&'static str] {
        &landmarks::namestodo::INPUTS
    }
    fn names_todo_key(
        &self,
        marks: &BTreeMap<String, store::map::Mark>,
        map: Option<&store::map::Map>,
    ) -> Option<String> {
        landmarks::namestodo::inputs_seq(marks, map)
    }
    fn canopy_files(&self, b: [f64; 4]) -> Vec<String> {
        trees::trees::squares_of(b)
            .into_iter()
            .flat_map(|(top, left)| ["median", "p95", "cover5m"].map(|kind| trees::trees::chm_name(top, left, kind)))
            .collect()
    }
    fn unit_margin_km(&self) -> f64 {
        roads::staging::MARGIN_KM
    }
    fn held(&self, home: &std::path::Path) -> Box<dyn PlanHeld> {
        Box::new(Held::new(home))
    }
    fn key_inputs(&self, root: &NasRoot, manifest: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        key_inputs(root, manifest)
    }
}

/// The planner's inputs the steps' keys read (build::KeyCtx's `inputs`): `input_digests`, the
/// timetable feeds' declarations as rail-feeds' key names them ("feed-keys": the key names they
/// fetch with; "feeds": the digest of what of them it reads; "?" while their index can't be read,
/// and rail-feeds waits) and the declared elevation datasets' spacing, which the rail and
/// candidates keys name ("?" while it can't be read, and they wait: inputs::dem::spacing). Every
/// reader keying targets reads these (the plan, the checklist, the regions' counts).
pub(super) fn key_inputs(
    root: &store::nasfs::NasRoot,
    manifest: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut inputs = input_digests(root);
    if let Some(ix) = manifest.get(&inputs::inputs::logical(inputs::inputs::feeds::UNIT)) {
        let d = inputs::inputs::feeds::declared(root, ix);
        inputs.insert("feed-keys".into(), d.as_ref().map(|d| d.key_names.join(",")).unwrap_or_else(|_| "?".into()));
        inputs.insert("feeds".into(), d.map(|d| d.keyed).unwrap_or_else(|_| "?".into()));
    }
    // The source extents' pieces as the data-available layers' keys name them ("extents:<theme>":
    // each `.geojson`'s path and keyed digest, a line each; never `score.toml`, the server's), "?"
    // while their index can't be read (and the step waits).
    if let Some(ix) = manifest.get(&inputs::inputs::logical(inputs::inputs::extents::UNIT)) {
        let index = inputs::inputs::read_index(root, ix);
        for theme in inputs::inputs::extents::THEMES {
            let v = index.as_ref().map_or_else(|_| "?".to_string(), |i| extents_lines(i, theme));
            inputs.insert(format!("extents:{theme}"), v);
        }
    }
    // The regions' stored geometry as the region layer's key names it ("regions:geometry": each
    // region file's path and its geometry's content name, a line each), "?" while their index can't
    // be read (and the step waits).
    if let Some(ix) = manifest.get(&inputs::inputs::logical(inputs::inputs::regions::UNIT)) {
        let v = inputs::inputs::read_index(root, ix).map_or_else(|_| "?".to_string(), |i| geometry_lines(&i));
        inputs.insert("regions:geometry".into(), v);
    }
    inputs.insert(
        inputs::dem::spacing::INPUT.into(),
        inputs::dem::spacing::digest_read(root, manifest).unwrap_or_else(|_| "?".into()),
    );
    inputs
}

/// The regions' accepted index's stored geometry: each region file's path and its geometry's content
/// name (`facts.geometry`), a line each; a region that resolved to nothing has none.
pub(super) fn geometry_lines(index: &inputs::inputs::Index) -> String {
    let mut v = String::new();
    for (p, f) in &index.files {
        if let Some(g) = f.facts.get("geometry").and_then(|g| g.as_str()) {
            v.push_str(&format!("{p} {g}\n"));
        }
    }
    v
}

/// A theme's pieces in the extents' accepted index: each `<theme>/<source>.geojson`'s path and keyed
/// digest, a line each.
pub(super) fn extents_lines(index: &inputs::inputs::Index, theme: &str) -> String {
    use inputs::inputs::extents::{kind, Kind};
    let mut v = String::new();
    for (p, f) in &index.files {
        if matches!(kind(p), Kind::Pieces(t, _) if t == theme) {
            v.push_str(&format!("{p} {}\n", f.keyed));
        }
    }
    v
}

/// What jobs read from inputs/ beside the manifest, by digest: which keys inputs/keys.env holds
/// ("keys", `key_names`), and the 3D buildings' downloaded sources ("bld-release", "bld-key", "bldprep 6/x/y",
/// "bldprep-rows 6/x/y": bld::bld::sources::digests).
pub(super) fn input_digests(root: &store::nasfs::NasRoot) -> BTreeMap<String, String> {
    let mut inputs: BTreeMap<String, String> = BTreeMap::new();
    // The heritage registers as the heritage sites' key names them (landmarks::heritage::registers_line);
    // "?" when they can't be read now (the heritage sites then wait), none without an accepted version.
    match landmarks::heritage::registers_now(root) {
        Ok(Some(line)) => {
            inputs.insert("heritage".into(), line);
        }
        Ok(None) => {}
        Err(_) => {
            inputs.insert("heritage".into(), "?".into());
        }
    }
    // The regions as a catalogue records them; "?" when they can't be read now (build::catalogue_work
    // then waits).
    inputs.insert(
        "regions".into(),
        inputs::inputs::regions::read::source_now(root).map(|a| a.version).unwrap_or_else(|_| "?".into()),
    );
    inputs.insert("keys".into(), key_names(&root.join("inputs/keys.env")).unwrap_or_else(|| "?".into()));
    // The 3D buildings' sources, of the declared releases (inputs::inputs::sources): what each z6
    // tile's bldprep reads, and its rows, and what the keys name of the declarations ("bld-key");
    // none before they're accepted (no 3D buildings' work), "?" while they can't be read now.
    match inputs::inputs::sources::open_now(root).and_then(|s| s.map(|s| bld::bld::sources::declared(&s)).transpose()) {
        Ok(Some((release, ghsl, key))) => {
            inputs.extend(bld::bld::sources::digests(root, &release, &ghsl));
            inputs.insert("bld-key".into(), key);
        }
        Ok(None) => {}
        Err(_) => {
            inputs.insert("bld-release".into(), "?".into());
        }
    }
    inputs
}

/// The names of the keys a `KEY=value` file holds a value for, sorted and comma-separated ("" when
/// there's no file; None when it can't be read). Never their values: the names go in job keys.
pub(super) fn key_names(path: &NasPath) -> Option<String> {
    let text = match path.read_to_string() {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(String::new()),
        Err(_) => return None,
    };
    let mut names: Vec<&str> = text
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, v)| !k.trim().starts_with('#') && !v.trim().is_empty())
        .map(|(k, _)| k.trim())
        .collect();
    names.sort_unstable();
    names.dedup();
    Some(names.join(","))
}

/// What the planner carries for the plan (seam::PlanHeld).
struct Held {
    /// The terrain packs' indexes, which the z6 tiles' keys read (`tiles`, kept in `pack-idx/`): those
    /// the manifest names, each read once.
    tiles: RefCell<TerrainTiles>,
    /// The pass's reaches as last read, by content name (large: read again only when they change).
    reach: RefCell<Option<(String, Arc<Reaches>)>>,
    /// The reaches this round reads (`begin_round`), by what they were read from (`reach`'s name).
    reach_now: RefCell<Option<(String, Arc<Reaches>)>>,
    /// The last `build::plan` result as it came: what "its jobs" filters again on a lease change,
    /// instead of planning (docs/incremental-planning.md step 2). Dropped as a plan starts.
    kept: RefCell<Option<Planned>>,
    /// The plan's keys, handed on to what derives keys of the same context this round, and kept with
    /// the plan. It's taken again only while its context reads the same (`KeyMemo::serves`): a pass
    /// newly on the NAS, or an index read that couldn't be before, and `build::plan` is made again.
    memo: RefCell<Option<KeyMemo>>,
    /// The plans' shadow (docs/incremental-planning.md step 4): its worker, started with the first
    /// plan.
    shadow: RefCell<Option<Shadowing>>,
    /// Whether its worker's failing to start was said since one last started (`say_once`): one that
    /// lasts, as its threads never built, is said once, not with every plan.
    shadow_failed: Arc<AtomicBool>,
    /// Whether each plan has its shadow made (off only in a test of what it costs).
    shadowing: Cell<bool>,
    /// How many passes asking records again had ended at the last `kick` (buildstore::asked::Reask): one more
    /// since, and a plan is due for the lines it put.
    reask_seen: Cell<u64>,
    /// The agent's folder, where the memory guard writes its latest sample (memguard::LIVE).
    home: std::path::PathBuf,
    /// How long the last plan took (`build::plan_with`'s wall time): records that take less to ask
    /// again are asked on the plan's thread, with no pass (`start_reask`).
    last_plan: Cell<Option<Duration>>,
    /// A test's work run as a plan is made, after `build::plan_with` (a pass ending meanwhile).
    #[cfg(test)]
    during_plan: Cell<Option<Box<dyn FnOnce() + Send>>>,
}

/// The threads of the pass asking records again (`Held::start_reask`), each at the utility QoS and
/// `unphased`: a third of the Mac's cores, at least one. Measured on the lead (task #1590, its
/// 6,050 records on 6 of its 12 cores): 45 CPU minutes in 12, 3.75 threads busy on average, the
/// rest waiting on the NAS; a third (4 there) keeps it about as fast, and leaves the Mac's other
/// cores to its jobs, its plan and the plan's shadow.
fn reask_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 3).max(1))
}

/// The pass's pool (`reask_threads`).
fn reask_pool() -> Result<rayon::ThreadPool, rayon::ThreadPoolBuildError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(reask_threads())
        .thread_name(|i| format!("reask-{i}"))
        .start_handler(|_| {
            nasread::unphased();
            agentcore::agent::forecast::low_priority();
        })
        .build()
}

/// Runs `work` as pass `pass` on a thread of its own, on the pass's pool (`reask_pool`; on that
/// thread alone when none can be built). The pass ends as its work returns, an unwind too (the
/// `Pass` dropped), a panic said as the plan part says its own and kept (`Pass::panicked`): no
/// plan is kicked for it, no pass starts again in this process, and the records it hadn't asked,
/// and any due later, wait, said in the status: a panic in the code's own work would come again
/// every plan, and after a restart too, until a fixed build runs.
fn run_pass(
    pass: buildstore::asked::Pass,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("reask".into()).spawn(move || {
        nasread::unphased();
        agentcore::agent::forecast::low_priority();
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match reask_pool() {
            Ok(pool) => pool.install(work),
            Err(_) => work(),
        }));
        if let Err(e) = made {
            let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
            let why = why.unwrap_or_default();
            eprintln!(
                "agent: the pass asking coverage records again panicked ({why}); those it hadn't asked, and any due later, wait: a panic in its own work comes back after a restart, and needs a fixed build"
            );
            pass.panicked(why);
        }
        drop(pass);
    })
}

/// The memory available above this Mac's floor as the memory guard last read it (bytes; its
/// reading's `low_usable_mb` less the floor): None while it guards nothing, or when its reading is
/// older than two of its samples (memguard::EVERY: its thread not sampling).
fn room_now(home: &std::path::Path) -> Option<u64> {
    use agentcore::agent::memguard;
    let l = memguard::live(home).filter(|l| l.on)?;
    let fresh = jobrt::jobs::now_s().saturating_sub(l.at) <= 2 * memguard::EVERY.as_secs();
    let r = l.reading.filter(|_| fresh)?;
    Some(r.low_usable_mb().saturating_sub(r.floor_mb) << 20)
}

/// What a shadow plan's keys read their context as, for the next one's diff: the manifest and the
/// planner's inputs as its round read them, the rest of its context as one digest
/// (`build::context_rest` of the reaches the plan's keys read: what changing moves every key) and
/// what of the terrain's state the entries don't show (`TerrainTiles::load_state`).
struct Context {
    manifest: BTreeMap<String, String>,
    inputs: BTreeMap<String, String>,
    rest: u64,
    load: u64,
}

impl Context {
    /// The bytes it holds, about: each entry's two strings and its slot.
    fn bytes(&self) -> usize {
        [&self.manifest, &self.inputs]
            .iter()
            .flat_map(|m| m.iter())
            .map(|(k, v)| 48 + k.capacity() + v.capacity())
            .sum()
    }
}

/// What a plan's shadow is made from (docs/incremental-planning.md §6, step 4): a copy of the
/// plan's round as the plan read it, and what the plan made of it. Copied on the plan's thread
/// (its manifest, inputs and done keys, its result and keys: tens of milliseconds); the terrain's
/// indexes and memos, the reaches and the coverages are shared, not copied.
struct Ask {
    /// The plan's number among those shadowed (`Shadowing::asked`).
    n: u64,
    covs: Arc<agentcore::agent::Coverages>,
    date: String,
    manifest: BTreeMap<String, String>,
    inputs: BTreeMap<String, String>,
    done: Keys,
    /// The reaches the plan's keys read, by what they were read from.
    reach: Option<(String, Arc<Reaches>)>,
    tiles: TerrainTiles,
    on_map: BTreeMap<String, bool>,
    served: BTreeMap<String, String>,
    since_catalogue: Option<u64>,
    held_for: Option<u64>,
    held: bool,
    way: agentcore::agent::publish::Publishing,
    /// The plan: its result, its keys, and its thread's CPU time and the wall time it took.
    planned: Planned,
    keys: HashMap<(String, String), Option<String>>,
    cpu: Duration,
    wall: Duration,
    /// Whether a pass asked records again as the plan was made, and how many had ended
    /// (buildstore::asked::Reask): while one runs, or after one ended since, the shadow's keys of the
    /// records it asks read what the plan's couldn't.
    reask: (bool, u64),
}

impl Ask {
    /// The publishing it plans by, as the plan's (`Publish::each` is the coverages' own).
    fn publish(&self) -> Publish<'_> {
        Publish {
            each: &self.covs.each,
            on_map: &self.on_map,
            served: &self.served,
            since_catalogue: self.since_catalogue,
            held_for: self.held_for,
            held: self.held,
            way: self.way,
        }
    }
}

/// The plans' shadow (docs/incremental-planning.md §6, step 4): a worker, a thread of the plan
/// part's own at the utility QoS, taking each plan's `Ask` once no plan is being made (the
/// latest: those it had no time for are skipped, the diff then spanning them) and holding what
/// its shadow plans kept (`Kept`), none of it shared with the plan. Its line and any difference
/// are logged.
struct Shadowing {
    asks: agentcore::agent::bus::Post<Ask>,
    /// How many plans it was asked to shadow.
    asked: u64,
    #[cfg(test)]
    said: std::sync::mpsc::Receiver<(u64, Shadow)>,
    #[cfg(test)]
    last: (u64, Option<Shadow>),
}

/// What a shadow plan keeps for the next (its worker's): the context its keys read and the keys
/// with what each read.
struct Kept {
    at: Context,
    sets: build::ReadSets,
}

/// How many threads a shadow plan's rayon work runs on (its own pool at the utility QoS, never the
/// plan's): the warm-up of the keys' records is the plan's (the shadow finds what it filled), so
/// little is left to it.
const SHADOW_THREADS: usize = 2;

/// The threads a shadow plan's work runs on, each at the utility QoS and `unphased`: the plan's
/// code entering `nasread::PLAN`'s phases there (`build::plan`'s sections) changes neither the
/// plan's phase in progress nor its slow-phase lines.
fn shadow_pool() -> Result<rayon::ThreadPool, rayon::ThreadPoolBuildError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(SHADOW_THREADS)
        .thread_name(|i| format!("plan shadow {i}"))
        .start_handler(|_| {
            nasread::unphased();
            agentcore::agent::forecast::low_priority();
        })
        .build()
}

impl Shadowing {
    /// Its worker started, each shadow begun once no plan is being made (`Post::hold`, the plan's
    /// while it makes `build::plan`) and ended with the plan part (its mailbox's sender dropped);
    /// None, said, when no thread can be. A worker that ends on its own (its pool not built, or
    /// unwound) leaves its mailbox closed (`bus::Post::closed`: its inbox dropped), and the plan
    /// starts another with its next (`Held::shadow_hold`), copying nothing for it meanwhile. Its
    /// failing to start said once until one starts (`failed`, `say_once`).
    fn start(failed: &Arc<AtomicBool>) -> Option<Shadowing> {
        let told = failed.clone();
        let (asks, inbox) = agentcore::agent::bus::mailbox::<Ask>();
        #[cfg(test)]
        let (say, said) = std::sync::mpsc::channel();
        let run = move || {
            nasread::unphased();
            agentcore::agent::forecast::low_priority();
            // (On rayon's threads its phases would be the plan's: no shadow without its own.)
            let p = match shadow_pool() {
                Ok(p) => p,
                Err(e) => {
                    say_once(&told, &format!("the plan's shadow has no threads of its own ({e})"));
                    return;
                }
            };
            told.store(false, Ordering::Relaxed);
            let (mut kept, mut last): (Option<Kept>, u64) = (None, 0);
            while let Some(ask) = inbox.take() {
                let (n, skipped) = (ask.n, ask.n - last - 1);
                last = n;
                let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    p.install(|| shadow(&mut kept, ask, skipped))
                }));
                let s = match made {
                    Ok(s) => s,
                    Err(e) => {
                        kept = None;
                        let why = e
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
                        let said = format!(
                            "plan shadow {n}: panicked ({}); the next derives every key",
                            why.unwrap_or_default()
                        );
                        Shadow::new(said.clone(), vec![said], 0, 0)
                    }
                };
                eprintln!("agent: {}", s.said);
                #[cfg(test)]
                let _ = say.send((n, s));
            }
        };
        match std::thread::Builder::new().name("plan shadow".into()).spawn(run) {
            Ok(_) => Some(Shadowing {
                asks,
                asked: 0,
                #[cfg(test)]
                said,
                #[cfg(test)]
                last: (0, None),
            }),
            Err(e) => {
                say_once(failed, &format!("the plan's shadow has no thread now ({e})"));
                None
            }
        }
    }
}

/// `what` (the shadow's worker failing to start) said, unless `said` says it was since one last
/// started: whether it was said now.
fn say_once(said: &AtomicBool, what: &str) -> bool {
    let now = !said.swap(true, Ordering::Relaxed);
    if now {
        eprintln!("agent: {what}; tried again with each plan, said again only once one has started");
    }
    now
}

/// How many of the differing keys a shadow's lines say what changed in (`key_lines_apart`); the rest
/// are named.
const SAID_KEYS: usize = 5;

/// The plan of `ask` made again incrementally: the keys of `kept` (the shadow before's, taken) that
/// the diff since doesn't move kept, the rest derived (`KeyMemo::after`); compared with the plan's,
/// key by key and `Planned` whole. Its own keys left in `kept` for the next, but after a
/// difference: then none, and the next derives every key (the state rebuilt, as the plan's own).
/// Its line (`Shadow::said`), then a line for each key that differs: by step and target, its key
/// and the plan's, kept or derived, and for the first few the lines of what it reads that changed
/// since it was kept.
fn shadow(kept: &mut Option<Kept>, ask: Ask, skipped: u64) -> Shadow {
    use buildstore::reads::{Changes, Diff};
    // (A pass asking records again running, or ended since the plan: the shadow's keys of its
    // records would read what the plan's waited for. Not compared; the shadow kept as it was.)
    let now = ask.tiles.reask().now();
    if ask.reask.0 || now.stops_keys() || now.ended != ask.reask.1 {
        let said = format!(
            "plan shadow {}: not compared: the coverage records were being asked again off the plan's thread \
             as it was made, or have been since (their keys read what the plan's waited for)",
            ask.n
        );
        return Shadow::new(said, Vec::new(), 0, 0);
    }
    let (t, cpu) = (Instant::now(), jobrt::sys::thread_cpu_ns());
    let reach = ask.reach.as_ref().map(|(_, r)| &**r);
    let rest = build::context_rest(&ask.covs.all, &ask.date, ask.reach.as_ref().map(|(c, _)| c.as_str()));
    let load = ask.tiles.load_state();
    let (at, sets) = kept.take().map(|k| (k.at, k.sets)).unzip();
    let d = at.as_ref().map_or_else(Diff::default, |at| Diff {
        manifest: Changes::of(&at.manifest, &ask.manifest),
        inputs: Changes::of(&at.inputs, &ask.inputs),
        load: at.load != load,
    });
    let all = at.as_ref().is_some_and(|at| at.rest != rest);
    let had = sets.as_ref().map(|s| s.keys.len());
    let (memo, let_go) = KeyMemo::after(sets, &d, all);
    let planned = build::plan_with(
        &memo,
        &ask.covs.all,
        &ask.date,
        &ask.manifest,
        &ask.done,
        &ask.inputs,
        reach,
        &ask.tiles,
        ask.publish(),
    );
    let (wall, cpu) = (t.elapsed(), Duration::from_nanos(jobrt::sys::thread_cpu_ns().saturating_sub(cpu)));
    // (Each key against the plan's: kept, or derived here.)
    let (mut kept_n, mut derived_n) = (0, 0);
    let mut apart: Vec<(String, String, Option<String>, Option<String>, bool)> = Vec::new();
    let mut held: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    memo.each(|(step, t), k, was_kept| {
        if was_kept {
            kept_n += 1;
        } else {
            derived_n += 1;
        }
        match ask.keys.get(&(step.clone(), t.clone())) {
            Some(theirs) if theirs != k => apart.push((step.clone(), t.clone(), k.clone(), theirs.clone(), was_kept)),
            _ => {}
        }
        held.insert((step.clone(), t.clone()));
    });
    apart.sort_unstable();
    // (The plan's keys it holds none of: the comparison walks its own. The terrain's and slope's
    // are served by the terrain-targets cell, not derived: §4.1.)
    let mut lacks: Vec<String> = ask
        .keys
        .keys()
        .filter(|id| !held.contains(*id) && !id.0.starts_with("terrain-") && !id.0.starts_with("slope-"))
        .map(|(s, t)| format!("{s} {t}"))
        .collect();
    lacks.sort_unstable();
    drop(held);
    // (The keys the diff let go that the plan has as they were: a read moved under a key not naming
    // it so, or a target's own coverage record put, which its key reads: buildstore::asked.)
    let changed: std::collections::HashSet<&str> = d.manifest.names.iter().map(|(l, _)| l.as_str()).collect();
    let (mut moved_same, mut own_record) = (Vec::new(), Vec::new());
    for ((step, t), was) in &let_go {
        if was.is_some() && ask.keys.get(&(step.clone(), t.clone())) == Some(was) {
            if changed.contains(buildstore::asked::target_logical(step, t).as_str()) {
                own_record.push(format!("{step} {t}"));
            } else {
                moved_same.push(format!("{step} {t}"));
            }
        }
    }
    moved_same.sort_unstable();
    own_record.sort_unstable();
    let plan_apart = (planned != ask.planned).then(|| first_difference(&planned, &ask.planned));
    let mut lines: Vec<String> = Vec::new();
    for (i, (step, t, ours, theirs, was_kept)) in apart.iter().enumerate() {
        let how = if *was_kept { "kept" } else { "derived" };
        let mut l = format!("plan shadow {}: {step} {t} {how} as {ours:?}, the plan's {theirs:?}", ask.n);
        if *was_kept && i < SAID_KEYS {
            if let Some(at) = &at {
                l.push_str(&key_lines_apart(step, t, at, &ask));
            }
        }
        lines.push(l);
    }
    if let Some(p) = &plan_apart {
        lines.push(format!("plan shadow {}: the plan {p}", ask.n));
    }
    let clean = lines.is_empty();
    let by_step = |v: &[String]| -> String {
        let mut n: BTreeMap<&str, usize> = BTreeMap::new();
        for k in v {
            *n.entry(k.split(' ').next().unwrap_or_default()).or_default() += 1;
        }
        let steps: Vec<String> = n.iter().map(|(s, c)| format!("{s} {c}")).collect();
        let named: Vec<&str> = v.iter().take(SAID_KEYS).map(String::as_str).collect();
        if v.is_empty() {
            "0".into()
        } else {
            format!("{} ({}: {})", v.len(), steps.join(", "), named.join(", "))
        }
    };
    let before = match (had, all) {
        (None, _) => "no shadow before it: every key derived".to_string(),
        (Some(h), true) => format!("the coverage, pass or reaches changed: none of the shadow before's {h} keys kept"),
        (Some(h), false) => format!(
            "of the shadow before's {h} keys, the diff ({} entries, {} inputs{}) kept {kept_n}",
            d.manifest.names.len(),
            d.inputs.names.len(),
            if d.load { ", the load" } else { "" },
        ),
    };
    let summary = if clean {
        "the same as the plan, key by key and whole".to_string()
    } else {
        let keys = apart.iter().filter(|a| a.4).count();
        format!(
            "DIFFERS from the plan: {keys} kept keys, {} derived{}",
            apart.len() - keys,
            if plan_apart.is_some() { ", the plan" } else { "" }
        )
    };
    let (n, plan_cpu, plan_wall) = (ask.n, ask.cpu, ask.wall);
    // (Kept for the next as the round read it: its manifest and inputs not copied again.)
    let Ask { manifest, inputs, .. } = ask;
    *kept = if clean {
        memo.read_sets().map(|sets| Kept { at: Context { manifest, inputs, rest, load }, sets })
    } else {
        None
    };
    let holds = match kept.as_ref() {
        Some(k) => {
            let size = k.sets.graph.size();
            format!(
                "it keeps {} keys and {} reads, {:.1} MB (the keys {:.1}, their reverse index {:.1}, at most {:.1} as it was made, their context {:.1})",
                k.sets.keys.len(),
                size.reads,
                (k.sets.bytes() + size.bytes + k.at.bytes()) as f64 / 1e6,
                k.sets.bytes() as f64 / 1e6,
                size.bytes as f64 / 1e6,
                size.peak as f64 / 1e6,
                k.at.bytes() as f64 / 1e6,
            )
        }
        None => "it keeps nothing: the next derives every key".to_string(),
    };
    let said = format!(
        concat!(
            "plan shadow {} (docs/incremental-planning.md step 4): {}; {}, {} derived, moved but the same {}, ",
            "and by their own coverage record put {}; the plan's keys it lacks, the terrain's and slope's aside, {}; ",
            "{:.1} s CPU in {:.1} s against the plan's {:.1} s in {:.1} s{}; {}"
        ),
        n,
        summary,
        before,
        derived_n,
        by_step(&moved_same),
        by_step(&own_record),
        by_step(&lacks),
        cpu.as_secs_f64(),
        wall.as_secs_f64(),
        plan_cpu.as_secs_f64(),
        plan_wall.as_secs_f64(),
        if skipped > 0 { format!(", {skipped} plans before it skipped") } else { String::new() },
        holds,
    );
    for l in &lines {
        eprintln!("agent: {l}");
    }
    Shadow::new(said, lines, kept_n, derived_n)
}

/// What target `t`'s key of `step` reads that changed since it was kept: its key lines now
/// against those of the context it was kept in (`at`'s manifest and inputs, the rest as now),
/// the lines of either side alone, a few of each.
fn key_lines_apart(step: &str, t: &str, at: &Context, ask: &Ask) -> String {
    let reach = ask.reach.as_ref().map(|(_, r)| &**r);
    let lines = |m, i| {
        let x = KeyCtx::new(&ask.covs.all, &ask.date, m, i, reach, &ask.tiles);
        super::steps::key_lines(step, t, &x).unwrap_or_default()
    };
    let (now, then) = (lines(&ask.manifest, &ask.inputs), lines(&at.manifest, &at.inputs));
    let (a, b): (std::collections::HashSet<&String>, std::collections::HashSet<&String>) =
        (now.iter().collect(), then.iter().collect());
    let only = |v: &[String], other: &std::collections::HashSet<&String>, sign: &str| -> (usize, Vec<String>) {
        let o: Vec<&String> = v.iter().filter(|l| !other.contains(l)).collect();
        (o.len(), o.iter().take(3).map(|l| format!("{sign} {l}")).collect())
    };
    let ((na, sa), (nb, sb)) = (only(&now, &b, "+"), only(&then, &a, "-"));
    format!(
        "; its key lines ({} now): {na} now alone, {nb} then alone{}",
        now.len(),
        sa.iter().chain(&sb).map(|l| format!("; {l}")).collect::<String>()
    )
}

/// Where plan `a` first differs from `b`: the field, and each around the first character apart.
fn first_difference(a: &Planned, b: &Planned) -> String {
    let Planned {
        work,
        ready,
        building,
        regions,
        drops,
        low,
        catalogue_held,
        catalogue_due,
        unknown,
        backfill,
        publishing,
        idle,
        left,
        held,
        checklist,
        built,
    } = a;
    let apart = |what: &str, a: String, b: String| -> String {
        let i =
            a.char_indices().zip(b.chars()).find(|((_, x), y)| x != y).map_or(a.len().min(b.len()), |((i, _), _)| i);
        let around = |s: &str| -> String {
            s.chars().skip(s[..i.min(s.len())].chars().count().saturating_sub(60)).take(160).collect()
        };
        format!("differs in its {what}: …{}… against the plan's …{}…", around(&a), around(&b))
    };
    macro_rules! field {
        ($($f:ident),*) => {
            $(if *$f != b.$f {
                return apart(stringify!($f), format!("{:?}", $f), format!("{:?}", b.$f));
            })*
        };
    }
    field!(
        work,
        ready,
        building,
        regions,
        drops,
        low,
        catalogue_held,
        catalogue_due,
        unknown,
        backfill,
        publishing,
        idle,
        left,
        held,
        checklist,
        built
    );
    "differs".to_string()
}

impl Held {
    /// Nothing held yet, the terrain packs' indexes kept in the agent's folder `home` (`pack-idx/`),
    /// its keys leaving the records that must be asked again to a pass off the plan's thread
    /// (`start_reask`).
    fn new(home: &std::path::Path) -> Held {
        let mut tiles = TerrainTiles::new(Some(home.join("pack-idx")));
        tiles.defer();
        Held {
            tiles: RefCell::new(tiles),
            reach: RefCell::default(),
            reach_now: RefCell::default(),
            kept: RefCell::default(),
            memo: RefCell::default(),
            shadow: RefCell::default(),
            shadow_failed: Arc::default(),
            shadowing: Cell::new(true),
            reask_seen: Cell::new(0),
            home: home.to_path_buf(),
            last_plan: Cell::new(None),
            #[cfg(test)]
            during_plan: Cell::new(None),
        }
    }

    /// Asks again the records that must be, when that's due (idents::warm_due) and no pass runs:
    /// those found by a probe of the warms due, which reads none (`TerrainTiles::for_probe`,
    /// idents::ask_due). Asked here, on the plan's thread, when they take less than the last plan
    /// took, by the seconds a file byte of their steps has taken to ask so far and their sizes as
    /// their heads keep them (`Reask::estimate`: none measured, or a size not known, not here), and
    /// fit together in the memory above the floor (`record_cost`, `room_now`: no admission here);
    /// else by a pass off it (`run_pass`: each record admitted within that memory,
    /// buildstore::asked::Reask::admit), the lines it works out put in the memo the plan's keys
    /// read, their heads kept. Until the pass ends the keys of a record it hasn't asked yet wait
    /// (`defers_now`), and the plan offers the rest; its end kicks a plan (`kick`).
    fn start_reask(&self, r: &Round, reach: Option<Arc<Reaches>>, tiles: &TerrainTiles) {
        let x = KeyCtx::new(&r.covs.all, r.date, r.manifest, r.inputs, reach.as_deref(), tiles);
        if !tiles.defers() || tiles.defers_now() || !super::idents::warm_due(&x) {
            return;
        }
        let found = Arc::new(buildstore::asked::Found::default());
        let probe = tiles.for_probe(found.clone());
        super::idents::ask_due(&KeyCtx::new(&r.covs.all, r.date, r.manifest, r.inputs, reach.as_deref(), &probe));
        let items = found.take();
        let est = tiles.reask().estimate(items.iter().map(|n| (n.step.as_str(), n.size)));
        let cost: u64 = items.iter().map(|n| buildstore::asked::record_cost(n.size)).sum();
        let fits = || room_now(&self.home).is_none_or(|room| cost <= room);
        if items.is_empty() || est.zip(self.last_plan.get()).is_some_and(|(e, p)| e <= p.as_secs_f64()) && fits() {
            super::idents::warm_all(&x);
            return;
        }
        let Some(pass) = tiles.reask().pass(items.len()) else { return };
        let (covs, date, m, inputs) = (r.covs.clone(), r.date.to_string(), r.manifest.clone(), r.inputs.clone());
        let home = self.home.clone();
        let t = tiles.for_reask(Arc::new(move || room_now(&home)));
        let work = move || super::idents::warm_all(&KeyCtx::new(&covs.all, &date, &m, &inputs, reach.as_deref(), &t));
        if let Err(e) = run_pass(pass, work) {
            eprintln!("agent: the thread asking records again: {e}");
        }
    }

    /// The terrain packs' indexes `manifest` names, those not yet held read (from `pack-idx/`, else
    /// the NAS: half a minute for the whole build's, once).
    fn terrain_tiles(&self, root: &NasRoot, manifest: &BTreeMap<String, String>) -> std::cell::Ref<'_, TerrainTiles> {
        let t = std::time::Instant::now();
        let n = self.tiles.borrow_mut().load(root, manifest);
        if n > 0 {
            eprintln!(
                "agent: read the indexes of {n} terrain pack{} in {:.1} s",
                if n == 1 { "" } else { "s" },
                t.elapsed().as_secs_f64()
            );
        }
        self.tiles.borrow()
    }

    /// The pass's reaches (roads::reach), once they're made for the current version (Ok(None)
    /// until then: no z6 tile is planned, and the reach job comes first among the pass's worldwide
    /// jobs), or why they can't be read.
    fn current_reach(
        &self,
        root: &NasRoot,
        manifest: &BTreeMap<String, String>,
        keys: &Keys,
        date: &str,
    ) -> Result<Option<(String, Arc<Reaches>)>, roads::reach::LoadError> {
        let cx = build::PassCtx::default();
        if build::reach_work(&cx.ctx(date, manifest), keys).is_some() {
            return Ok(None);
        }
        let Some(c) = manifest.get(&roads::reach::logical(date)) else { return Ok(None) };
        // (Read again when the base packs' extents kept with them change too: codecs::extents.)
        let c = &format!("{c} {}", codecs::extents::stamp(root));
        let mut cached = self.reach.borrow_mut();
        if let Some(have) = cached.as_ref().filter(|(have, _)| have == c) {
            return Ok(Some(have.clone()));
        }
        let Some(r) = Reaches::load(root, manifest, date)? else { return Ok(None) };
        *cached = Some((c.clone(), Arc::new(r)));
        Ok(cached.clone())
    }

    /// `f` of the round's keying context, with the plan's keys.
    fn with_keys<T>(&self, r: &Round, f: impl FnOnce(&KeyCtx) -> T) -> T {
        let reach = self.reach_now.borrow().clone();
        let tiles = self.terrain_tiles(r.root, r.manifest);
        let memo = self.memo.borrow();
        let x = KeyCtx::new(&r.covs.all, r.date, r.manifest, r.inputs, reach.as_ref().map(|(_, r)| &**r), &tiles);
        match memo.as_ref() {
            Some(m) => f(&x.memo(m)),
            None => f(&x),
        }
    }

    /// The plan just made (`planned`, with `memo`, on `tiles`, in `made`: its wall time and its
    /// thread's CPU time; `reask`, the pass asking records again as it began: whether one ran, and
    /// how many had ended) handed to its shadow, with a copy of its round.
    #[allow(clippy::too_many_arguments)]
    fn ask_shadow(
        &self,
        r: &Round,
        publish: Publish,
        tiles: &TerrainTiles,
        planned: &Planned,
        memo: &KeyMemo,
        made: (Duration, Duration),
        reask: (bool, u64),
    ) {
        let mut s = self.shadow.borrow_mut();
        let Some(sh) = live(&mut s) else { return };
        debug_assert!(std::ptr::eq(publish.each, &r.covs.each[..]), "the plan publishes by the coverages' regions");
        sh.asked += 1;
        let ask = Ask {
            n: sh.asked,
            covs: r.covs.clone(),
            date: r.date.to_string(),
            manifest: r.manifest.clone(),
            inputs: r.inputs.clone(),
            done: r.done.clone(),
            reach: self.reach_now.borrow().clone(),
            tiles: tiles.clone(),
            on_map: publish.on_map.clone(),
            served: publish.served.clone(),
            since_catalogue: publish.since_catalogue,
            held_for: publish.held_for,
            held: publish.held,
            way: publish.way,
            planned: planned.clone(),
            keys: memo.keys(),
            wall: made.0,
            cpu: made.1,
            reask,
        };
        // (One waits at most, the latest: one it replaces is never shadowed.)
        sh.asks.put(ask);
    }

    /// While it lives, the plan's shadow starts no plan (`bus::Post::hold`): one started at once
    /// (the plan's own just ended) would have its peak beside this plan's. The worker started
    /// with the first plan, and again with a plan after it ended (`live`); None while shadows are
    /// off, or when it has no thread.
    fn shadow_hold(&self) -> Option<agentcore::agent::bus::Hold<Ask>> {
        if !self.shadowing.get() {
            return None;
        }
        let mut s = self.shadow.borrow_mut();
        if live(&mut s).is_none() {
            *s = Shadowing::start(&self.shadow_failed);
        }
        s.as_ref().map(|s| s.asks.hold())
    }
}

/// The plans' shadow while its worker runs: one whose worker ended (its mailbox closed) dropped,
/// so no plan is copied for it.
fn live(s: &mut Option<Shadowing>) -> Option<&mut Shadowing> {
    if s.as_ref().is_some_and(|sh| sh.asks.closed()) {
        *s = None;
    }
    s.as_mut()
}

impl PlanHeld for Held {
    fn let_go(&self) {
        self.kept.borrow_mut().take();
        self.memo.borrow_mut().take();
    }
    fn has_kept(&self) -> bool {
        self.kept.borrow().is_some()
    }
    fn pass_work(
        &self,
        root: &NasRoot,
        date: Option<&str>,
        manifest: &BTreeMap<String, String>,
        keys: &Keys,
        ask: PassAsk,
        names: Option<&dyn Fn() -> NamesTodo>,
    ) -> PassWork {
        let planning = names.is_some();
        let reads = build::PassReads {
            release: date.and_then(|_| bld::buildtiles::release_of(root, manifest).ok()),
            lakefill: ask.lakefill,
            reach: &|| date.filter(|_| planning).and_then(|d| self.current_reach(root, manifest, keys, d).err()),
            failures: ask.failures,
        };
        build::pass_work(date, manifest, keys, reads, names)
    }
    fn begin_round(&self, root: &NasRoot, manifest: &BTreeMap<String, String>, done: &Keys, date: &str) {
        *self.reach_now.borrow_mut() = self.current_reach(root, manifest, done, date).ok().flatten();
    }
    fn plan(&self, r: &Round, publish: Publish, refilter: bool) -> (Planned, Option<agentcore::agent::gc::DepthKeep>) {
        let reach_now = self.reach_now.borrow().clone();
        let reach = reach_now.as_ref().map(|(_, r)| &**r);
        let cov = &r.covs.all;
        let reused = if refilter { self.kept.borrow_mut().take().zip(self.memo.borrow_mut().take()) } else { None };
        let reused = reused.filter(|(_, memo)| {
            memo.serves(&KeyCtx::new(cov, r.date, r.manifest, r.inputs, reach, &self.terrain_tiles(r.root, r.manifest)))
        });
        let depth =
            build::depth_kept(cov, r.manifest, &self.terrain_tiles(r.root, r.manifest), r.done, jobrt::jobs::now_s());
        let (planned, memo) = match reused {
            Some(k) => k,
            None => {
                let memo = KeyMemo::default();
                let tiles = self.terrain_tiles(r.root, r.manifest);
                self.start_reask(r, reach_now.as_ref().map(|(_, r)| r.clone()), &tiles);
                nasread::PLAN.enter("build::plan");
                let (t, cpu) = (Instant::now(), jobrt::sys::thread_cpu_ns());
                // (As the plan begins: a pass ending while it's made leaves keys it waited for.)
                let reask = (tiles.defers_now(), tiles.reask().now().ended);
                let hold = self.shadow_hold();
                let p = build::plan_with(&memo, cov, r.date, r.manifest, r.done, r.inputs, reach, &tiles, publish);
                #[cfg(test)]
                if let Some(f) = self.during_plan.take() {
                    f();
                }
                self.last_plan.set(Some(t.elapsed()));
                if self.shadowing.get() {
                    let cpu = Duration::from_nanos(jobrt::sys::thread_cpu_ns().saturating_sub(cpu));
                    nasread::PLAN.enter("its shadow's copy");
                    self.ask_shadow(r, publish, &tiles, &p, &memo, (t.elapsed(), cpu), reask);
                }
                // (Its ask left first: the worker takes this plan's, not the one before.)
                drop((hold, tiles));
                (p, memo)
            }
        };
        *self.kept.borrow_mut() = Some(planned.clone());
        *self.memo.borrow_mut() = Some(memo);
        (planned, depth)
    }
    #[cfg(test)]
    fn shadow(&self) -> Option<Shadow> {
        let mut s = self.shadow.borrow_mut();
        let s = s.as_mut()?;
        while s.last.0 < s.asked {
            match s.said.recv() {
                Ok((n, said)) => s.last = (n, Some(said)),
                Err(_) => break,
            }
        }
        s.last.1.clone()
    }
    fn heritage_waits(&self, r: &Round) -> Option<String> {
        self.with_keys(r, build::heritage_awaits_acceptance)
    }
    fn timetables_todo(&self, r: &Round) -> Option<Work> {
        self.with_keys(r, |x| build::timetables_todo_work(x, r.done))
    }
    fn chains_left(&self, r: &Round) -> [Vec<Work>; 5] {
        self.with_keys(r, |x| build::chains_left(x, r.done))
    }
    fn reasking(&self) -> Option<String> {
        let s = self.tiles.borrow().reask().now();
        let gb = |b: u64| format!("{:.1} GB", b as f64 / (1u64 << 30) as f64);
        let held = match (s.held(), s.alone) {
            (Some((cost, room)), _) => {
                format!("; one of {} waits for room above the memory floor ({} there)", gb(cost), gb(room))
            }
            (None, Some(cost)) => format!("; one of {}, more than the room above the memory floor, alone", gb(cost)),
            (None, None) => String::new(),
        };
        if let Some(why) = &s.panicked {
            return Some(format!(
                "the pass asking them again panicked ({why}) after {} of {}: the targets of those not asked \
                 wait, and any due later: a panic in its own work comes back after a restart, and needs a fixed build",
                s.done, s.total
            ));
        }
        s.running.then(|| {
            format!(
                "asked again by this build's answering code off the plan's thread, {} of {}{held}: \
                 the targets of those not asked yet wait",
                s.done, s.total
            )
        })
    }
    fn kick(&self) -> Option<&'static str> {
        let s = self.tiles.borrow().reask().now();
        (self.reask_seen.replace(s.ended) != s.ended && s.panicked.is_none())
            .then_some("the records asked again are in")
    }
    fn unknown_why(&self, manifest: &BTreeMap<String, String>, n: usize) -> String {
        // (A z6 tile's coverage line waits for the pass asking records again: `reasking` says how far.)
        if self.tiles.borrow().defers_now() {
            return format!(
                "{n} of them wait while the coverage records are asked again (or for what else their keys read)"
            );
        }
        match self.tiles.borrow().elevation(manifest) {
            Ok(None) => "the records don't say the build reads the declared elevation datasets yet (their switch, docs/inputs.md §6.8)".to_string(),
            Err(e) => e.0,
            Ok(Some(_)) => {
                let why = self.tiles.borrow().unread().next().map(|(c, e)| format!(": {c}, {e}")).unwrap_or_default();
                format!("the terrain's indexes can't be read now for {n} of them{why}")
            }
        }
    }
    fn restaled_by(
        &self,
        manifest: &BTreeMap<String, String>,
        served: &BTreeMap<String, String>,
        tiles: &[String],
    ) -> BTreeMap<String, Vec<String>> {
        build::restaled_by(manifest, self.reach_now.borrow().as_ref().map(|(_, r)| &**r), served, tiles)
    }
    fn region_counts(
        &self,
        root: &NasRoot,
        date: String,
        manifest: BTreeMap<String, String>,
        covs: Arc<agentcore::agent::Coverages>,
        keys: Keys,
    ) -> Box<dyn FnOnce() -> RegionCounts + Send> {
        let reach = self.current_reach(root, &manifest, &keys, &date).ok().flatten().map(|(_, r)| r);
        let tiles = self.terrain_tiles(root, &manifest).clone();
        let root = root.clone();
        Box::new(move || {
            let inputs = key_inputs(&root, &manifest);
            let x = KeyCtx::new(&covs.all, &date, &manifest, &inputs, reach.as_deref(), &tiles);
            build::region_steps(&x, &covs.each, &keys)
        })
    }
    #[cfg(test)]
    fn shadow_for_test(&self, on: bool) {
        self.shadowing.set(on);
    }
    #[cfg(test)]
    fn keep_for_test(&self, p: Planned) {
        *self.kept.borrow_mut() = Some(p);
        *self.memo.borrow_mut() = Some(KeyMemo::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rayon::prelude::*;

    /// The shadow's work, on its threads, leaves the plan's phase as the plan set it (task #1077:
    /// `build::plan`'s sections enter `nasread::PLAN`'s phases on whatever thread runs them): there
    /// each enter goes nowhere (None, even after another: on a phased thread the second says the
    /// first). Nothing read of the process-wide `PLAN`, which other tests enter at once (#1540).
    #[test]
    fn a_shadow_leaves_the_plans_phase() {
        let none = |name| {
            let ends = [nasread::PLAN.enter(name), nasread::PLAN.enter(name)];
            assert_eq!(ends.map(|e| e.map(|e| e.0)), [None, None], "{name}");
        };
        shadow_pool().unwrap().install(|| {
            none("build::plan: the checklist");
            (0..64).into_par_iter().for_each(|_| none("build::plan: the regions"));
        });
    }

    /// Task #1540: a shadow whose worker ended (its mailbox closed, as its pool unbuilt leaves it)
    /// is dropped, copied nothing (`live`), and the next plan starts another (`shadow_hold`).
    #[test]
    fn a_shadow_whose_worker_ended_is_started_again() {
        let ended = || {
            let (asks, inbox) = agentcore::agent::bus::mailbox::<Ask>();
            std::thread::spawn(move || drop(inbox)).join().unwrap();
            let (_, said) = std::sync::mpsc::channel();
            Some(Shadowing { asks, asked: 7, said, last: (0, None) })
        };
        let mut s = ended();
        assert!(live(&mut s).is_none(), "an ended worker's shadow is copied nothing");
        assert!(s.is_none(), "and dropped");
        let held = Held::new(&std::env::temp_dir().join("never-read"));
        *held.shadow.borrow_mut() = ended();
        let hold = held.shadow_hold().expect("a shadow started again");
        drop(hold);
        {
            let s = held.shadow.borrow();
            let s = s.as_ref().unwrap();
            assert!(!s.asks.closed(), "a new worker's");
            assert_eq!(s.asked, 0);
        }
        // (And it plans: a plan of no regions, shadowed, the same.)
        let covs = Arc::new(agentcore::agent::Coverages { all: Default::default(), each: Vec::new() });
        let (none, tiles, memo) = (BTreeMap::<String, String>::new(), TerrainTiles::default(), KeyMemo::default());
        let on_map = BTreeMap::new();
        let publish = Publish {
            each: &covs.each,
            on_map: &on_map,
            served: &none,
            since_catalogue: None,
            held_for: None,
            held: false,
            way: Default::default(),
        };
        let planned = build::plan_with(&memo, &covs.all, "d", &none, &Keys::default(), &none, None, &tiles, publish);
        {
            let mut s = held.shadow.borrow_mut();
            let sh = s.as_mut().unwrap();
            sh.asked += 1;
            sh.asks.put(Ask {
                n: sh.asked,
                covs: covs.clone(),
                date: "d".into(),
                manifest: none.clone(),
                inputs: none.clone(),
                done: Keys::default(),
                reach: None,
                tiles: tiles.clone(),
                on_map: on_map.clone(),
                served: none.clone(),
                since_catalogue: None,
                held_for: None,
                held: false,
                way: Default::default(),
                planned,
                keys: memo.keys(),
                wall: Duration::ZERO,
                cpu: Duration::ZERO,
                reask: (false, 0),
            });
        }
        let said = held.shadow().expect("the new worker's shadow plan").said;
        assert!(said.starts_with("plan shadow 1 (") && !said.contains("panicked"), "{said}");
    }

    /// Task #1540's review: a shadow's worker failing to start is said once, not with every plan,
    /// until one has started.
    #[test]
    fn a_shadow_failing_to_start_is_said_once() {
        let said = AtomicBool::new(false);
        assert_eq!([say_once(&said, "down"), say_once(&said, "down")], [true, false]);
        said.store(false, Ordering::Relaxed);
        assert!(say_once(&said, "down"), "said again after one started");
    }

    /// Two pois records on a NAS at `d`, one put by answering code 1 (asked again) and one by this
    /// build's; the coverage they read, and the manifest naming them, by target.
    fn two_records(
        d: &std::path::Path,
    ) -> (buildstore::coverage::Coverage, BTreeMap<String, String>, [&'static str; 2]) {
        use buildstore::asked::{target_logical, Record};
        use buildstore::coverage::{fixture_circle, Asking, Coverage, Shape};
        let shape = Shape::new("r0: c".into(), vec![fixture_circle(-21.9, 64.13, 20.0)], 1000.0);
        let c = Coverage { shapes: vec![shape], ..Default::default() };
        let asking = Asking::new(&c);
        assert!(asking.contains([-219_000_000, 641_300_000]));
        let asked = asking.asked();
        let (old, fresh) = ("6/28/17", "6/27/17");
        let mut m = BTreeMap::new();
        for (t, hash, answering) in [(old, "1111111111111111", 1), (fresh, "2222222222222222", 2)] {
            let geo = super::super::idents::clip_geo(&c, codecs::tile::TileId::parse(t).unwrap());
            let mut r = Record::read_as(&c, geo, asked.clone(), Vec::new(), format!("ran {t}"));
            r.answering = answering;
            let content = format!("{}.{hash}.json.zst", target_logical("pois", t));
            let p = d.join("nas").join(&content);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, r.to_bytes()).unwrap();
            m.insert(target_logical("pois", t), content);
        }
        (c, m, [old, fresh])
    }

    /// Task #1590 review: the agent's plan asks the records again by a pass off its thread
    /// (`Held::start_reask`) when it has no measure of what they take, or they take more than a
    /// plan: the record whose cheap test moved left to it, one pass at a time; its end lets the key
    /// find its line and kicks one plan. With a measure less than the last plan's, on the plan's
    /// thread: the line there at once, no pass, no kick.
    #[test]
    fn records_asked_again_by_a_pass_end_it_and_kick_a_plan_or_are_asked_inline_when_small() {
        let d = tempfile::tempdir().unwrap();
        let root = NasRoot::local_for_test(d.path().join("nas"));
        let (c, m, [old, fresh]) = two_records(d.path());
        let covs = Arc::new(agentcore::agent::Coverages { all: c.clone(), each: Vec::new() });
        let (inputs, done) = (BTreeMap::new(), Keys::default());
        let r = Round { root: &root, covs: &covs, date: "d", manifest: &m, inputs: &inputs, done: &done };
        let key = |tiles: &TerrainTiles, u: &str| {
            super::super::idents::coverage_clip(u, &KeyCtx::new(&c, "d", &m, &inputs, None, tiles))
                .map(|mut l| l.remove(0))
        };
        let ran = |t: &str| Some(format!("ran {t}"));
        // By a pass: no measure yet.
        let held = Held::new(&d.path().join("by-pass"));
        assert_eq!(held.kick(), None);
        let tiles = held.terrain_tiles(&root, &m);
        held.start_reask(&r, None, &tiles);
        store::testkit::eventually("the pass ended", || tiles.reask().now().ended == 1);
        let s = tiles.reask().now();
        assert_eq!((s.running, s.total, s.done), (false, 1, 1), "one record, a true total");
        assert_eq!((key(&tiles, old), key(&tiles, fresh)), (ran(old), ran(fresh)));
        drop(tiles);
        assert_eq!(held.reasking(), None);
        assert_eq!(held.kick(), Some("the records asked again are in"));
        assert_eq!(held.kick(), None, "one kick a pass");
        // Inline: a pois record measured at less than the last plan took.
        let held = Held::new(&d.path().join("inline"));
        held.last_plan.set(Some(Duration::from_secs(1)));
        let tiles = held.terrain_tiles(&root, &m);
        tiles.reask().took("pois", 1e-6, 1_000);
        held.start_reask(&r, None, &tiles);
        let s = tiles.reask().now();
        assert_eq!((s.running, s.ended, s.done), (false, 0, 1), "asked on the plan's thread");
        assert_eq!(key(&tiles, old), ran(old));
        drop(tiles);
        assert_eq!(held.kick(), None, "no pass, no kick");
        // A plan longer than none: by a pass again (another Mac's home, nothing asked yet).
        // By a pass, each begun as `start_reask` returns (its total set): a plan shorter than the
        // estimate; a step unmeasured, whatever the last plan took; a measure under the last
        // plan's but more than the room above the floor (the guard's sample here: 1 MB).
        let by_pass = |home: &str, last: u64, took: bool| {
            let held = Held::new(&d.path().join(home));
            held.last_plan.set(Some(Duration::from_secs(last)));
            let tiles = held.terrain_tiles(&root, &m);
            if took {
                tiles.reask().took("pois", 1e-6, 1_000);
            }
            held.start_reask(&r, None, &tiles);
            assert_eq!(tiles.reask().now().total, 1, "{home}: by a pass");
            store::testkit::eventually("the pass ended", || tiles.reask().now().ended == 1);
        };
        by_pass("measured-longer", 0, true);
        by_pass("unmeasured", 1, false);
        use agentcore::agent::memguard::{Live, Reading, LIVE};
        std::fs::create_dir_all(d.path().join("no-room")).unwrap();
        let reading = Reading { avail_mb: 1, ..Default::default() };
        let l = Live { at: jobrt::jobs::now_s(), on: true, reading: Some(reading), ..Default::default() };
        std::fs::write(d.path().join("no-room").join(LIVE), serde_json::to_vec(&l).unwrap()).unwrap();
        by_pass("no-room", 1, true);
    }

    /// Task #1590 review: once a pass panicked no plan is kicked for it, none starts again, and
    /// the records it hadn't asked wait, said in the status: a panic of the code's own doesn't
    /// loop.
    #[test]
    fn after_a_pass_panicked_its_records_wait_and_no_plan_is_kicked() {
        let d = tempfile::tempdir().unwrap();
        let root = NasRoot::local_for_test(d.path().join("nas"));
        let (c, m, [old, _]) = two_records(d.path());
        let covs = Arc::new(agentcore::agent::Coverages { all: c.clone(), each: Vec::new() });
        let (inputs, done) = (BTreeMap::new(), Keys::default());
        let r = Round { root: &root, covs: &covs, date: "d", manifest: &m, inputs: &inputs, done: &done };
        let held = Held::new(&d.path().join("home"));
        let tiles = held.terrain_tiles(&root, &m);
        let pass = tiles.reask().pass(1).unwrap();
        run_pass(pass, || panic!("a warm's")).unwrap().join().expect("the panic caught");
        drop(tiles);
        assert_eq!(held.kick(), None, "no plan kicked");
        let said = held.reasking().expect("said");
        assert!(said.contains("panicked (a warm's)") && said.contains("needs a fixed build"), "{said}");
        let tiles = held.terrain_tiles(&root, &m);
        held.start_reask(&r, None, &tiles);
        let s = tiles.reask().now();
        assert_eq!((s.running, s.ended), (false, 1), "none started again");
        let x = KeyCtx::new(&c, "d", &m, &inputs, None, &tiles);
        assert_eq!(super::super::idents::coverage_clip(old, &x), None, "its record waits");
    }

    /// Task #1590 review: a pass ending while a plan is made leaves the plan's keys of its records
    /// waiting: its shadow, by the pass as the plan began, compares nothing.
    #[test]
    fn a_pass_ending_during_a_plan_leaves_its_shadow_comparing_nothing() {
        let d = tempfile::tempdir().unwrap();
        let root = NasRoot::local_for_test(d.path().join("nas"));
        let covs = Arc::new(agentcore::agent::Coverages { all: Default::default(), each: Vec::new() });
        let (none, done) = (BTreeMap::<String, String>::new(), Keys::default());
        let r = Round { root: &root, covs: &covs, date: "d", manifest: &none, inputs: &none, done: &done };
        let on_map = BTreeMap::new();
        let publish = || Publish {
            each: &covs.each,
            on_map: &on_map,
            served: &none,
            since_catalogue: None,
            held_for: None,
            held: false,
            way: Default::default(),
        };
        let held = Held::new(&d.path().join("home"));
        held.plan(&r, publish(), false);
        assert!(!held.shadow().expect("the first plan's shadow").said.contains("not compared"));
        let pass = held.tiles.borrow().reask().pass(0).unwrap();
        held.during_plan.set(Some(Box::new(move || drop(pass))));
        held.plan(&r, publish(), false);
        let said = held.shadow().expect("the plan's shadow").said;
        assert!(said.contains("not compared"), "{said}");
    }

    /// Task #1590 review: a pass whose work panics, on its pool, ends all the same (its `Pass`
    /// dropped as it unwinds), the panic said: the keys of the records it hadn't asked don't wait
    /// for good.
    #[test]
    fn a_pass_that_panics_ends() {
        let r = Arc::new(buildstore::asked::Reask::default());
        let pass = r.pass(4).unwrap();
        let work = || (0..4).into_par_iter().for_each(|i| assert!(i < 2, "a warm's"));
        run_pass(pass, work).unwrap().join().expect("the panic caught");
        let s = r.now();
        assert_eq!((s.running, s.ended), (false, 1));
    }

    /// Task #1590 review: the pass's room is the guard's reading's low usable memory less the
    /// floor; none when the guard guards nothing or its sample is older than two of its samples.
    #[test]
    fn the_room_is_none_when_the_guards_sample_is_stale() {
        use agentcore::agent::memguard::{Live, Reading, EVERY, LIVE};
        let d = tempfile::tempdir().unwrap();
        let reading = Reading { avail_mb: 9000, floor_mb: 2000, ..Default::default() };
        let put = |at: u64, on: bool| {
            let l = Live { at, on, reading: Some(reading), ..Default::default() };
            std::fs::write(d.path().join(LIVE), serde_json::to_vec(&l).unwrap()).unwrap();
            room_now(d.path())
        };
        let now = jobrt::jobs::now_s();
        assert_eq!(put(now, true), Some((reading.low_usable_mb() - 2000) << 20));
        assert_eq!(put(now - 2 * EVERY.as_secs(), true), Some((reading.low_usable_mb() - 2000) << 20));
        assert_eq!(put(now - 2 * EVERY.as_secs() - 2, true), None, "stale");
        assert_eq!(put(now, false), None, "guarding nothing");
    }

    /// An `Ask` of an empty round on `tiles`, as a plan made with `reask` (whether a pass asking
    /// records again ran, and how many had ended).
    fn empty_ask(tiles: &TerrainTiles, reask: (bool, u64)) -> Ask {
        let covs = Arc::new(agentcore::agent::Coverages { all: Default::default(), each: Vec::new() });
        let (none, memo, on_map) = (BTreeMap::<String, String>::new(), KeyMemo::default(), BTreeMap::new());
        let publish = Publish {
            each: &covs.each,
            on_map: &on_map,
            served: &none,
            since_catalogue: None,
            held_for: None,
            held: false,
            way: Default::default(),
        };
        let planned = build::plan_with(&memo, &covs.all, "d", &none, &Keys::default(), &none, None, tiles, publish);
        Ask {
            n: 1,
            covs: covs.clone(),
            date: "d".into(),
            manifest: none.clone(),
            inputs: none.clone(),
            done: Keys::default(),
            reach: None,
            tiles: tiles.clone(),
            on_map,
            served: none,
            since_catalogue: None,
            held_for: None,
            held: false,
            way: Default::default(),
            planned,
            keys: memo.keys(),
            wall: Duration::ZERO,
            cpu: Duration::ZERO,
            reask,
        }
    }

    /// Task #1590 review: no false DIFFERS from the plan's shadow (#1077) while records are asked
    /// again off the plan's thread: one made while a pass ran, as one ran, or after one ended since
    /// the plan, compares nothing and says so; one with none since compares.
    #[test]
    fn a_shadow_compares_nothing_while_records_are_asked_again() {
        let tiles = TerrainTiles::default();
        let compared = |ask: Ask| !shadow(&mut None, ask, 0).said.contains("not compared");
        assert!(compared(empty_ask(&tiles, (false, 0))));
        assert!(!compared(empty_ask(&tiles, (true, 0))), "one ran as the plan was made");
        let pass = tiles.reask().pass(0).unwrap();
        assert!(!compared(empty_ask(&tiles, (false, 0))), "one runs");
        drop(pass);
        assert!(!compared(empty_ask(&tiles, (false, 0))), "one ended since");
        assert!(compared(empty_ask(&tiles, (false, 1))));
    }
}
