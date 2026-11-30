//! The inputs folders and the checking gate (docs/inputs.md §3, §4). Every input the map is built from
//! has a folder on the NAS, its inputs folder (`inputs/<unit>/`), where the owner adds it in its shape.
//! A change is checked before it's taken in: the `inputs` step (crate::inputs::gate), one target per
//! gate unit, a job like any other (it hands off; the lead merges). A change with an unaccepted
//! finding is held, and the last accepted version stays in use. The build reads only the accepted
//! version: checked copies, content-named under `sources/inputs/<unit>/`, listed by an index whose
//! content name is the unit's version, named in the records as `sources/inputs/<unit>/@index` (`open`, the one
//! accessor: §7.1).
//!
//! The parts: the units and their checks (`Checks`; the test unit's, crate::inputs::gatetest); the
//! inputs folders' listing (`list`, `settle`), which the agent makes every two minutes off its loop
//! (crate::inputs::watch); the check job (crate::inputs::gate); the acceptances (`accept`,
//! `unaccept`); the status's entries (crate::inputs::view); the credits from the inputs'
//! descriptions (crate::inputs::credits).
//!
//! On the gate (docs/inputs.md §4.10): the languages (#136, crate::inputs::languages), the
//! translations and the descriptions (#137), the regions (#135), the timetable feeds (#140,
//! crate::inputs::feeds) and the static timetables (#141, crate::inputs::gtfs), the heritage
//! registers and the owner's matches (#138, crate::inputs::heritage,
//! crate::inputs::heritage_matches), the elevation datasets (crate::inputs::elevation), the source
//! declarations (crate::inputs::sources), the source extents (#1346, crate::inputs::extents), and
//! the test unit `_gate-test` while `state/inputs/gate-test` exists (`TEST_FLAG`).

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub mod credits;
pub mod descriptions;
pub mod elevation;
pub mod estimate;
pub mod extents;
pub mod feeds;
pub mod gate;
pub mod gatetest;
pub mod gtfs;
pub mod heritage;
pub mod heritage_matches;
pub mod languages;
pub mod lint;
pub mod pace;
pub mod regions;
pub mod served;
pub mod sources;
pub mod translations;
pub mod view;
pub mod watch;

/// What each module here is as code (build.rs, build/checks_code.rs): its name and the digest of its
/// tokens as the app compiles them, children and compiled-in files with it; comments, layout and
/// test code left out.
const CODE: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/checks_code.rs"));

/// The code digest of the module `module_path!()` names, or one inside it: a unit's checks
/// (`Checks::code`), or the gate's own (`gate`). Every module `mod.rs` declares has one, by build.rs.
pub fn code_of(module_path: &str) -> &'static str {
    let name = module_path.strip_prefix(concat!(module_path!(), "::")).and_then(|m| m.split("::").next());
    CODE.iter()
        .find(|(n, _)| Some(*n) == name)
        .map(|(_, d)| *d)
        .unwrap_or_else(|| panic!("{module_path} isn't a module of {}", module_path!()))
}

/// The gate units: every inputs folder (the test unit aside).
pub const UNITS: [&str; 11] = [
    languages::UNIT,
    translations::UNIT,
    descriptions::UNIT,
    regions::UNIT,
    feeds::UNIT,
    gtfs::UNIT,
    heritage::UNIT,
    heritage_matches::UNIT,
    elevation::UNIT,
    sources::UNIT,
    extents::UNIT,
];

/// The test unit (docs/inputs.md §4.10): not real data; on the gate while `TEST_FLAG` exists.
pub const TEST_UNIT: &str = "_gate-test";

/// A nested test unit, its name with a `/` as the spec's `timetables/gtfs` has: its checks are the
/// test unit's; never on the gate, the tests' alone.
pub const TEST_NESTED: &str = "_gate-nest/inner";

/// The control that puts the test unit on the gate (`scenic inputs test on|off`).
pub const TEST_FLAG: &str = "state/inputs/gate-test";

/// Where the owner's acceptances are kept, a folder per unit, a file per finding id.
pub const ACCEPTED: &str = "state/inputs/accepted";

/// A file is taken only once its size and time have held this long (seconds): one being written
/// isn't checked half-written.
pub const QUIET_S: u64 = 10;

/// Whether `unit` is a test unit (shown only while it's on the gate).
pub fn is_test(unit: &str) -> bool {
    unit == TEST_UNIT || unit == TEST_NESTED
}

/// The units on the gate now: `UNITS`, and the test unit while its flag is there.
pub fn units(root: &store::nasfs::NasRoot) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = UNITS.to_vec();
    if root.join(TEST_FLAG).exists() {
        v.push(TEST_UNIT);
    }
    v
}

/// The regions' checks as a file's own checks and the listing read them (the check job's are
/// `Checks::prepared`'s, with the pass's outlines).
static REGIONS: std::sync::LazyLock<regions::Regions> = std::sync::LazyLock::new(regions::Regions::default);

/// The registers' checks as a file's own checks read them (the check job's are
/// `Checks::prepared`'s, with the accepted version's counts and the pass's outlines).
static HERITAGE: std::sync::LazyLock<heritage::Heritage> = std::sync::LazyLock::new(heritage::Heritage::default);
static MATCHES: std::sync::LazyLock<heritage_matches::Matches> =
    std::sync::LazyLock::new(heritage_matches::Matches::default);
static ELEVATION: std::sync::LazyLock<elevation::Elevation> = std::sync::LazyLock::new(elevation::Elevation::default);
static SOURCES: std::sync::LazyLock<sources::SourcesCheck> = std::sync::LazyLock::new(sources::SourcesCheck::default);

