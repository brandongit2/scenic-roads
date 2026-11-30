//! The build page's map's finished tiles (task #674): every tile target the build has recorded as
//! built, by step, from its keys (`state/build/jobs.json`, crate::pool::records::Keys), for
//! `/api/built`. The history's job ends (what the map read before) reach back only as far as the
//! page has read them and the history keeps; the keys hold every target built, whenever, and every
//! Mac reads the same file, so each Mac's page draws the same tiles.
//!
//! With each step's tiles, those that made nothing for the map (task #839): a target recorded built
//! none of whose published files (`outputs_of`) the manifest names, e.g. a deep
//! tile with no fine data there (terrain::terrain_deep, `PRESENCE`), sent as `empty: {step: [i]}`,
//! indexes into the step's list (6,276 of terrain-deep's 7,243 in term 599's brief, 29 Oct: ~50 KB on 247 KB). The keys and the
//! manifest come from one brief: the one the lead's coordinator serves, in process
//! (crate::agent::brief, docs/coordination.md step 8d); the NAS's while it serves none.
//!
//! And which are published (task #866): a target is published while the map (its log as
//! crate::agent::cataloguesview follows it: `files`, its `f/` names and their files) names one of
//! its published files (crate::agent::steps::output_names) and has each of them as the manifest
//! does (`published_of`): a target built again with new files since the latest catalogue is still
//! to publish. Sent as `published: {step: [i]}` for every step whose files are told by name (an
//! empty list: none published) with the map's `seq` (`catalogue`), both left out before the log is
//! read. A removal (a batch deleting its file) ends a tile's published life whatever map named it
//! before: Alaska's 4,363 deep packs dropped by catalogue 756 (29 Oct) had stayed drawn as
//! published, their drop runs' job ends taken as published once a later catalogue came. Every step
//! with tile targets that makes what the map serves (`Plan::publishes`) tells its files by name;
//! the others, the derive and fetch steps' work files, publish nothing, sent as `no_map: [step]`
//! (task #1602). With them, `saved`: when the records read were saved (crate::pool::records::Records::at),
//! so the page takes a job ended after it as not counted in them.
//!
//! Read only while a page asks (`ask`): a thread of its own reads the brief again when its last read
//! is older than `EVERY` (the one its coordinator holds, in process; the NAS's while it holds none);
//! the answer is the last read, never waiting on it.

use super::seam::Plan;
use crate::pool::records::Keys;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The keys are read again this often at most while a page asks.
pub const EVERY: Duration = Duration::from_secs(60);