/// The checks of unit `unit`; None for a unit this app doesn't know.
pub fn checks(unit: &str) -> Option<&'static dyn Checks> {
    match unit {
        TEST_UNIT => Some(&gatetest::GateTest(TEST_UNIT)),
        TEST_NESTED => Some(&gatetest::GateTest(TEST_NESTED)),
        languages::UNIT => Some(&languages::Languages { codes: None }),
        translations::UNIT => Some(&translations::Translations),
        descriptions::UNIT => Some(&descriptions::Descriptions),
        regions::UNIT => Some(&*REGIONS),
        feeds::UNIT => Some(&feeds::Feeds { catalogue_ids: None, territories: None }),
        gtfs::UNIT => Some(&gtfs::Gtfs),
        heritage::UNIT => Some(&*HERITAGE),
        heritage_matches::UNIT => Some(&*MATCHES),
        elevation::UNIT => Some(&*ELEVATION),
        sources::UNIT => Some(&*SOURCES),
        extents::UNIT => Some(&extents::Extents),
        _ => None,
    }
}

/// A unit's own records, in its folder under `sources/inputs/`: its accepted index, its held report,
/// its last listing. A `@` starts no component of an inputs folder path (`ignored`) nor of a unit's name
/// (`valid_unit`), so these are never a copy's name nor a nested unit's (`a`'s copy of `b/x.json`
/// and unit `a/b`'s index can't be confused).
pub const RECORDS: [&str; 4] = ["@index", "@held", "@listed", "@switched"];

/// A unit's name: `/`-separated components of lower-case letters, digits, `-` and `_`
/// (`timetables/gtfs`).
pub fn valid_unit(u: &str) -> bool {
    !u.is_empty()
        && u.split('/').all(|c| {
            !c.is_empty() && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        })
}

/// The records' entry naming unit `unit`'s accepted index (`sources/inputs/<unit>/@index`: a
/// content name is its logical name's, as the lead checks every entry's at merge).
pub fn logical(unit: &str) -> String {
    format!("{}/@index", store_dir(unit))
}

/// The records' entry naming unit `unit`'s report while a change is held.
pub fn held_logical(unit: &str) -> String {
    format!("{}/@held", store_dir(unit))
}

/// The records' entry recording that the build's readers read unit `unit`'s accepted version, for a
/// unit moved to declared inputs (the regions, §6.1.10; the elevation datasets, §6.8): written once,
/// by the unit's check job, naming the app it was switched on.
pub fn switched_logical(unit: &str) -> String {
    format!("{}/@switched", store_dir(unit))
}

/// The records' entry naming the files' sizes and times unit `unit`'s last check listed (`Listed`:
/// the check's own state, apart from the index, so the version's name is its contents' alone).
pub fn listed_logical(unit: &str) -> String {
    format!("{}/@listed", store_dir(unit))
}

/// The unit of one of a unit's records' logical names (`sources/inputs/<unit>/@index`, `…/@held`,
/// `…/@listed`), and which (`@index`…); the unit's name may hold `/`s.
pub fn record_of(logical: &str) -> Option<(&str, &str)> {
    let (unit, last) = logical.strip_prefix("sources/inputs/")?.rsplit_once('/')?;
    (RECORDS.contains(&last) && valid_unit(unit)).then_some((unit, last))
}

/// The unit of one of a unit's records' logical names (`record_of`).
pub fn unit_of(logical: &str) -> Option<&str> {
    record_of(logical).map(|(u, _)| u)
}

/// Unit `unit`'s inputs folder. Only the gate lists and reads it (§7.1).
fn inputs_folder(root: &store::nasfs::NasRoot, unit: &str) -> store::nasfs::NasPath {
    root.join("inputs").join(unit)
}

/// A request–fulfil unit's to-do lists (`inputs/<unit>/todo/`, the app's: never read as input),
/// under the NAS project folder `root`: what crate::namestodo writes.
pub fn todo_dir(root: &store::nasfs::NasRoot, unit: &str) -> store::nasfs::NasPath {
    inputs_folder(root, unit).join("todo")
}

/// `todo_dir` relative to the project folder.
pub fn todo_rel(unit: &str) -> String {
    format!("inputs/{unit}/todo")
}

/// The name of the NAS writer's lease of unit `unit`'s to-do folder (jobrt::budget::lease):
/// `todo-<unit>`, its `/` a `-` (`todo-timetables-gtfs`).
pub fn todo_lease(unit: &str) -> String {
    format!("todo-{}", unit.replace('/', "-"))
}

/// A unit's to-do folder (`todo_dir`) as one writer at a time writes it, on whichever Mac its job
/// runs (docs/pool.md §7.10): its lease (`todo_lease`) taken before the first write into it, and
/// checked still this writer's before each file it puts or removes (jobrt::budget::lease::Lease::ours:
/// an ask of the agent's proxy, not a NAS call), so a writer whose lease lapsed, was taken by
/// another, or that the lead can't confirm writes nothing more. A run outside an agent (no proxy:
/// jobrt::budget::lease::Leasing::for_job) takes none.
pub struct Todo {
    dir: store::nasfs::NasPath,
    lease: Option<jobrt::budget::lease::Lease>,
}

impl Todo {
    /// Unit `unit`'s to-do folder under `root`, its lease taken at `at` (waiting while another
    /// holds it), then the folder made.
    pub fn open(root: &store::nasfs::NasRoot, unit: &str, at: Option<&jobrt::budget::lease::Leasing>) -> Result<Todo> {
        let lease = at.map(|at| jobrt::budget::lease::Lease::take(at, &todo_lease(unit))).transpose()?;
        let t = Todo { dir: todo_dir(root, unit), lease };
        t.ours()?;
        t.dir.create_dir_all()?;
        Ok(t)
    }

    /// The folder (to list it: once, never a probe a file).
    pub fn dir(&self) -> &store::nasfs::NasPath {
        &self.dir
    }

    /// Its lease, when it holds one, still its own.
    fn ours(&self) -> Result<()> {
        match &self.lease {
            Some(l) => l.ours().with_context(|| format!("{}: not written", self.dir.display())),
            None => Ok(()),
        }
    }

    /// File `name` of the folder written whole, its lease checked first.
    pub fn put(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.ours()?;
        self.dir.join(name).write_whole(bytes)
    }

    /// File `name` of the folder removed, its lease checked first: gone already is no error, and
    /// one another SMB session holds open (a Mac that left the network with it open) is renamed
    /// aside or left, said on stderr, never the run's failure (store::whole::remove_or_aside).
    pub fn remove(&self, name: &str) -> Result<()> {
        self.ours()?;
        let p = self.dir.join(name);
        p.remove_or_aside().with_context(|| format!("remove {}", p.display()))
    }
}

/// Where the checked copies of unit `unit` are kept (content-named, never edited).
pub fn store_dir(unit: &str) -> String {
    format!("sources/inputs/{unit}")
}

// ---- Findings ----------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// The file can't be used: never accepted, the file is fixed or removed.
    Error,
    /// Usable, but likely a mistake: held until the owner accepts it.
    Warning,
}

/// What a check says about a candidate (§4.4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// `<check>.<hash16>`: a hash of the check's name, what it's about by identity and what was
    /// found (`Finding::new`), never of a whole file's bytes. (A dot, not a colon: the id names the
    /// acceptance's file on the share.)
    pub id: String,
    pub level: Level,
    /// The files it's about (inputs-folder paths).
    pub files: Vec<String>,
    /// In plain words.
    pub message: String,
    /// Where it is, when that's a place (longitude, latitude).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f64; 2]>,
    /// The lines it flags (line number from 1, the line), for a finding about lines of a file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<(usize, String)>,
}

impl Finding {
    /// A finding of check `check` (a short name: `gt-line`), about `about` (identities: a file's
    /// path, a region's id), having found `found` (what makes it this finding: the flagged lines'
    /// content, the counts and the versions compared, a place rounded to 100 m).
    pub fn new(
        check: &str,
        level: Level,
        about: &[&str],
        found: &[&str],
        files: Vec<String>,
        message: String,
    ) -> Finding {
        let mut parts = vec![check];
        parts.extend(about);
        parts.push("--");
        parts.extend(found);
        Finding {
            id: format!("{check}.{}", store::naming::hash16(parts.join("\n").as_bytes())),
            level,
            files,
            message,
            at: None,
            lines: Vec::new(),
        }
    }

    /// The check it's of (its id's first part).
    pub fn check(&self) -> &str {
        self.id.split('.').next().unwrap_or("")
    }

    /// Whether it holds what it's about, given the acceptances: errors always, warnings unless
    /// accepted.
    pub fn holds(&self, accepted: &BTreeSet<String>) -> bool {
        self.level == Level::Error || !accepted.contains(&self.id)
    }
}

/// A finding id: `<check>.<16 hex>`, the check's name lower-case letters, digits and dashes.
pub fn valid_id(id: &str) -> bool {
    let Some((c, h)) = id.split_once('.') else { return false };
    !c.is_empty()
        && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && h.len() == 16
        && h.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

// ---- A unit's checks ---------------------------------------------------------------------------

/// What one file's shape check says (`Checks::file`).
#[derive(Clone, Debug, Default)]
pub struct FileCheck {
    pub findings: Vec<Finding>,
    /// Facts read from the content (an entry count, a box), kept in the index.
    pub facts: serde_json::Map<String, serde_json::Value>,
    /// The digest of what in it affects builds (§4.6, `keyed`); None: all of its bytes.
    pub keyed: Option<String>,
    /// The other files it names (a recipe's shape file): held with it when they're held.
    pub refers: Vec<String>,
}

/// A version of a unit's files to check whole: their inputs-folder paths, and their bytes read when a
/// check asks (`read`).
pub struct Version<'a> {
    pub paths: BTreeSet<String>,
    pub read: &'a dyn Fn(&str) -> Result<std::sync::Arc<Vec<u8>>>,
}