/// Each step's tile targets ("z/x/y") recorded in `keys`: a per-target step's under its id (a
/// record's name with `-` for `_`), a `-root` step's (kept with the lo keys under its own name) as
/// the root tile, "0/0/0". Other records' targets (a worldwide step's) aren't tiles, records of
/// steps this app doesn't know (`Keys::other`: a retired step's, terrain_fine's) aren't drawn, and
/// terrain-hi's, slope-hi's and tree cover's z3 records (whole runs from before their z6 tiles,
/// `Keys`' docs; 18 each of terrain's and slope's on 26 Oct) aren't targets now: left out.
pub fn tiles_of(the_plan: &dyn Plan, keys: &Keys) -> BTreeMap<String, Vec<String>> {
    let tile = |t: &str| {
        let p: Vec<&str> = t.split('/').collect();
        p.len() == 3 && p.iter().all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let known = Keys { other: BTreeMap::new(), ..keys.clone() };
    let Ok(Value::Object(m)) = serde_json::to_value(&known) else { return out };
    for (name, v) in m {
        let Value::Object(targets) = v else { continue };
        let z3_old = matches!(name.as_str(), "terrain_hi" | "slope_hi" | "trees");
        let step = name.replace('_', "-");
        for (t, k) in &targets {
            // (A drop's record, its "none" key (build::is_none_key): the tile left coverage, its
            // packs dropped by design: not a tile built, left out (#839 review; 436 of terrain-hi's
            // 520 with no pack, 29 Oct).)
            if k.as_str().is_some_and(|k| the_plan.is_none_key(&step, t, k)) {
                continue;
            }
            if tile(t) && !(z3_old && t.starts_with("3/")) {
                out.entry(step.clone()).or_default().push(t.clone());
            } else if name == "lo" && t.ends_with("-root") {
                out.entry(t.clone()).or_default().push("0/0/0".into());
            }
        }
    }
    out
}

/// Each step's tile targets whose record in `keys` is a drop's (its "none" key, build::is_none_key:
/// the tile left coverage, its packs dropped), left out of `tiles_of`: the page leaves out a job end
/// for one of them (the drop run's own), task #866 review: an exact signal, not a time guess.
pub fn dropped_of(the_plan: &dyn Plan, keys: &Keys) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let known = Keys { other: BTreeMap::new(), ..keys.clone() };
    let Ok(Value::Object(m)) = serde_json::to_value(&known) else { return out };
    for (name, v) in m {
        let Value::Object(targets) = v else { continue };
        let step = name.replace('_', "-");
        for (t, k) in &targets {
            if k.as_str().is_some_and(|k| the_plan.is_none_key(&step, t, k)) {
                out.entry(step.clone()).or_default().push(t.clone());
            }
        }
    }
    out
}

/// Each told step's tiles (`outputs_of`) that made nothing to publish: indexes into its list of the
/// tiles none of whose published files the manifest names; a step with none such left out.
pub fn empty_of(outs: &BTreeMap<String, Vec<Option<Outputs>>>) -> BTreeMap<String, Vec<usize>> {
    let made_none = |o: &Outputs| o.iter().all(|(_, file)| file.is_none());
    outs.iter()
        .filter_map(|(step, tiles)| {
            let none: Vec<usize> =
                tiles.iter().enumerate().filter(|(_, o)| o.as_ref().is_some_and(made_none)).map(|(i, _)| i).collect();
            (!none.is_empty()).then(|| (step.clone(), none))
        })
        .collect()
}

#[derive(Default)]
struct Read {
    /// When the keys were last read (unix s; 0: never), and when, here.
    at: u64,
    read: Option<Instant>,
    steps: Arc<BTreeMap<String, Vec<String>>>,
    empty: Arc<BTreeMap<String, Vec<usize>>>,
    dropped: Arc<BTreeMap<String, Vec<String>>>,
    /// The told steps' tiles' outputs as the manifest had them (`outputs_of`).
    outs: Arc<BTreeMap<String, Vec<Option<Outputs>>>>,
    /// When the records read were saved (`saved_of`).
    saved: u64,
    error: Option<String>,
}

/// When records whose brief says `at` (crate::pool::records::Brief::at), read at `now`, were saved:
/// `at`; a brief that doesn't keep it (records saved by an app before it), when it was read, the
/// latest it can be.
pub fn saved_of(at: u64, now: u64) -> u64 {
    if at > 0 {
        at
    } else {
        now
    }
}

/// A tile's outputs as the build has them: each of its published files' names
/// (crate::agent::steps::output_names) with the file the manifest gives it, both hashed
/// (cataloguesview::hash; None: not in the manifest).
pub type Outputs = Vec<(u64, Option<u64>)>;

/// The outputs (`Outputs`) of each tile in `steps` (`tiles_of`) as manifest `m` has them, in its
/// step's list's order (None: a tile whose files aren't told by name), for every step whose files
/// are told by name.
pub fn outputs_of(
    the_plan: &dyn Plan,
    steps: &BTreeMap<String, Vec<String>>,
    m: &BTreeMap<String, String>,
) -> BTreeMap<String, Vec<Option<Outputs>>> {
    use super::cataloguesview::hash;
    let mut out = BTreeMap::new();
    for (step, tiles) in steps {
        let outs: Vec<Option<Outputs>> = tiles
            .iter()
            .map(|t| {
                let names = the_plan.output_names(step, t)?;
                Some(names.iter().map(|n| (hash(n), m.get(n).map(|c| hash(c)))).collect())
            })
            .collect();
        if outs.iter().any(Option::is_some) {
            out.insert(step.clone(), outs);
        }
    }
    out
}