/// A gate unit's checks (§4.3, §6): its shape, file by file, and its own checks over a version.
pub trait Checks: Sync {
    fn unit(&self) -> &'static str;
    /// What its checks are: its module's code digest (`code_of(module_path!())`), so any change to
    /// what its module compiles to checks the unit again (in the key, `check_key`) and derives what's
    /// derived again (`Listed::derived_by`).
    fn code(&self) -> &'static str;
    /// Whether its inputs folder's subfolders are part of it (translations, descriptions); otherwise a
    /// folder there (but `todo/` and `how/`) isn't its shape.
    fn recursive(&self) -> bool {
        false
    }
    /// The shape checks of one new or changed file.
    fn file(&self, path: &str, bytes: &[u8]) -> FileCheck;
    /// The rules run on one new or changed file by a program of their own (the translations'
    /// check.py): an error when it can't be run, which fails the check job rather than take the
    /// file unchecked.
    fn lint(&self, _path: &str, _bytes: &[u8]) -> Result<Vec<Finding>> {
        Ok(Vec::new())
    }
    /// The inputs folder's old place at the NAS's root, for an input moved under `inputs/` (#137): a
    /// file there is an error finding saying where to move it, once the inputs folder exists.
    fn old_folder(&self) -> Option<&'static str> {
        None
    }
    /// What a removal says: the file as accepted (its entry in the index).
    fn removed(&self, _path: &str, _was: &FileEntry) -> Vec<Finding> {
        Vec::new()
    }
    /// The unit's own checks over a whole version (the candidate, or the next version: §4.3).
    fn whole(&self, _v: &Version) -> Result<Vec<Finding>> {
        Ok(Vec::new())
    }
    /// The files held together with `path` (a register's `.geojson` with its `.toml`), of `all`.
    fn partners(&self, _path: &str, _all: &BTreeSet<String>) -> Vec<String> {
        Vec::new()
    }
    /// Whether it takes a file of its inputs folder at all (the regions take their region files, shapes
    /// and special files alone): a file it doesn't take is ignored, neither listed nor read.
    fn takes(&self, _path: &str) -> bool {
        true
    }
    /// Whether it takes a file whose name every inputs folder passes over (`ignored`): the regions'
    /// special files, `_*.toml` (§6.1.2).
    fn takes_ignored(&self, _name: &str) -> bool {
        false
    }
    /// Whether a finding of `whole` about a file that didn't change holds it too (kept as accepted
    /// and shown as held): the regions' pins, which a new pass makes wrong without any file
    /// changing (docs/inputs.md §6.1.5). `whole` then runs on every check, changes or none.
    fn holds_unchanged(&self) -> bool {
        false
    }
    /// What the check needs made before it can take the files it holds for it (the regions'
    /// extract's ids, `r<id>` and `w<id>`), as the last `whole` found: in the held report.
    fn needs(&self) -> Vec<String> {
        Vec::new()
    }
    /// What's derived from the next version whole (§4.3, after step 5): facts for its files (set
    /// over the file check's, with the `keyed` digest when given), and files to store with them
    /// (content name → bytes: the regions' stored geometry). `keep`: the files whose accepted entry
    /// stays as it is (held), given nothing.
    fn derive(&self, _v: &Version, _keep: &BTreeSet<String>) -> Result<Derived> {
        Ok(Derived::default())
    }
    /// What `derive` reads beyond the files (the elevation datasets': the accepted regions, which
    /// cut their coverage), recorded in the index (`Index::derived_from`): when it differs from the
    /// accepted version's, what's derived is made again, no file changed. None: nothing.
    fn derived_from(&self) -> Option<String> {
        None
    }
    /// Told the accepted version before a check: what its checks read from files still as they
    /// were may be taken from it rather than read again (the elevation datasets' measurements).
    fn seed(&self, _accepted: &Index) {}
    /// Told what the last check kept for the next (`Listed::memo`, its own `memo`), before a check:
    /// what of it the check's inputs still match it takes rather than work out again (the regions'
    /// outcomes: crate::inputs::regions's `Recorded`).
    fn recall(&self, _memo: &serde_json::Value) {}
    /// What this check keeps for the next (`Listed::memo`): None, nothing.
    fn memo(&self) -> Option<serde_json::Value> {
        None
    }
    /// Its work kept as pieces in scratch folder `scratch` from now on (task #897; the regions'
    /// resolutions): a check resumed after a pause takes what its last kept.
    fn keep_in(&self, _scratch: &std::path::Path) {}
    /// The check's outcome saved: what it kept deleted.
    fn kept_done(&self) {}
    /// Why the check can't run now (the regions' while the current pass has no outline set yet):
    /// the job then changes nothing, and runs again when its key does. None: ready.
    fn not_ready(&self) -> Option<String> {
        None
    }
    /// The bytes to record as the unit's `@switched` (`switched_logical`), when its readers are to
    /// switch to accepted version `index` now (the regions': the migration's proof says the same of
    /// exactly that index; the elevation datasets': at once); None otherwise. Asked only while the records have none.
    fn switch(&self, _root: &store::nasfs::NasRoot, _index: &str) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
    /// What else its checks read, beyond the unit's own files, acceptances and state (the content
    /// names of the records' entries it reads, the pass's outlines; the declarations it reads of the
    /// accepted sources under `root`): in the check's key. An error when what it reads can't be
    /// read now: the check isn't planned, and waits.
    fn context(&self, _root: &store::nasfs::NasRoot, _manifest: &BTreeMap<String, String>) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    /// The checks the check job runs, given what they read from the records `manifest` names (the
    /// languages' the pass's outlines' codes); None: these as they are.
    fn prepared(
        &self,
        _root: &store::nasfs::NasRoot,
        _manifest: &BTreeMap<String, String>,
    ) -> Result<Option<Box<dyn Checks>>> {
        Ok(None)
    }
}

/// What `Checks::derive` gives.
#[derive(Clone, Debug, Default)]
pub struct Derived {
    /// By inputs-folder path: facts set over the file check's, and the `keyed` digest (None: as it was).
    pub facts: BTreeMap<String, (serde_json::Map<String, serde_json::Value>, Option<String>)>,
    /// Files stored with the version, by their content names (under `sources/inputs/<unit>/`).
    pub store: BTreeMap<String, std::sync::Arc<Vec<u8>>>,
}

// ---- The accepted version ----------------------------------------------------------------------

/// An accepted file, in the index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Its checked copy's content name (`sources/inputs/<unit>/<path>.<hash16>.<ext>`).
    pub file: String,
    pub size: u64,
    /// The digest of what in it affects builds (§4.6).
    pub keyed: String,
    /// Facts read from its content at check time.
    #[serde(default)]
    pub facts: serde_json::Map<String, serde_json::Value>,
}

impl FileEntry {
    /// The files stored with it: its copy, and those its facts name anywhere in them (a content
    /// name under `sources/inputs/`: a region's stored geometry, at the top or nested, as an
    /// elevation dataset's `measured.outline.geometry` names the regions' it was cut by), which GC
    /// keeps while it's kept.
    pub fn stored(&self) -> Vec<&str> {
        fn walk<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a str>) {
            match v {
                serde_json::Value::String(s)
                    if s.starts_with("sources/inputs/") && store::naming::parse_content_name(s).is_some() =>
                {
                    out.push(s)
                }
                serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
                serde_json::Value::Object(o) => o.values().for_each(|v| walk(v, out)),
                _ => {}
            }
        }
        let mut out = vec![self.file.as_str()];
        self.facts.values().for_each(|v| walk(v, &mut out));
        out
    }
}

/// A unit's accepted version (§4.6): `sources/inputs/<unit>/index.<hash16>.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    pub fmt: u32,
    pub unit: String,
    /// By inputs-folder path.
    pub files: BTreeMap<String, FileEntry>,
    /// The warnings it was taken with, by id, each with the files it's about: kept while those
    /// files are in the version unchanged (an acceptance of none of them is stale).
    #[serde(default)]
    pub accepted: BTreeMap<String, Vec<String>>,
    /// What was derived from beyond its files (`Checks::derived_from`); None: nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<String>,
}

/// The check's own state (`sources/inputs/<unit>/@listed.<hash16>.json`, `listed_logical`): the
/// sizes and times of a unit's files as its last check listed them, what the next check compares a
/// listing with, reading only the files that differ (a held change's file keeps the time of the
/// version accepted, so it's read again; a file only touched takes its new time, so it isn't); and
/// the index the last change of version replaced, which GC keeps, with its files, while this state
/// is recent (gc::inputs_kept), so a version replaced stays restorable; and what the check keeps for
/// the next (`memo`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Listed {
    pub fmt: u32,
    pub unit: String,
    pub listed: BTreeMap<String, (u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<String>,
    /// When the last full check (every file hashed) ran (seconds since the epoch): the lead runs
    /// one daily from it, whichever Mac led then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_at: Option<u64>,
    /// What the last check kept for the next (`Checks::memo`): the regions' outcomes, by what each
    /// was resolved from, so a check finding the same inputs resolves nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memo: Option<serde_json::Value>,
    /// The code (`Checks::code`) what's derived in the accepted version was derived by: another
    /// derives it again (§4.3, step 5). None: none named (a state from before, derived again).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_by: Option<String>,
}

/// A unit's check's state, as the records name it (empty before its first check).
pub fn read_listed(root: &store::nasfs::NasRoot, manifest: &BTreeMap<String, String>, unit: &str) -> Result<Listed> {
    let Some(name) = manifest.get(&listed_logical(unit)) else {
        return Ok(Listed { fmt: 1, unit: unit.into(), ..Default::default() });
    };
    read_listed_file(root, name)
}

/// A check's state, by its content name.
pub fn read_listed_file(root: &store::nasfs::NasRoot, name: &str) -> Result<Listed> {
    let b = root.join(name).read().with_context(|| format!("read {name}"))?;
    serde_json::from_slice::<Listed>(&b).with_context(|| format!("parse {name}"))
}

/// A unit's name as one component of a file name (`timetables/gtfs` → `timetables+gtfs`: `+` is in
/// no unit's name).
pub fn flat(unit: &str) -> String {
    unit.replace('/', "+")
}

/// The report of a check that held something (`inputs-held/<unit>`): `sources/inputs/<unit>/
/// held.<hash16>.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub fmt: u32,
    pub unit: String,
    /// The changes held (inputs-folder paths: a held new file is absent from the version, a held edit
    /// or removal keeps the file as accepted).
    pub held: Vec<String>,
    /// The findings that hold them.
    pub findings: Vec<Finding>,
    /// Why every change was held together, when the next version checked whole raised a finding
    /// (§4.3, step 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub together: Option<String>,
    /// Every finding id the check raised, accepted or not (for the acceptances no candidate raises
    /// any more).
    #[serde(default)]
    pub raised: Vec<String>,
    /// What the check needs made first (`Checks::needs`: the regions' extract's ids), which the
    /// lead plans.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

/// A unit's accepted version as a step reads it: the files by their inputs-folder paths.
#[derive(Clone, Debug)]
pub struct Accepted {
    root: store::nasfs::NasRoot,
    /// The index's content name: the unit's version.
    pub version: String,
    pub index: Index,
}

impl Accepted {
    /// The root it was read under (where the other units' content names are).
    pub fn root(&self) -> &store::nasfs::NasRoot {
        &self.root
    }

    /// The checked copy of inputs-folder path `path`.
    pub fn path(&self, path: &str) -> Option<store::nasfs::NasPath> {
        self.index.files.get(path).map(|f| self.root.join(&f.file))
    }

    /// Every accepted file: (inputs-folder path, its checked copy).
    pub fn files(&self) -> impl Iterator<Item = (&String, store::nasfs::NasPath)> + '_ {
        self.index.files.iter().map(|(p, f)| (p, self.root.join(&f.file)))
    }

    /// The bytes of inputs-folder path `path` (`read_content`).
    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let f = self
            .index
            .files
            .get(path)
            .with_context(|| format!("{path} isn't in {}'s accepted version", self.index.unit))?;
        read_content(&self.root, &f.file)
    }
}