/// Each told step's tiles (`outputs_of`) the latest catalogue publishes as built: indexes into its
/// list of the tiles the map (`on_map`: a name's file, hashed; None: not on the map) names an output
/// of, with each of their outputs the file the build has (one the build dropped, gone from the map
/// too). A tile built again since that catalogue, its files changed, isn't: its build is still to
/// publish.
pub fn published_of(
    outs: &BTreeMap<String, Vec<Option<Outputs>>>,
    on_map: impl Fn(u64) -> Option<u64>,
) -> BTreeMap<String, Vec<usize>> {
    let as_built =
        |o: &Outputs| o.iter().any(|(n, _)| on_map(*n).is_some()) && o.iter().all(|(n, file)| on_map(*n) == *file);
    outs.iter()
        .map(|(step, tiles)| {
            let on = tiles.iter().enumerate().filter(|(_, o)| o.as_ref().is_some_and(as_built)).map(|(i, _)| i);
            (step.clone(), on.collect())
        })
        .collect()
}

/// Every step of the plan's table that publishes nothing (`Plan::publishes`: a derive, fetch,
/// publish or upkeep step's), whether the keys record any tile of it or not: the page draws their
/// tiles only while queued or under way.
pub fn no_map_of(the_plan: &dyn Plan) -> Vec<String> {
    the_plan.step_names().into_iter().filter(|s| !the_plan.publishes(s)).map(String::from).collect()
}

pub struct BuiltView {
    the_plan: &'static dyn crate::agent::seam::Plan,
    root: store::nasfs::NasRoot,
    /// The catalogues read (the latest's names publish a tile); None: not told.
    catalogues: Option<Arc<super::cataloguesview::CataloguesView>>,
    /// The coordinator serving it, whose records' brief it reads (`served_by`); none told: the NAS's.
    lead: Arc<super::bus::Snap<std::sync::Weak<crate::coord::Coordinator>>>,
    read: Mutex<Read>,
    reading: AtomicBool,
}

impl std::fmt::Debug for BuiltView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltView").field("at", &self.read.lock().unwrap().at).finish()
    }
}

impl BuiltView {
    /// `root` read on the server's short schedule (store::nasfs::NasRoot::short_retry): a page's
    /// answer, read again a minute on; a blip ridden out, an outage shown as the error at once.
    pub fn new(
        the_plan: &'static dyn crate::agent::seam::Plan,
        root: &store::nasfs::NasRoot,
        catalogues: Option<Arc<super::cataloguesview::CataloguesView>>,
    ) -> Arc<Self> {
        Arc::new(BuiltView {
            the_plan,
            root: root.short_retry(),
            catalogues,
            lead: super::bus::Snap::new(std::sync::Weak::new()),
            read: Mutex::new(Read::default()),
            reading: AtomicBool::new(false),
        })
    }

    /// A page's ask: the reader started when it isn't running and the keys weren't read in the last
    /// `EVERY` (and the catalogues' reader, when due); the last read: `{at, saved, steps: {step:
    /// [z/x/y]}, empty: {step: [i]}, dropped: {step: [z/x/y]}, no_map: [step], error}` (`at` when the
    /// keys were read, `saved` when the records read were saved: a job ended after it isn't in
    /// them), with `published: {step: [i]}` and `catalogue` once the catalogues are read.
    pub fn ask(self: &Arc<Self>) -> Value {
        let due = self.read.lock().unwrap().read.is_none_or(|t| t.elapsed() >= EVERY);
        if due && !self.reading.swap(true, Ordering::SeqCst) {
            let me = self.clone();
            let started = std::thread::Builder::new().name("built-view".into()).spawn(move || {
                me.refresh();
                me.reading.store(false, Ordering::SeqCst);
            });
            if started.is_err() {
                self.reading.store(false, Ordering::SeqCst);
            }
        }
        let files = self.catalogues.as_ref().and_then(|cv| {
            cv.wake();
            cv.files()
        });
        let (at, saved, steps, empty, dropped, outs, error) = {
            let r = self.read.lock().unwrap();
            (r.at, r.saved, r.steps.clone(), r.empty.clone(), r.dropped.clone(), r.outs.clone(), r.error.clone())
        };
        let mut a = serde_json::json!({ "at": at, "saved": saved, "steps": *steps, "empty": *empty,
            "dropped": *dropped, "no_map": no_map_of(self.the_plan), "error": error });
        if let Some((n, files)) = files {
            a["published"] = serde_json::json!(published_of(&outs, |nh| files.get(&nh).copied()));
            a["catalogue"] = n.into();
        }
        a
    }

    /// Served by `c` (its `/api/built`): the records' brief read from it from now on.
    pub fn served_by(&self, c: &Arc<crate::coord::Coordinator>) {
        self.lead.set(Arc::downgrade(c));
    }