/// The bytes of content-named file `name` under `root` (an index, a report, an accepted file, a
/// region's stored geometry). In a job (its agent's cache named: buildstore::localread::Local::from_env)
/// they're read from this Mac's whole local copy, kept across jobs (#1508: every terrain-deep,
/// terrain-hi and slope-deep job read the same declared datasets' index and outlines from the NAS
/// first, ~11 s of a 16-17 s stage), copied first when it isn't here and the disk has room past the
/// owner's room target, and freed, the least recently used first, by room-making
/// (agentcore::agent::room) as any whole copy; elsewhere (the agent, a test, a run by hand), or
/// with no room, the NAS's file. A content name is the BLAKE3 hash of its bytes
/// (store::naming): a copy whose bytes aren't is never read (deleted, the NAS's read), so a stale or
/// damaged copy can't be.
pub fn read_content(root: &store::nasfs::NasRoot, name: &str) -> Result<Vec<u8>> {
    let hash = store::naming::parse_content_name(name).map(|c| c.hash16);
    let local = hash.and_then(|_| buildstore::localread::Local::from_env(root));
    read_content_in(local.as_ref(), root, name)
}

/// `read_content` through `local` (None: the NAS's file).
fn read_content_in(
    local: Option<&buildstore::localread::Local>,
    root: &store::nasfs::NasRoot,
    name: &str,
) -> Result<Vec<u8>> {
    let p = root.join(name);
    let hash = store::naming::parse_content_name(name).map(|c| c.hash16);
    if let (Some(local), Some(hash)) = (local, hash) {
        if let store::nasfs::Place::Local(l) = local.path(&p) {
            match std::fs::read(&l) {
                Ok(b) if store::naming::hash16(&b) == hash => return Ok(b),
                Ok(_) => {
                    store::cachefile::release(&l);
                    store::cachefile::try_remove(&l);
                    eprintln!("{name}: the copy here isn't its content's: deleted, read from the NAS");
                }
                Err(e) => eprintln!("{name}: the copy here can't be read ({e}): read from the NAS"),
            }
        }
    }
    p.read().with_context(|| format!("read {name}"))
}

/// Unit `unit`'s accepted files, as the records `manifest` a step planned with name them: the one
/// way a step reads an input (docs/inputs.md §4.6, §7.1). None before any version is accepted.
pub fn open(root: &store::nasfs::NasRoot, manifest: &BTreeMap<String, String>, unit: &str) -> Result<Option<Accepted>> {
    let Some(version) = manifest.get(&logical(unit)) else { return Ok(None) };
    let index = read_index(root, version)?;
    anyhow::ensure!(index.unit == unit, "{version} is {}'s index, not {unit}'s", index.unit);
    Ok(Some(Accepted { root: root.clone(), version: version.clone(), index }))
}

/// An index, by its content name (`read_content`).
pub fn read_index(root: &store::nasfs::NasRoot, name: &str) -> Result<Index> {
    serde_json::from_slice(&read_content(root, name)?).with_context(|| format!("parse {name}"))
}

/// A held report, by its content name (`read_content`).
pub fn read_report(root: &store::nasfs::NasRoot, name: &str) -> Result<Report> {
    serde_json::from_slice(&read_content(root, name)?).with_context(|| format!("parse {name}"))
}

/// The content name an inputs folder file's checked copy takes: its path up to its file name's first dot
/// (the logical name, which has none), the hash, and the rest of the name (the extension; `bin`
/// for a name without a dot). None when the path can't be a content name (a backslash in it).
pub fn copy_name(unit: &str, path: &str, hash16: &str) -> Option<String> {
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    let (stem, ext) = name.split_once('.').unwrap_or((name, "bin"));
    let logical = if dir.is_empty() {
        format!("{}/{stem}", store_dir(unit))
    } else {
        format!("{}/{dir}/{stem}", store_dir(unit))
    };
    let n = format!("{logical}.{hash16}.{ext}");
    store::naming::parse_content_name(&n).is_some_and(|c| c.logical == logical).then_some(n)
}

/// The hash in a content name.
pub fn hash_of(content: &str) -> Option<&str> {
    store::naming::parse_content_name(content).map(|c| c.hash16)
}

// ---- Listing an inputs folder ------------------------------------------------------------------------

/// An inputs folder as listed: each file's size and time (seconds), by path, and what isn't its shape's
/// (a folder in a unit without them).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub files: BTreeMap<String, (u64, u64)>,
    #[serde(default)]
    pub strays: Vec<String>,
    /// Files in the inputs folder's old place (`Checks::old_folder`), by their paths from the NAS's
    /// root: each an error finding saying where to move it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub misplaced: Vec<String>,
}

/// Whether a name in an inputs folder is passed over: the Mac's and the NAS's own files (`.DS_Store`,
/// `@eaDir`, `#recycle`) and the owner's drafts (`_draft.toml`).
pub fn ignored(name: &str) -> bool {
    name.starts_with(['.', '@', '#', '_'])
}