    /// Reads the keys and the manifest (the last read kept when they can't be read now).
    pub fn refresh(&self) {
        let served = self.lead.get().upgrade().and_then(|c| c.brief());
        let brief = match served {
            Some(h) => Ok(h.brief),
            None => crate::pool::records::Brief::now(&self.root).map(Arc::new),
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let got = brief.map(|b| {
            let steps = tiles_of(self.the_plan, &b.keys);
            let outs = outputs_of(self.the_plan, &steps, &b.manifest);
            (empty_of(&outs), dropped_of(self.the_plan, &b.keys), steps, outs, saved_of(b.at, now))
        });
        let mut r = self.read.lock().unwrap();
        r.read = Some(Instant::now());
        match got {
            Ok((e, d, s, o, saved)) => {
                r.steps = Arc::new(s);
                r.empty = Arc::new(e);
                r.dropped = Arc::new(d);
                r.outs = Arc::new(o);
                r.saved = saved;
                r.at = now;
                r.error = None;
            }
            Err(e) => r.error = Some(format!("{e:#}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_recorded_tile_by_its_step() {
        let mut k = Keys::default();
        k.record("terrain-deep", &[("10/257/342".into(), "a".into()), ("10/300/400".into(), "b".into())]);
        k.record("terrain-hi", &[("6/16/21".into(), "c".into()), ("3/2/2".into(), "old".into())]);
        k.record("trees", &[("3/2/2".into(), "old".into())]);
        k.record("bldfield-lo", &[("3/2/2".into(), "d".into())]);
        k.record("terrain-root", &[("terrain-root".into(), "e".into())]);
        k.record("outlines", &[("outlines".into(), "f".into())]);
        k.record("catalog", &[("catalog".into(), "g".into())]);
        k.other.insert("terrain_fine".into(), serde_json::json!({ "6/1/1": "h" }));
        let t = tiles_of(crate::agent::seam::for_tests(), &k);
        assert_eq!(t["terrain-deep"], ["10/257/342", "10/300/400"]);
        assert_eq!(t["terrain-hi"], ["6/16/21"]);
        assert_eq!(t["bldfield-lo"], ["3/2/2"]);
        assert_eq!(t["terrain-root"], ["0/0/0"]);
        assert_eq!(t.len(), 4, "{t:?}");
    }

    #[test]
    fn read_from_the_keys_file_while_asked() {
        let d = tempfile::tempdir().unwrap();
        let v = BuiltView::new(crate::agent::seam::for_tests(), &store::nasfs::NasRoot::local_for_test(d.path()), None);
        v.refresh();
        assert_eq!(v.ask()["steps"], serde_json::json!({}), "no keys yet: none built");
        let mut k = Keys::default();
        k.record("terrain-deep", &[("10/1/2".into(), "a".into())]);
        k.save(&store::nasfs::NasRoot::local_for_test(d.path())).unwrap();
        v.refresh();
        let a = v.ask();
        assert_eq!(a["steps"]["terrain-deep"], serde_json::json!(["10/1/2"]));
        assert!(a["error"].is_null() && a["at"].as_u64().unwrap() > 0);
        assert_eq!(a["empty"], serde_json::json!({ "terrain-deep": [0] }), "no pack named: nothing to publish");
        assert!(a.get("published").is_none(), "no catalogues told: not said");
        let no_map: Vec<String> = serde_json::from_value(a["no_map"].clone()).unwrap();
        assert!(no_map.contains(&"bldprep".to_string()) && !no_map.contains(&"terrain-deep".to_string()));
        // (Records saved by an app before `at`: when read, the latest they can be.)
        assert_eq!(a["saved"], a["at"]);
        let mut k = Keys::default();
        k.record("terrain-deep", &[("10/1/2".into(), "k1".into())]);
        let none = super::super::steps::none_key("terrain-deep", "10/3/4").unwrap();
        k.record("terrain-deep", &[("10/3/4".into(), none)]);
        assert_eq!(
            dropped_of(crate::agent::seam::for_tests(), &k),
            BTreeMap::from([("terrain-deep".to_string(), vec!["10/3/4".to_string()])])
        );
        assert_eq!(
            tiles_of(crate::agent::seam::for_tests(), &k)["terrain-deep"],
            ["10/1/2"],
            "a drop's record: no tile"
        );
    }

    #[test]
    fn the_targets_that_made_nothing_to_publish() {
        let mut k = Keys::default();
        k.record(
            "terrain-deep",
            &[("10/1/2".into(), "a".into()), ("10/3/4".into(), "b".into()), ("10/5/6".into(), "c".into())],
        );
        k.record("slope-deep", &[("10/1/2".into(), "a".into())]);
        k.record("terrain-hi", &[("6/1/2".into(), "a".into())]);
        k.record("terrain-root", &[("terrain-root".into(), "e".into())]);
        let m: BTreeMap<String, String> = [
            ("layers/terrain/deep/10-3-4".to_string(), "x".to_string()),
            ("layers/slope/deep/10-1-2".into(), "y".into()),
            ("layers/terrain/hi/6-1-2".into(), "z".into()),
            ("layers/terrain/root/0-0-0".into(), "r".into()),
        ]
        .into();
        let steps = tiles_of(crate::agent::seam::for_tests(), &k);
        let plan = crate::agent::seam::for_tests();
        let e = empty_of(&outputs_of(plan, &steps, &m));
        assert_eq!(e["terrain-deep"], [0, 2], "10/1/2 and 10/5/6 made no pack");
        assert_eq!(e.len(), 1, "slope-deep's, terrain-hi's and the root's are named: {e:?}");
        let mut no_root = m.clone();
        no_root.remove("layers/terrain/root/0-0-0");
        assert_eq!(empty_of(&outputs_of(plan, &steps, &no_root))["terrain-root"], [0], "the root's told");
        // (One of a tile's files made is something to publish.)
        let outs: BTreeMap<String, Vec<Option<Outputs>>> =
            [("pack".to_string(), vec![Some(vec![(1, None), (2, Some(20))]), Some(vec![(3, None)]), None])].into();
        assert_eq!(empty_of(&outs)["pack"], [1], "one made: not empty; none: empty; not told: neither");
    }

    #[test]
    fn a_drops_record_is_no_tile_built() {
        let none = |s: &str, t: &str| super::super::steps::none_key(s, t).unwrap();
        let mut k = Keys::default();
        k.record("terrain-hi", &[("6/1/2".into(), none("terrain-hi", "6/1/2")), ("6/21/18".into(), "k".into())]);
        k.record("terrain-deep", &[("10/1/2".into(), none("terrain-deep", "10/1/2"))]);
        let steps = tiles_of(crate::agent::seam::for_tests(), &k);
        assert_eq!(steps["terrain-hi"], ["6/21/18"], "the drop's left out: {steps:?}");
        assert!(!steps.contains_key("terrain-deep"), "a deep drop too");
        let e = empty_of(&outputs_of(crate::agent::seam::for_tests(), &steps, &BTreeMap::new()));
        assert_eq!(e["terrain-hi"], [0], "no hi tiles made: listed, nothing to publish");
    }

    /// Task #866: a tile is published only while the map names its output as built; a batch deleting
    /// its file (a drop) ends it, though an earlier map named it.
    #[test]
    fn published_only_while_the_latest_catalogue_names_it() {
        use super::super::cataloguesview::CataloguesView;
        let file = |n: &str| format!("{n}.aaaa.pack");
        let f = |n: &str| serde_json::json!({"file": file(n), "size": 1, "fmt": 1});
        let (deep, fine, hi) = ("layers/terrain/deep/10-1-2", "layers/terrain/fine/10-3-4", "layers/terrain/hi/6-1-2");
        let c1: store::catalogue::Catalogue = serde_json::from_value(serde_json::json!({"n": 1, "fmt": 2,
            "created": "2026-10-29T00:00:00Z",
            "layers": {"terrain": {"deep": {"10/1/2": deep}, "hi": {"6/1/2": hi}}},
            "files": {deep: f(deep), fine: f(fine), hi: f(hi)}}))
        .unwrap();
        // 2: the retired-name pack of 10/3/4 dropped (as catalogue 756 dropped Alaska's), and the
        // hi pack with its tile.
        let mut c2 = c1.clone();
        c2.n = 2;
        c2.created = "2026-10-29T01:00:00Z".into();
        c2.layers.get_mut("terrain").unwrap().hi.clear();
        c2.files.remove(fine);
        c2.files.remove(hi);
        let d = tempfile::tempdir().unwrap();
        let here = Arc::new(super::super::publish::Here::default());
        let mut w =
            super::super::publish::Writer::new(crate::agent::seam::for_tests(), d.path().join("maplog"), here.clone());
        w.publish(c1, false, std::time::SystemTime::now());
        let cv = CataloguesView::new(crate::agent::seam::for_tests(), here.feed.clone(), None);
        assert!(cv.files().is_none(), "nothing read yet");
        cv.refresh();
        let steps: BTreeMap<String, Vec<String>> = [
            ("terrain-deep".to_string(), vec!["10/1/2".to_string(), "10/3/4".into(), "10/5/6".into()]),
            ("terrain-hi".into(), vec!["6/1/2".into()]),
            ("pack".into(), vec!["6/1/2".into()]),
            ("bldprep".into(), vec!["6/1/2".into()]),
        ]
        .into();
        let plan = crate::agent::seam::for_tests();
        let m: BTreeMap<String, String> = [deep, fine, hi].iter().map(|n| (n.to_string(), file(n))).collect();
        let outs = outputs_of(plan, &steps, &m);
        assert!(!outs.contains_key("bldprep"), "a work step's files aren't told");
        let (n, files) = cv.files().unwrap();
        assert_eq!(n, 1);
        let p = published_of(&outs, |nh| files.get(&nh).copied());
        assert_eq!(p["terrain-deep"], [0, 1], "10/5/6 never named");
        assert_eq!(p["terrain-hi"], [0]);
        assert_eq!(p["pack"], Vec::<usize>::new(), "told, its files not on the map");
        // Built again since: 10/1/2's pack made anew, its new file not on the map yet.
        let mut again = m.clone();
        again.insert(deep.into(), format!("{deep}.bbbb.pack"));
        let p = published_of(&outputs_of(plan, &steps, &again), |nh| files.get(&nh).copied());
        assert_eq!(p["terrain-deep"], [1], "built again: still to publish");
        w.publish(c2, false, std::time::SystemTime::now());
        cv.refresh();
        let (n, files) = cv.files().unwrap();
        assert_eq!(n, 2);
        let p = published_of(&outs, |nh| files.get(&nh).copied());
        assert_eq!(p["terrain-deep"], [0], "the dropped pack's tile is published no more");
        assert_eq!(p["terrain-hi"], Vec::<usize>::new(), "told, none published");
    }

    /// A tile is published as built: the map names one of its outputs, and has each with the file
    /// the build has (one the build dropped gone from the map too).
    #[test]
    fn published_as_built() {
        let outs: BTreeMap<String, Vec<Option<Outputs>>> = [(
            "pack".to_string(),
            vec![
                Some(vec![(1, Some(10)), (2, Some(20)), (3, None)]),
                Some(vec![(4, Some(40)), (5, Some(50))]),
                Some(vec![(6, None)]),
                Some(vec![(7, Some(70)), (8, None)]),
                None,
            ],
        )]
        .into();
        // (The map: 1, 2 as built, 3 not there; 4 as built, 5 an older file; 6 not there; 7 as
        // built and 8, dropped by the build, still there.)
        let map: BTreeMap<u64, u64> = [(1, 10), (2, 20), (4, 40), (5, 49), (7, 70), (8, 80)].into();
        let p = published_of(&outs, |n| map.get(&n).copied());
        assert_eq!(p["pack"], [0], "1: an older file; 2: none on the map; 3: a drop to publish; 4: not told");
    }

    /// Task #1602 review: every step of the table that publishes nothing, recorded or not (a no-map
    /// step with no tile recorded, or only drops', had its ends drawn as completed).
    #[test]
    fn no_map_is_the_tables_steps_that_publish_nothing() {
        let plan = crate::agent::seam::for_tests();
        let n = no_map_of(plan);
        for s in ["bldprep", "lake-depth", "peaks", "pois", "pyramids-fill"] {
            assert!(n.iter().any(|x| x == s), "{s}: {n:?}");
        }
        for s in ["pack", "lo", "terrain-root", "terrain-deep", "unit", "bldtiles"] {
            assert!(!n.iter().any(|x| x == s), "{s} publishes: {n:?}");
        }
        assert_eq!(n.len(), plan.step_names().iter().filter(|s| !plan.publishes(s)).count());
        // (The keys record none of them, the view says them all the same.)
        let d = tempfile::tempdir().unwrap();
        let v = BuiltView::new(plan, &store::nasfs::NasRoot::local_for_test(d.path()), None);
        v.refresh();
        assert_eq!(v.ask()["no_map"], serde_json::json!(n));
    }

    /// Task #1602 review: the records read are as saved, not as read: a job ended after their save
    /// isn't in them.
    #[test]
    fn saved_is_the_records_own_time() {
        assert_eq!(saved_of(1_000, 2_000), 1_000, "the records' own");
        assert_eq!(saved_of(0, 2_000), 2_000, "not kept: when read");
        let d = tempfile::tempdir().unwrap();
        let nas = store::nasfs::NasRoot::local_for_test(d.path());
        let mut r = crate::pool::records::Records { epoch: 1, ..Default::default() };
        r.save(&nas, &|_| Ok(())).unwrap();
        assert!(r.at > 0);
        let b = crate::pool::records::Brief::now(&nas).unwrap();
        assert_eq!(b.at, r.at, "the brief keeps its records' save time");
        let v = BuiltView::new(crate::agent::seam::for_tests(), &nas, None);
        v.refresh();
        assert_eq!(v.ask()["saved"].as_u64(), Some(r.at));
    }
}