/// Unit `unit`'s inputs folder listed now (`todo/` and `how/` aside, the names `ignored` and links): an empty
/// listing when there's no inputs folder yet, an error when it can't be listed now.
pub fn list(root: &store::nasfs::NasRoot, unit: &str, recursive: bool) -> Result<Listing> {
    let top = inputs_folder(root, unit);
    let mut l = Listing::default();
    match top.metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(l),
        Err(e) => return Err(e).with_context(|| format!("list {}", top.display())),
        Ok(_) => {}
    }
    let mut stack = vec![(top.clone(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        for e in dir.read_dir().with_context(|| format!("list {}", dir.display()))? {
            // (Its NAS metadata work, for the step's weight: buildstore::costin::meta, task #451.)
            buildstore::costin::meta(1, 0, 0);
            let name = e.name.clone();
            if ignored(&name) && !checks(unit).is_some_and(|c| c.takes_ignored(&name)) {
                continue;
            }
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            buildstore::costin::meta(0, 1, 0);
            let md = e.symlink_metadata().with_context(|| format!("stat {}", e.path.display()))?;
            // (A link is neither listed nor followed: task #1004.)
            if md.file_type().is_symlink() {
                continue;
            }
            if !md.is_dir() && checks(unit).is_some_and(|c| !c.takes(&path)) {
                continue;
            }
            if md.is_dir() {
                if rel.is_empty() && (name == "todo" || name == "how") {
                    continue;
                }
                if recursive {
                    stack.push((e.path, path));
                } else {
                    l.strays.push(format!("{path}/"));
                }
                continue;
            }
            let t = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            l.files.insert(path, (md.len(), t));
        }
    }
    l.strays.sort();
    // (The inputs folder's old place, once the inputs folder is there: anything in it, at any depth, was
    // meant for the inputs folder, and is never passed over quietly.)
    if let Some(old) = checks(unit).and_then(|c| c.old_folder()) {
        let mut stack = vec![(root.join(old), old.to_string())];
        while let Some((dir, rel)) = stack.pop() {
            let rd = match dir.read_dir() {
                Ok(rd) => rd,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e).with_context(|| format!("list {}", dir.display())),
            };
            for e in rd {
                buildstore::costin::meta(1, 0, 0);
                let name = e.name.clone();
                if ignored(&name) {
                    continue;
                }
                let path = format!("{rel}/{name}");
                if e.file_type().with_context(|| format!("stat {}", e.path.display()))?.is_dir() {
                    // (An older app's to-do lists, `todo/` at its top: the app's, not a drop.)
                    if !(rel == old && name == "todo") {
                        stack.push((e.path, path));
                    }
                } else {
                    l.misplaced.push(path);
                }
            }
        }
        l.misplaced.sort();
    }
    Ok(l)
}

/// What of listing `now` (made at `at`, seconds) has held still: the files not changed in the last
/// `QUIET_S`, by their time alone (a file the same in two listings a few seconds apart may still be
/// being written). One changed since is left for the next listing.
pub fn settle(now: &Listing, at: u64) -> Listing {
    let files = now.files.iter().filter(|(_, &(_, t))| t + QUIET_S <= at).map(|(p, v)| (p.clone(), *v)).collect();
    Listing { files, strays: now.strays.clone(), misplaced: now.misplaced.clone() }
}

/// What a check is given to check (`scenic-build inputs --listing`): the listing and acceptances
/// its key was made from, so the key recorded is the one of what the check used.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Planned {
    pub listing: Listing,
    pub accepted: BTreeSet<String>,
}

// ---- Acceptances -------------------------------------------------------------------------------

/// An acceptance (`state/inputs/accepted/<unit>/<id>.json`), written once (create-new) by the
/// member asking.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Acceptance {
    pub id: String,
    /// The member (its id, or "-" when it has none) and its host's name.
    pub member: String,
    pub host: String,
    /// When (seconds since the epoch), and how it was asked.
    pub at: u64,
    pub by: String,
    /// The finding's message as it was.
    pub message: String,
}

fn accepted_dir(root: &store::nasfs::NasRoot, unit: &str) -> store::nasfs::NasPath {
    root.join(ACCEPTED).join(unit)
}

/// The ids accepted for unit `unit` (its acceptances' file names): none when there are none yet,
/// an error when they can't be listed now.
pub fn acceptances(root: &store::nasfs::NasRoot, unit: &str) -> Result<BTreeSet<String>> {
    let d = accepted_dir(root, unit);
    let rd = match d.read_dir() {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e).with_context(|| format!("list {}", d.display())),
    };
    let mut out = BTreeSet::new();
    for e in rd {
        let name = e.name;
        if let Some(id) = name.strip_suffix(".json").filter(|id| valid_id(id)) {
            out.insert(id.to_string());
        }
    }
    Ok(out)
}

/// Accepts warning `f` of unit `unit` (create-new: one already there is left as it was): whether
/// it was written now. Errors can't be accepted.
pub fn accept(root: &store::nasfs::NasRoot, unit: &str, f: &Finding, member: &str, by: &str) -> Result<bool> {
    if f.level == Level::Error {
        bail!("{} is an error: errors can't be accepted; fix or remove {}", f.id, f.files.join(", "));
    }
    anyhow::ensure!(valid_id(&f.id), "{:?} isn't a finding id", f.id);
    anyhow::ensure!(valid_unit(unit), "{unit:?} isn't a unit's name");
    let d = accepted_dir(root, unit);
    d.create_dir_all().with_context(|| format!("create {}", d.display()))?;
    let a = Acceptance {
        id: f.id.clone(),
        member: member.to_string(),
        host: store::sys::host_name(),
        at: jobrt::jobs::now_s(),
        by: by.to_string(),
        message: f.message.clone(),
    };
    let body = serde_json::to_vec_pretty(&a)?;
    let p = d.join(format!("{}.json", f.id));
    match p.open_with(std::fs::File::options().write(true).create_new(true)) {
        Ok(mut file) => {
            std::io::Write::write_all(&mut file, &body).with_context(|| format!("write {}", p.display()))?;
            file.close().with_context(|| format!("close {}", p.display()))?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e).with_context(|| format!("create {}", p.display())),
    }
}

/// Removes the acceptance of `id` for unit `unit`: whether there was one.
pub fn unaccept(root: &store::nasfs::NasRoot, unit: &str, id: &str) -> Result<bool> {
    anyhow::ensure!(valid_id(id), "{id:?} isn't a finding id");
    anyhow::ensure!(valid_unit(unit), "{unit:?} isn't a unit's name");
    match accepted_dir(root, unit).join(format!("{id}.json")).remove_file() {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).context("remove the acceptance"),
    }
}

/// An acceptance's file, read.
pub fn read_acceptance(root: &store::nasfs::NasRoot, unit: &str, id: &str) -> Result<Acceptance> {
    let p = accepted_dir(root, unit).join(format!("{id}.json"));
    serde_json::from_slice(&p.read().with_context(|| format!("read {}", p.display()))?)
        .with_context(|| format!("parse {}", p.display()))
}

/// This Mac's member id as its agent keeps it (agentcore::pool::member_id), never made here: "-" when
/// it has none yet.
pub fn member_of(agent_home: &Path) -> String {
    std::fs::read_to_string(agent_home.join("member"))
        .ok()
        .and_then(|s| {
            s.lines().next().map(str::trim).filter(|id| buildstore::records::is_member_id(id)).map(str::to_string)
        })
        .unwrap_or_else(|| "-".into())
}

// ---- The check's key ---------------------------------------------------------------------------

/// The key of unit `unit`'s check (§4.3): the gate's code and its checks' (`code_of`), the listing (a
/// trigger: names, sizes, times), the acceptances and whatever else its checks read
/// (`Checks::context`). When it changes, the unit is checked again. It names only what the check
/// reads and doesn't write itself: not the unit's accepted index, its held report nor its state
/// (`@listed`), so a check that takes in a version is done once its key is recorded. An error when
/// what else its checks read can't be read now.
pub fn check_key(
    checks: &dyn Checks,
    root: &store::nasfs::NasRoot,
    listing: &Listing,
    accepted: &BTreeSet<String>,
    manifest: &BTreeMap<String, String>,
) -> Result<String> {
    let gate = code_of(concat!(module_path!(), "::gate"));
    let mut parts = vec![format!("inputs {gate}"), format!("{} {}", checks.unit(), checks.code())];
    parts.extend(listing.files.iter().map(|(p, (s, t))| format!("{p} {s} {t}")));
    parts.extend(listing.strays.iter().map(|p| format!("stray {p}")));
    parts.extend(listing.misplaced.iter().map(|p| format!("misplaced {p}")));
    parts.push(format!("accepted {}", accepted.iter().cloned().collect::<Vec<_>>().join(",")));
    parts.extend(checks.context(root, manifest)?);
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    Ok(jobrt::jobs::h(&refs))
}

/// The asks of the gate the agent takes up (`inputs-request.json` in its folder): from the menu bar,
/// the map, the build page (through the coordinator) and `scenic inputs check`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub unit: String,
    /// Finding ids to accept; `all`: every warning held now.
    #[serde(default)]
    pub accept: Vec<String>,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub unaccept: Vec<String>,
    /// List the inputs folders now (`full`: hash every file of the unit).
    #[serde(default)]
    pub check: bool,
    #[serde(default)]
    pub full: bool,
    /// Remove the unit's records (a unit off the gate: `scenic inputs test off --forget`).
    #[serde(default)]
    pub forget: bool,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub at: u64,
}

/// The asks' folder in the agent's folder: a file each, taken up in name order.
pub const ASKS: &str = "inputs-asks";

/// Leaves an ask for the agent whose folder is `home`.
pub fn ask(home: &Path, a: &Ask) -> Result<()> {
    let d = home.join(ASKS);
    std::fs::create_dir_all(&d)?;
    let name = format!("{:020}-{}-{}.json", a.at, std::process::id(), store::naming::hash16(&serde_json::to_vec(a)?));
    store::whole::write(&d.join(name), &serde_json::to_vec(a)?)
}

/// The asks waiting in `home`, taken (each removed once read; one that doesn't parse goes).
pub fn take_asks(home: &Path) -> Vec<Ask> {
    let d = home.join(ASKS);
    let Ok(rd) = std::fs::read_dir(&d) else { return Vec::new() };
    let mut names: Vec<PathBuf> =
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    names.sort();
    let mut out = Vec::new();
    for p in names {
        if let Some(a) = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Ask>(&b).ok()) {
            out.push(a);
        }
        std::fs::remove_file(&p).ok();
    }
    out
}

/// Carries out an ask's acceptances (`held`: the unit's held report, for the findings' messages and
/// `all`): what was done, in words.
pub fn apply_ask(root: &store::nasfs::NasRoot, a: &Ask, held: Option<&Report>, member: &str) -> Result<Vec<String>> {
    let mut said = Vec::new();
    let findings: Vec<&Finding> = held.map(|r| r.findings.iter().collect()).unwrap_or_default();
    let want: Vec<&Finding> = if a.all {
        findings.iter().copied().filter(|f| f.level == Level::Warning).collect()
    } else {
        a.accept
            .iter()
            .map(|id| {
                findings
                    .iter()
                    .copied()
                    .find(|f| &f.id == id)
                    .with_context(|| format!("no finding {id} of {} is held now", a.unit))
            })
            .collect::<Result<_>>()?
    };
    for f in want {
        if accept(root, &a.unit, f, member, &a.by)? {
            said.push(format!("accepted {} ({})", f.id, f.message));
        }
    }
    for id in &a.unaccept {
        if unaccept(root, &a.unit, id)? {
            said.push(format!("unaccepted {id}"));
        }
    }
    Ok(said)
}

#[cfg(test)]
mod tests;
