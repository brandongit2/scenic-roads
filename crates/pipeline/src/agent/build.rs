//! What the lead builds for the regions (docs/steps.md §12; docs/building.md §2, Order): per z3 pack,
//! the terrain and then the slope of its z6 tiles near the coverage; base(U) for every z6 tile whose
//! extract meets the coverage, a region at a time; pack(T) for the z6 tiles near changed z6 tiles, the
//! lo packs above them, as soon as those z6 tiles are built; then a catalogue, at most one a minute (`plan`).
//!
//! Each job's key is a hash of what it reads: its step's version, the coverage near it, and the
//! content names (from the build manifest) of its inputs. A job whose key matches the one recorded
//! when it last succeeded (`state/build/jobs.json`) isn't run again; an unchanged output keeps its
//! content name, so what depends on it keeps its key too.

use super::steps::{along_add, along_add_built, readiness, ready, Ready, View, Worked};
use super::tiles::{Reader, TerrainTiles, Tile, Unread};
use agentcore::agent::jobs::Work;
use agentcore::agent::nasread;
use agentcore::agent::progress::{Checklist, Item, Line, RegionState};
use agentcore::agent::publish::{
    PublishLine, PublishRegion, Publishing, CATALOGUE_CAP_S, CATALOGUE_EVERY_S, LOW_EVERY_S, MARKS_EVERY_S,
    NAMES_TODO_EVERY_S, OVERLAYS_EVERY_S,
};
use agentcore::agent::seam::{Left, NamesTodo, PassJob, PassWork, Planned, Publish, RegionLeft};
use agentcore::pool::records::Keys;
use buildstore::coverage::coverage_tiles;
use buildstore::coverage::Coverage;
use buildstore::reads::{Manifest, Reads, Recorder};
use codecs::tile::TileId;
use inputs::dem::spacing::Fine;
use jobrt::jobs::h;
use roadcore::geo::grown_e7;
use roads::reach::{Reach, Reaches};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

// Step versions: bumping one rebuilds that step everywhere (oldest first, when idle). Terrain-hi's
// and slope's are their steps' own (terrain_pack::TERRAIN_V, slope_pack::{SLOPE_V, SLOPE_LO_V}).
/// Terrain-deep 2 (task #929): a z10 tile's band past z12 by the same rule, its mid for its z6 tile.
/// 3 (task #862): as terrain-hi's 9. 5 (task #942): its lakes and rivers keep the source's
/// heights, as terrain-hi's 10 (4 had lakes at levels a terrain-lakes step decided). 6 (task #975):
/// the sea and below 0 m too, as terrain-hi's 11.
pub const TERRAIN_DEEP_V: u32 = 6;
/// 2: elevations up to 6,053 m (`final.u16`, base packs' `elevu`; were clamped at ±3,200 m).
/// 3: heritage sites and area flags from the pass's heritage-sites job (landmarks::heritage), the
/// flags rasterized per z6 tile.
/// 4: the roads' own English (`global/roaden/<u>`); a z6 tile left with no ways drops its outputs.
/// 5: one elevation pool (GLO-30 and the Terrarium tiles among the roads' datasets, FABDEM and MRDEM
/// gone).
/// 6: the roads' heights from the finished terrain (terrain::road_terrain), spaced at its pixel.
/// 7 (task #862): roadcore::geo's one Mercator, box-grower and Earth in the staging, the heights, the
/// lengths, the views and the area flags; `det`'s maths throughout.
/// 8 (task #853): no route networks (a way's byte for it zero); staged over its `staging::Area`
/// (its tile + `staging::MARGIN_KM`, 35 km, and along its own long ways); a rail sample's ground its
/// eye less a passenger's eye height (`Sample::eye_m`).
pub const UNIT_V: u32 = 8;
/// 3: keyed on the tile's owners alone; hidata of the tile's own ways (here, query parts, rail
/// lines, zoomed-out summaries). 4 (task #862): a tile's ways by roadcore::geo's box-grower. 5 (task
/// #853): road tiles RT v8 (no route network: three attribute bytes a line).
pub const PACK_V: u32 = 5;
/// lo's own version: lo isn't keyed on pack's, so a change in what they share (hipack's tiling)
/// bumps both. (2: task #862's, as pack's 4. 3: task #853's, as pack's 5.)
pub const LO_V: u32 = 3;

/// The map tiles' layers pack(T) and lo draw, in the order codecs::hipack's tilings give them: the
/// roads' and the rails'.
pub const MAP_TILE_LAYERS: [&str; 2] = ["roads", "rails"];

/// Z6 tile `t`'s hidata (its own ways' data, pack(T)'s).
pub fn hidata_logical(t: TileId) -> String {
    format!("hidata/{}", t.dash())
}

/// The files a pack(T) job saves for z6 tile `t`, each written or dropped as the tile has ways: its
/// hidata and its map tiles' hi packs (steps::output_names; prune's "pack" targets).
pub fn pack_files(t: TileId) -> Vec<String> {
    let hi = MAP_TILE_LAYERS.iter().map(|ly| terrain::layers::hi_logical(ly, t.x, t.y));
    std::iter::once(hidata_logical(t)).chain(hi).collect()
}

/// The files a lo job saves for z3 tile `q`, each written or dropped as the tile has ways: its map
/// tiles' lo packs (steps::output_names; prune's "lo" targets).
pub fn lo_files(q: TileId) -> Vec<String> {
    MAP_TILE_LAYERS.iter().map(|ly| terrain::layers::lo_logical(ly, q.x, q.y)).collect()
}

/// The outlines step's version (inputs::osmpass::make_outlines, buildstore::outlines::assemble): bumped
/// with any change to what the assembly makes, so the pass's outlines are made again then, not at
/// the next pass. 1: assembled inside the OSM pass. 2: #199's (countries osmium's export leaves
/// out assembled here, a territory by its own ISO code, a country kept from the previous pass's
/// outlines when it can't be), the first made by the step. 3 (task #862): holes put in their outer
/// ring by roadcore::geo::inside; areas and simplifying on its Earth.
pub const OUTLINES_V: u32 = 3;

/// The outlines step's key for the pass of `date`: its version, the date, the pass's outline set and
/// the previous outlines it may keep a country from (inputs::osmpass::previous_outlines), by content
/// name. None without the set (pass-sets makes it).
pub fn outlines_key(x: &KeyCtx) -> Option<String> {
    x.m.get(&inputs::osmpass::set_name(x.date, "outlines"))?;
    world_key("outlines", x)
}

/// The pass's administrative and ISO 3166 outlines (`sources/osm/<date>/outlines`), once per pass,
/// outline set, previous outlines or `OUTLINES_V`; made again when missing.
pub fn outlines_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (date, m) = (x.date, x.m.whole());
    let k = outlines_key(x)?;
    let made = m.contains_key(&format!("sources/osm/{date}/outlines"));
    (!made || done.lo.get("outlines").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "outlines".into(), targets: vec![("outlines".into(), k)] })
}

/// Failures in a row of the outlines job after which the rest of the build no longer waits for it
/// (`outlines_hold`), while the pass has outlines to go on with.
const OUTLINES_HOLDS: u32 = 3;

/// Whether the rest of the build waits for the outlines job (which has work): while the pass has
/// no outlines (`made`), or until the job has failed `OUTLINES_HOLDS` times in a row.
fn outlines_hold(made: bool, failures: u32) -> bool {
    !made || failures < OUTLINES_HOLDS
}

/// The coastline's land, once per pass (inputs::inputs::regions::land): from the pass's
/// `coastline` set, made again when the set or `land::LAND_V` changes or it's missing.
fn regions_land_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (date, m) = (x.date, x.m.whole());
    use inputs::inputs::regions::land;
    m.get(&inputs::osmpass::set_name(date, "coastline"))?;
    let k = world_key("regions-land", x)?;
    (!m.contains_key(&land::logical(date)) || done.lo.get("regions-land").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "regions-land".into(), targets: vec![("regions-land".into(), k)] })
}

/// Every hiking route's ends, worldwide, once per pass (codecs::trailends): what the z6 tiles' extract
/// reads.
pub const TRAILENDS_V: u32 = 1;

fn trailends_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    x.m.get(&inputs::osmpass::set_name(x.date, "hikes"))?;
    let k = world_key("trailends", x)?;
    (done.lo.get("trailends").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "trailends".into(), targets: vec![("trailends".into(), k)] })
}

/// Each z6 tile's reach (roads::reach), once per pass: which z6 tiles the coverage builds, and what their
/// keys read of it.
pub fn reach_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (date, m) = (x.date, x.m.whole());
    let k = reach_key(x)?;
    let made = m.contains_key(&roads::reach::logical(date));
    (!made || done.lo.get("reach").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "reach".into(), targets: vec![("reach".into(), k)] })
}

/// The reach job's key: its version and the extracts, by content (an extract cut again changes it).
pub fn reach_key(x: &KeyCtx) -> Option<String> {
    let prefix = format!("sources/osm/{}/pieces/", x.date);
    x.m.under(&prefix).next()?;
    world_key("reach", x)
}

/// The labels by importance, worldwide, once per pass (or labels step version): independent of the
/// regions. (2: each label's OSM object, the languages OSM gives its name, its romanized name or
/// kana reading: docs/names.md. 3, task #862: roadcore::geo's Mercator and Earth. 4, task #668: the
/// labels past 85.05° left out of the tiles, drawn on the polar caps, not clamped to their edge.)
pub const LABELS_V: u32 = 4;

fn labels_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    x.m.get(&inputs::osmpass::set_name(x.date, "labels"))?;
    let k = world_key("labels", x)?;
    (done.lo.get("labels").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "labels".into(), targets: vec![("labels".into(), k)] })
}

/// What the polar caps draw past 85.05° (landmarks::polar), a file per pole, once per pass (or
/// version), whatever the coverage: the poles whose key isn't the one recorded.
fn polar_points_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    x.m.get(&format!("sources/osm/{}/filtered", x.date))?;
    let targets: Vec<(String, String)> = landmarks::polar::POLES
        .iter()
        .map(|p| {
            let t = p.letter().to_string();
            let k = super::steps::derived_key("polar-points", &t, x)?;
            Some((t, k))
        })
        .collect::<Option<_>>()?;
    let stale: Vec<(String, String)> =
        targets.into_iter().filter(|(t, k)| done.polar_points.get(t) != Some(k)).collect();
    (!stale.is_empty()).then(|| Work { step: "polar-points".into(), targets: stale })
}

/// The languages spoken where (names::spoken), worldwide, once per pass's outlines, accepted
/// version of the languages input (docs/inputs.md §6.2: its index's content name, which the job is
/// given) or rules version: `global/spoken`, which the servers read. None while the input has no
/// accepted version.
fn spoken_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (date, m) = (x.date, x.m.whole());
    m.get(&format!("sources/osm/{date}/outlines"))?;
    m.get(&inputs::inputs::logical(inputs::inputs::languages::UNIT))?;
    let k = world_key("spoken", x)?;
    (done.lo.get("spoken").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "spoken".into(), targets: vec![("spoken".into(), k)] })
}

/// The to-do lists of names to translate and descriptions to write (landmarks::namestodo), once per
/// change of what it reads of the map (landmarks::namestodo::inputs_seq: the last batch of the map's
/// log touching it; a batch of depth or terrain alone touches none of it), accepted version of the translations
/// and of the descriptions (it reads them: docs/inputs.md §6.3, §6.4), or step version: after each
/// build that changed names, and after each batch taken in. None while either input has no
/// accepted version yet.
///
/// Gated by time (`gate_open`): at most every `NAMES_TODO_EVERY_S` (`since`: seconds since it last
/// ran) while z6 tiles build; after any catalogue once none's left (`idle`).
fn names_todo_work(
    served: Option<&str>,
    m: &BTreeMap<String, String>,
    done: &Keys,
    since: Option<u64>,
    idle: bool,
) -> Option<Work> {
    if !gate_open(idle, since, NAMES_TODO_EVERY_S) {
        return None;
    }
    let n = served?;
    let tr = m.get(&inputs::inputs::logical(inputs::inputs::translations::UNIT))?;
    let de = m.get(&inputs::inputs::logical(inputs::inputs::descriptions::UNIT))?;
    let k = h(&[&format!("names-todo {}", landmarks::namestodo::VERSION), n, tr, de]);
    (done.lo.get("names-todo").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "names-todo".into(), targets: vec![("names-todo".into(), k)] })
}

/// The timetables' to-do list and report (roads::timetables), once per rail and ferries extracts
/// (`work/rail/lines`, `work/ferries/lines`: after each rail and ferries run), coverage (it keeps
/// the ferry lines in it) or step version. None until both extracts are made.
pub fn timetables_todo_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    x.m.get(inputs::inputs::gtfs::RAIL_LINES)?;
    x.m.get(inputs::inputs::gtfs::FERRY_LINES)?;
    let k = world_key("timetables-todo", x)?;
    (done.lo.get("timetables-todo").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "timetables-todo".into(), targets: vec![("timetables-todo".into(), k)] })
}

/// The lakefill step's version (inputs::lakefill::run): bumped with any change to what it makes.
/// (3, task #862: roadcore::geo's Mercator and Earth, `det`'s maths.)
pub const LAKEFILL_V: u32 = 3;

/// The lakes filled from Canada's own data (inputs::lakefill), once per pass (or step version, or
/// source): from the pass's basemap and outlines and the declared source's zips (`source`, their pin
/// and what the key names of the declaration: inputs::lakefill::run::planned_source; None without
/// zips, and no fill made).
pub fn lakefill_work(date: &str, m: &BTreeMap<String, String>, done: &Keys, source: Option<&str>) -> Option<Work> {
    let source = source?;
    let basemap = m.get(&format!("layers/basemap/world-{date}"))?;
    let outlines = m.get(&format!("sources/osm/{date}/outlines"))?;
    let k = h(&[&format!("lakefill {LAKEFILL_V}"), basemap, outlines, source]);
    (done.lo.get("lakefill").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "lakefill".into(), targets: vec![("lakefill".into(), k)] })
}

/// Failures in a row of the lakefill job after which the water no longer waits for it
/// (`water_waits_for_lakefill`).
pub const LAKEFILL_HOLDS: u32 = 3;

/// Whether the water layer's job waits for the lakefill job (`lakefill`: whether it has work):
/// while it has, until it has failed `LAKEFILL_HOLDS` times in a row (`failures`); then the water
/// is drawn with the fill the manifest has for the pass (or none), and drawn again once the fill
/// is made.
pub fn water_waits_for_lakefill(lakefill: bool, failures: u32) -> bool {
    lakefill && failures < LAKEFILL_HOLDS
}

/// The steps that read the declared sources (inputs::inputs::sources), which wait for their first
/// accepted version (agent's `hold_for_sources`): the z6 tiles (their land cover and canopy), the tree
/// cover (its canopy and leaf-type squares), the items and the heritage chain (Wikidata, Wikipedia, the
/// pageviews).
pub fn reads_sources(step: &str) -> bool {
    matches!(step, "unit" | "trees" | "items" | "heritage")
}

/// The steps that read the pass's lake fill, which wait for it (agent's `hold_for_lakefill`).
pub fn reads_lakefill(step: &str) -> bool {
    matches!(step, "water" | "terrain-water" | store::catalogue::NAME | store::catalogue::HELD_NAME)
}

/// The water layer (inputs::water), worldwide, once per pass (or layer version, or fill): drawn
/// from the pass's basemap's z14 water, and the lakes filled from Canada's own data made from that
/// basemap when the manifest has them (the agent runs it once the lakefill step is done:
/// `water_waits_for_lakefill`).
pub fn water_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    x.m.get(&format!("layers/basemap/world-{}", x.date))?;
    let k = world_key("water", x)?;
    (done.lo.get("water").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "water".into(), targets: vec![("water".into(), k)] })
}

/// The pass's worldwide steps the checklist counts, after the planet's own (`PassWork::left`).
pub const WORLDWIDE_STEPS: [&str; 10] = [
    "pass-sets",
    "outlines",
    "trailends",
    "reach",
    "buildings",
    "summits",
    "labels",
    "polar-points",
    "lakefill",
    "water",
];

/// What the planner read for the pass's worldwide steps (`pass_work`) besides the manifest and the
/// keys: the 3D buildings' declared release (bld::buildtiles::release_of; None while it can't be
/// read), the lake fill's planned source (inputs::lakefill::run::planned_source), why the pass's
/// reaches, made, don't load now (asked only when the reach job has no work; None: they load, or
/// aren't made), and each job's failures in a row by its id (counted on this Mac).
pub struct PassReads<'a> {
    pub release: Option<String>,
    pub lakefill: std::result::Result<Option<String>, String>,
    pub reach: &'a dyn Fn() -> Option<roads::reach::LoadError>,
    pub failures: &'a dyn Fn(&str) -> u32,
}

/// The pass's worldwide steps (pass `date`, none before the first), and names-to-do after each
/// catalogue: each step's work, its job's arguments, and apart its hold or wait, from one place for
/// the plan's jobs and the checklist's lines. A held step's work is left out of the jobs; the
/// checklist still counts it left (`PassWork::left`, with its own checks of an output missing from
/// the manifest). `names`: what names-to-do is gated by, asked only once the outlines hold nothing
/// (None: not planned, the checklist's).
pub fn pass_work(
    date: Option<&str>,
    m: &BTreeMap<String, String>,
    keys: &Keys,
    reads: PassReads,
    names: Option<&dyn Fn() -> NamesTodo>,
) -> PassWork {
    let mut w = PassWork::default();
    let wait = |step: Option<&str>, what: &str, why: String| agentcore::agent::Waiting {
        step: step.map(str::to_string),
        what: what.into(),
        why,
    };
    if let Some(date) = date {
        let cx = PassCtx::default();
        let px = cx.ctx(date, m);
        let p = vec!["--pass".to_string(), date.to_string()];
        let sets = !inputs::osmpass::SETS.iter().all(|st| m.contains_key(&inputs::osmpass::set_name(date, st.0)));
        let outlines = outlines_work(&px, keys);
        let outlines_made = m.contains_key(&format!("sources/osm/{date}/outlines"));
        let trailends = trailends_work(&px, keys);
        let reach = reach_work(&px, keys);
        let buildings = reads.release.as_deref().filter(|r| !m.contains_key(&bld::buildtiles::index_logical(r)));
        w.summits = summits_work(&px, keys);
        let labels = labels_work(&px, keys);
        let polar_points = polar_points_work(&px, keys);
        let lakefill = reads.lakefill.as_ref().map(|s| lakefill_work(date, m, keys, s.as_deref()));
        let water = water_work(&px, keys);
        w.left = [
            sets,
            outlines.is_some() || !outlines_made,
            trailends.is_some() || !m.contains_key(&inputs::osmpass::set_name(date, "hikes")),
            reach.is_some(),
            reads.release.as_ref().is_none_or(|r| !m.contains_key(&bld::buildtiles::index_logical(r))),
            w.summits.is_some() || !m.contains_key(&format!("work/summits/{date}")),
            labels.is_some(),
            polar_points.is_some(),
            // (A source folder that can't be read: held, left, as the jobs see it.)
            lakefill.as_ref().map_or(true, |l| l.is_some()),
            water.is_some(),
        ];
        // (A job of the pass is named by its step and the pass.)
        let job = |step: &'static str, args: Vec<String>, work: Option<Work>| PassJob {
            id: format!("{step} {date}"),
            step,
            args,
            work,
        };
        if sets {
            w.jobs.push(job("pass-sets", p.clone(), None));
        }
        // The pass's outlines (their own step: made again when their assembly changes, not at the
        // next pass). While they have work, nothing else is planned (the regions' coverage, the
        // languages spoken, the lake fill, the rail feeds and the catalogue read them), so nothing
        // is made from the outlines they replace; unless the job has failed `OUTLINES_HOLDS` times
        // in a row and the pass has outlines: the rest then goes on with those.
        if let Some(o) = outlines {
            let failures = (reads.failures)(&format!("outlines {date}"));
            w.jobs.push(job("outlines", p.clone(), Some(o)));
            if outlines_hold(outlines_made, failures) {
                w.waits.push(wait(
                    None,
                    "Building",
                    "waits for the pass's outlines to be assembled (the outlines job)".into(),
                ));
                w.outlines_hold = true;
                return w;
            }
            w.waits.push(wait(
                Some("outlines"),
                "outlines",
                format!("failed {failures} times in a row: the rest goes on with the outlines the pass has meanwhile"),
            ));
        }
        if let Some(t) = trailends {
            w.jobs.push(job("trailends", p.clone(), Some(t)));
        }
        // The coastline's land, which the regions' check cuts a region with water back to.
        if let Some(l) = regions_land_work(&px, keys) {
            w.jobs.push(job("regions-land", p.clone(), Some(l)));
        }
        if let Some(r) = reach {
            w.jobs.push(job("reach", p.clone(), Some(r)));
        } else {
            match (reads.reach)() {
                // Made, but it doesn't decode: made again.
                Some(roads::reach::LoadError::Bad(e)) => {
                    w.waits.push(wait(
                        None,
                        "roads",
                        format!("the pass's reaches don't read ({e}); making them again"),
                    ));
                    if let Some(k) = reach_key(&px) {
                        let r = Work { step: "reach".into(), targets: vec![("reach".into(), k)] };
                        w.jobs.push(job("reach", p.clone(), Some(r)));
                    }
                }
                Some(roads::reach::LoadError::Io(e)) => {
                    w.waits.push(wait(None, "roads", format!("the pass's reaches can't be read now: {e}")))
                }
                None => {}
            }
        }
        // (Of the declared release: none before the source declarations are accepted.)
        match buildings {
            Some(release) => w.jobs.push(PassJob {
                id: format!("buildings {release}"),
                step: "buildings",
                args: Vec::new(),
                work: None,
            }),
            None => w.buildings_made = true,
        }
        if let Some(l) = labels {
            w.jobs.push(job("labels", p.clone(), Some(l)));
        }
        // (Its poles as its targets, before the pass.)
        if let Some(pp) = polar_points {
            let args = pp.targets.iter().map(|t| t.0.clone()).chain(p.iter().cloned()).collect();
            w.jobs.push(job("polar-points", args, Some(pp)));
        }
        let table = m.get(&inputs::inputs::logical(inputs::inputs::languages::UNIT));
        if let (Some(s), Some(table)) = (spoken_work(&px, keys), table) {
            // (The languages' accepted version the key names.)
            let args = [p.clone(), vec!["--languages-index".to_string(), table.clone()]].concat();
            w.jobs.push(job("spoken", args, Some(s)));
        } else if table.is_none() && outlines_made {
            w.waits.push(wait(
                Some("spoken"),
                "spoken",
                "the languages' first accepted version (the input check takes inputs/languages/ in)".into(),
            ));
        }
        if !m.contains_key(&inputs::inputs::logical(inputs::inputs::heritage::UNIT)) {
            w.waits.push(wait(
                Some("heritage-sites"),
                "heritage-sites",
                "the heritage registers' first accepted version (the input check takes inputs/heritage/ in)".into(),
            ));
        }
        // (The lakes filled from Canada's own data first: while the lakefill job has work, unless it
        // has failed LAKEFILL_HOLDS times in a row (counted on this Mac, from nought again with a new
        // app), the jobs that read the fill wait (the water, the depth's water digests, the
        // catalogue), so the pass's water, depth and map all have the new fill, or after that many
        // failures all go without it. While the source's folder can't be read, or while its source
        // isn't declared, they wait too.)
        match lakefill {
            Err(e) => {
                w.lakefill_held = true;
                w.waits.push(wait(Some("lakefill"), "lakefill", e.clone()));
            }
            Ok(lakefill) => {
                let failures = (reads.failures)(&format!("lakefill {date}"));
                w.lakefill_held = water_waits_for_lakefill(lakefill.is_some(), failures);
                if let Some(l) = lakefill {
                    if failures >= LAKEFILL_HOLDS {
                        w.waits.push(wait(Some("lakefill"), "lakefill", format!("failed {failures} times in a row: the water, terrain and map go without this pass's fill meanwhile")));
                    }
                    w.jobs.push(job("lakefill", p.clone(), Some(l)));
                }
            }
        }
        if let Some(wa) = water {
            w.jobs.push(job("water", p.clone(), Some(wa)));
        }
    }
    // After each catalogue the map serves: the names to translate and descriptions to write. (From
    // the translations' and descriptions' accepted versions, which the agent names: the job reads
    // them through the accessor, never the inputs folders.)
    let Some(names) = names else { return w };
    let n = names();
    let units = [inputs::inputs::translations::UNIT, inputs::inputs::descriptions::UNIT];
    if let Some(todo) = names_todo_work(n.key.as_deref(), m, keys, n.since, n.idle) {
        let mut args = Vec::new();
        for unit in units {
            args.extend([
                format!("--{unit}-index"),
                m.get(&inputs::inputs::logical(unit)).cloned().unwrap_or_default(),
            ]);
        }
        w.jobs.push(PassJob {
            id: format!("names-todo {}", todo.targets[0].1),
            step: "names-todo",
            args,
            work: Some(todo),
        });
    } else if n.key.is_some() && units.iter().any(|u| !m.contains_key(&inputs::inputs::logical(u))) {
        w.waits.push(wait(
            Some("names-todo"),
            "names-todo",
            "the translations' or the descriptions' first accepted version (the input check takes them in)".into(),
        ));
    }
    w
}

/// Whether z6 tile `u` is built for the coverage: some road it owns may touch it (`Reach::builds`, at
/// the spacing `fine` gives: inputs::dem::spacing; the `unit` step then keeps exactly the ways that do).
pub fn builds(cov: &Coverage, reach: &Reaches, u: TileId, fine: &Fine) -> bool {
    reach.get(u).is_some_and(|r| r.builds(cov, fine))
}

/// The z6 tiles the coverage builds (`builds`), each with its key (`steps::derived_key`); None for
/// one whose key can't be worked out now (a terrain pack's index unread: agent::tiles; the declared
/// elevation datasets or the buildings' release unread), which waits. Which z6 tiles the coverage
/// builds is told at the coarse spacing while the elevation datasets can't be read. None before the
/// pass's reaches are made.
pub fn unit_keys(x: &KeyCtx) -> Vec<(TileId, Option<String>)> {
    let (cov, date, m, reach, tiles) = (x.cov, x.date, x.m.whole(), x.reach, x.tiles);
    let mut units = Vec::new();
    let Some(reach) = reach else { return units };
    let fine = tiles.spacing(m);
    for (l, _) in m.range(format!("sources/osm/{date}/pieces/")..) {
        let Some(u) = l.strip_prefix(&format!("sources/osm/{date}/pieces/")).and_then(TileId::parse) else { break };
        if reach.get(u).is_some_and(|r| r.builds(cov, &*fine)) {
            units.push((u, super::steps::derived_key("unit", &u.slash(), x)));
        }
    }
    units
}

/// The content names of the packs z6 tile `u`'s staged terrain tiles are in (z0–12 over its
/// `staging::Area`: z4–8's lo packs, z9–12's hi packs; the root aside), for `unit_terrain`'s memo.
pub fn unit_terrain_from<'m>(area: &roads::staging::Area, m: impl Manifest<'m>) -> String {
    let mut packs: BTreeSet<String> = BTreeSet::new();
    for z in 4..=12u8 {
        let at: BTreeSet<_> = area.tiles(z).into_iter().map(|(x, y)| terrain::layers::pack_of(z, x, y)).collect();
        for (scope, pz, x, y) in at {
            let l = format!("layers/terrain/{scope}/{pz}-{x}-{y}");
            packs.insert(format!("{l}={}", m.get(&l).map(String::as_str).unwrap_or("-")));
        }
    }
    packs.into_iter().collect::<Vec<_>>().join(",")
}

/// `unit_terrain_tiles` as one digest, kept by `tiles` with what it reads (the z6 tile's reach and the
/// content names of the packs its staged tiles are in): a plan works out only the z6 tiles next to
/// what changed.
pub fn unit_terrain<'m>(u: TileId, r: &Reach, m: impl Manifest<'m>, tiles: &TerrainTiles) -> Result<String, Unread> {
    let area = roads::staging::Area::of(u, Some(r));
    let from = [serde_json::to_string(r).unwrap_or_default(), unit_terrain_from(&area, m)].join("\n");
    tiles.memo(&u.slash(), &store::naming::hash16(from.as_bytes()), || {
        Ok(terrain_digest(&unit_terrain_tiles(u, r, m, tiles)?))
    })
}

/// Tiles (`unit_terrain_tiles`) as one digest.
pub fn terrain_digest(tiles: &[Tile]) -> String {
    let lines: Vec<String> = tiles.iter().map(|(z, x, y, t)| format!("{z}/{x}/{y} {t:016x}")).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    h(&refs)
}

/// The terrain tiles z6 tile `u` reads, by their contents (from the packs' indexes: agent::tiles),
/// sorted. A z6 tile stages terrain z0–12 over its `staging::Area` (its tile + `staging::MARGIN_KM`, and
/// along its own long ways), which two steps read:
/// - its grid (canopy, view and flags: `grid.terrain.i16`), every z11 tile staged, as it is (a
///   missing one reads as zeros);
/// - `prep` (scenic-metrics), at each point of the ways it owns (the drape at every vertex, a
///   sample's ground), the z12 tile there or its finest staged ancestor up to eight levels up
///   (mapview::terr). Those points lie in its owned box (its ordinary ways) and on the segments of its
///   own long ways (extract puts points along them in degrees; a ferry's are its nodes alone, but
///   its segments are taken), each tile tested grown by `EDGE_DEG`.
///
/// The roads' heights (terrain::road_terrain) read the staged tiles too, at every vertex of the ways
/// staged, buffer ways included: those aren't listed here, but its key names the deep tiles they
/// read (`unit_deep_tiles`). Nothing
/// else a z6 tile makes reads terrain. A tile staged but missing is named by its absence: one
/// appearing (the coverage grown) changes the list, as does any tile read changing.
pub fn unit_terrain_tiles<'m>(
    u: TileId,
    r: &Reach,
    m: impl Manifest<'m>,
    tiles: &TerrainTiles,
) -> Result<Vec<Tile>, Unread> {
    let area = roads::staging::Area::of(u, Some(r));
    let staged: Vec<HashSet<(u32, u32)>> = (0..=12u8).map(|z| area.tiles(z).into_iter().collect()).collect();
    // Each zoom's tiles with a staged tile at or under them (to z12).
    let mut under: Vec<HashSet<(u32, u32)>> = vec![HashSet::new(); 13];
    for (z, tiles) in staged.iter().enumerate() {
        for &(x, y) in tiles {
            for d in 0..=z {
                under[z - d].insert((x >> d, y >> d));
            }
        }
    }
    let mut walk = Walk { staged: &staged, under: &under, read: tiles.reader(m), out: BTreeSet::new() };
    for &(x, y) in &area.tiles(11) {
        if let Some(t) = walk.read.hash(11, x, y)? {
            walk.out.insert((11, x, y, t));
        }
    }
    for s in &reached_of(r) {
        let [x0, x1, y0, y1] = roadcore::geo::tile_range(4, s.bbox());
        for x in x0..=x1 {
            for y in y0..=y1 {
                if s.meets(tile_deg(4, x, y)) {
                    walk.visit(s, 4, x, y, None)?;
                }
            }
        }
    }
    Ok(walk.out.into_iter().collect())
}

/// Where z6 tile reach `r`'s own ways' points lie (`Reached`): its owned box, its long ways' segments.
fn reached_of(r: &Reach) -> Vec<Reached> {
    let deg = |v: i32| v as f64 * 1e-7;
    let mut reached: Vec<Reached> = Vec::new();
    if let Some(o) = r.owned {
        reached.push(Reached::Box([deg(o[0]), deg(o[1]), deg(o[2]), deg(o[3])]));
    }
    for w in r.long.iter().filter(|w| w.owned) {
        let p: Vec<[f64; 2]> = w.verts.iter().map(|v| [deg(v[0]), deg(v[1])]).collect();
        match p.len() {
            0 => {}
            1 => reached.push(Reached::Seg(p[0], p[0])),
            _ => reached.extend(p.windows(2).map(|s| Reached::Seg(s[0], s[1]))),
        }
    }
    reached
}

/// The deep tiles (z13–16) z6 tile `u`'s roads' heights can read (terrain::road_terrain::deep_tiles:
/// a vertex's at its cell's finer zoom, and its neighbours' within a pixel of their edge), by
/// content: those of the deep packs over its box whose tile, grown by a pixel, meets where its
/// ways' points lie (`reached_of`); kept by `tiles` with the reach and those packs' content names.
pub fn unit_deep_tiles<'m>(
    u: TileId,
    r: &Reach,
    m: impl Manifest<'m>,
    tiles: &TerrainTiles,
) -> Result<Vec<String>, Unread> {
    let pz = terrain::terrain_deep::PACK_Z;
    let packs: Vec<(u32, u32)> = roads::staging::Area::of(u, Some(r))
        .tiles(pz)
        .into_iter()
        .filter(|&(x, y)| m.contains_key(&terrain::terrain_deep::pack_logical(x, y)))
        .collect();
    let from = format!(
        "{}\n{}",
        serde_json::to_string(r).unwrap_or_default(),
        packs
            .iter()
            .filter_map(|&(x, y)| m.get(&terrain::terrain_deep::pack_logical(x, y)).map(String::as_str))
            .collect::<Vec<_>>()
            .join(",")
    );
    let v = tiles.memo(&format!("unit deep {}", u.slash()), &store::naming::hash16(from.as_bytes()), || {
        let reached = reached_of(r);
        let mut read = tiles.reader(m);
        let mut out = Vec::new();
        for p in packs {
            // (What meets a deep tile grown by its pixel meets its pack's tile grown by the pack's:
            // only that is asked of each of its tiles, task #1457.)
            let pt = tile_deg(pz, p.0, p.1);
            let (px, py) = ((pt[2] - pt[0]) / 256.0, (pt[3] - pt[1]) / 256.0);
            let near: Vec<&Reached> =
                reached.iter().filter(|s| s.meets([pt[0] - px, pt[1] - py, pt[2] + px, pt[3] + py])).collect();
            for (z, x, y) in read.deep_in(p)? {
                let t = tile_deg(z, x, y);
                let (dx, dy) = ((t[2] - t[0]) / 256.0, (t[3] - t[1]) / 256.0);
                let g = [t[0] - dx, t[1] - dy, t[2] + dx, t[3] + dy];
                if near.iter().any(|s| s.meets(g)) {
                    if let Some(h) = read.hash(z, x, y)? {
                        out.push(format!("{z}/{x}/{y} {h:016x}"));
                    }
                }
            }
        }
        Ok(out.join("\n"))
    })?;
    Ok(v.lines().map(str::to_string).collect())
}

/// How far a tile's box is grown when tested against where a z6 tile's points are (degrees, ~11 cm):
/// extract rounds the points it puts along a segment to E7, and a point on a tile's edge may read
/// either tile.
const EDGE_DEG: f64 = 1e-6;

/// Tile (z, x, y)'s box (w, s, e, n, degrees) grown by `EDGE_DEG`; the top row's to the pole (a
/// point past 85.05° reads it: mapview::terr).
fn tile_deg(z: u8, x: u32, y: u32) -> [f64; 4] {
    let n = (1u64 << z) as f64;
    let lon = |t: f64| roadcore::geo::merc_lon(t / n);
    let lat = |t: f64| roadcore::geo::merc_lat(t / n);
    let top = if y == 0 { 90.0 } else { lat(y as f64) };
    [lon(x as f64) - EDGE_DEG, lat(y as f64 + 1.0) - EDGE_DEG, lon(x as f64 + 1.0) + EDGE_DEG, top + EDGE_DEG]
}

/// Where the points of a z6 tile's own ways lie: its owned box, or a segment of one of its long ways
/// (degrees).
enum Reached {
    Box([f64; 4]),
    Seg([f64; 2], [f64; 2]),
}

impl Reached {
    /// Its box, grown by `EDGE_DEG`.
    fn bbox(&self) -> [f64; 4] {
        let b = match self {
            Reached::Box(b) => *b,
            Reached::Seg(a, c) => [a[0].min(c[0]), a[1].min(c[1]), a[0].max(c[0]), a[1].max(c[1])],
        };
        [b[0] - EDGE_DEG, b[1] - EDGE_DEG, b[2] + EDGE_DEG, b[3] + EDGE_DEG]
    }

    /// Whether it meets box `t` (w, s, e, n).
    fn meets(&self, t: [f64; 4]) -> bool {
        match self {
            Reached::Box(b) => b[0] <= t[2] && t[0] <= b[2] && b[1] <= t[3] && t[1] <= b[3],
            // (Liang–Barsky: the part of the segment inside each of the box's slabs.)
            Reached::Seg(a, c) => {
                let (mut lo, mut hi) = (0.0f64, 1.0f64);
                let (dx, dy) = (c[0] - a[0], c[1] - a[1]);
                for (p, q) in [(-dx, a[0] - t[0]), (dx, t[2] - a[0]), (-dy, a[1] - t[1]), (dy, t[3] - a[1])] {
                    if p == 0.0 {
                        if q < 0.0 {
                            return false;
                        }
                    } else if p < 0.0 {
                        lo = lo.max(q / p);
                    } else {
                        hi = hi.min(q / p);
                    }
                }
                lo <= hi
            }
        }
    }
}

/// A walk down the tiles a z6 tile's points are in (`unit_terrain_tiles`), each point's z12 tile at the
/// end with the tile it reads.
struct Walk<'a> {
    /// The tiles staged, by zoom.
    staged: &'a [HashSet<(u32, u32)>],
    /// By zoom, the tiles with one staged at or under them.
    under: &'a [HashSet<(u32, u32)>],
    read: Reader<'a>,
    out: BTreeSet<Tile>,
}

impl Walk<'_> {
    fn staged(&self, z: u8, x: u32, y: u32) -> bool {
        self.staged[z as usize].contains(&(x, y))
    }

    /// Whether (z, x, y) or a tile under it, down to z12, is staged.
    fn staged_under(&self, z: u8, x: u32, y: u32) -> bool {
        self.under[z as usize].contains(&(x, y))
    }

    /// Tile (z, x, y), which `s` meets, its points reading `best` (the finest tile staged and there
    /// above it) unless one at or under it is.
    fn visit(&mut self, s: &Reached, z: u8, x: u32, y: u32, best: Option<Tile>) -> Result<(), Unread> {
        if !self.staged_under(z, x, y) {
            self.out.extend(best);
            return Ok(());
        }
        let mut best = best;
        if self.staged(z, x, y) {
            if let Some(t) = self.read.hash(z, x, y)? {
                best = Some((z, x, y, t));
            }
        }
        if z == 12 {
            self.out.extend(best);
            return Ok(());
        }
        for (cx, cy) in [(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)] {
            if s.meets(tile_deg(z + 1, cx, cy)) {
                self.visit(s, z + 1, cx, cy, best)?;
            }
        }
        Ok(())
    }
}

/// The heritage sites and designated areas the z6 tiles read (landmarks::heritage), once per pass,
/// coverage, accepted registers meeting it and accepted matches. (2: an area across the
/// antimeridian sliced by its parts; 3: the World Heritage components' `parts` slices too, for the
/// 3D buildings' heritage lists. The `pos` and `areas` slices are the same bytes, so the z6 tiles'
/// keys don't change. 4: the registers read generically from the input check's accepted version,
/// docs/inputs.md §6.5. 5, task #862: covered by roadcore::geo's box-grower and Earth.)
pub const HERITAGE_SITES_V: u32 = 5;

/// The key of the heritage sites: the pass's areas set, the registers meeting the cover by their
/// keyed digests (`inputs` "heritage": landmarks::heritage::registers_line, from the records' accepted
/// version, which the agent reads; a plan given no such line keys on the accepted version whole),
/// the matches' accepted version and the coverage. None while the registers have no accepted
/// version, or it can't be read now ("?").
pub fn heritage_sites_key(x: &KeyCtx) -> Option<String> {
    x.m.get(&inputs::osmpass::set_name(x.date, "areas"))?;
    x.m.get(&inputs::inputs::logical(inputs::inputs::heritage::UNIT))?;
    world_key("heritage-sites", x)
}

/// Why the z6 tiles wait when the pass has no heritage sites and the registers have no accepted
/// version (no key: just after the publish that made them an input), in words; None otherwise.
/// The hold is the owner's (heritage must not go out wrong), the reason said so it isn't a silent
/// stall.
pub fn heritage_awaits_acceptance(x: &KeyCtx) -> Option<String> {
    let (date, m) = (x.date, x.m.whole());
    (!m.contains_key(&landmarks::heritage::base_logical(date, "heritage-sources")) && heritage_sites_key(x).is_none())
        .then(|| "the heritage registers await their first acceptance (inputs/heritage/ on the NAS: `scenic inputs check heritage`, then `scenic inputs accept heritage`)".to_string())
}

pub fn heritage_sites_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let k = heritage_sites_key(x)?;
    (done.lo.get("heritage-sites").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "heritage-sites".into(), targets: vec![("heritage-sites".into(), k)] })
}

/// Every summit worldwide, once per pass (roads::summits): what the z6 tiles' peaks read. (2: no z8
/// heights, each peaks run working out its own from the z8 it reads, task #1556.)
pub const SUMMITS_V: u32 = 2;

/// Its key: the pass's summits set.
fn summits_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    x.m.get(&inputs::osmpass::set_name(x.date, "summits"))?;
    let k = world_key("summits", x)?;
    (done.lo.get("summits").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "summits".into(), targets: vec![("summits".into(), k)] })
}

/// The peaks' version (roads::peaks::unit). (2: heights from the terrain packs alone, task #670.
/// 3: the tiles a search reads by roadcore::geo's box-grower, task #862. 4: heights below 0 m to 0 m
/// before despiking, task #975: the terrain keeps the source's bathymetry at sea.)
pub const PEAKS_V: u32 = 4;

/// What a step's targets held in `view` wait for (crate::agent::steps::readiness), each a held
/// target's: the step's waiting note (`Planned::held`), None when none of them waits.
fn held_note<'a>(step: &str, targets: impl IntoIterator<Item = &'a str>, worked: &mut Worked) -> Option<String> {
    let mut waits = Vec::new();
    for t in targets {
        if let Ready::Waits(w) = worked.readiness(step, t) {
            waits.extend(w);
        }
    }
    (!waits.is_empty()).then(|| super::steps::wait_note(&waits))
}

/// The z6 tiles meeting a box (degrees), x wrapping at the antimeridian.
pub(crate) fn tiles_in_wrapped(z: u8, b: [f64; 4]) -> Vec<(u32, u32)> {
    let mut out = roadcore::geo::tiles_in(z, [b[0].max(-180.0), b[1], b[2].min(180.0), b[3]]);
    if b[0] < -180.0 {
        out.extend(roadcore::geo::tiles_in(z, [b[0] + 360.0, b[1], 180.0, b[3]]));
    }
    if b[2] > 180.0 {
        out.extend(roadcore::geo::tiles_in(z, [-180.0, b[1], b[2] - 360.0, b[3]]));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The coverage's z6 tiles with candidates, each with its peaks' key: the candidates, the summits
/// (crate::agent::idents::pass_summits), the z8 tiles its run read (peaks_lo) and the terrain
/// hi packs within 30 km of it, across the antimeridian too (its z12).
pub fn peaks_keys(x: &KeyCtx) -> Vec<(TileId, String)> {
    let (cov, date, m) = (x.cov, x.date, x.m.whole());
    pois_units(cov, date, m)
        .into_iter()
        .filter(|(u, _, _)| m.contains_key(&format!("work/pois/{}", u.dash())))
        .map(|(u, _, _)| (u, key_now("peaks", &u.slash(), false, x)))
        .collect()
}

/// The candidates' version (roads::candidates, extract `--candidates`): bumping it makes every
/// z6 tile's candidates again, not the z6 tiles. 2: the trailhead searches reach as far east and west
/// at every latitude; a covered bridge's length only for a line. 3: that length on roadcore::geo's
/// Earth, task #862.
pub const POIS_V: u32 = 3;

/// The facts and pageviews of the candidates' items, per pass (landmarks::items, landmarks::pageviews).
pub const ITEMS_V: u32 = 1;
/// The road → z6 tiles index from every z6 tile's road values (the server's whole-road lookups).
pub const ROADUNITS_V: u32 = 1;
/// Rail stops near the built z6 tiles (landmarks::ovconv::stations_job), and ferries worldwide
/// (ferries_job).
/// (Ferries 2: the looked-up timetables read from the accepted static files, docs/inputs.md §6.7.2.
/// 3: the lines no timetable counts and the routes matching none, `work/ferries/lines`, §6.7.3.
/// 4, and stations 2: roadcore::geo's Mercator and Earth, task #862.)
pub const STATIONS_V: u32 = 2;
pub const FERRIES_V: u32 = 4;
/// The landmark points from the candidates (landmarks::marksjob). (2: the markdata and each kind's
/// thinned tiles written as bundles, docs/formats.md "Bundles", task #449. 3: the heritage dots
/// name their layer-heritage, #562. 4: roadcore::geo's Mercator and Earth, task #862.)
pub const MARKS_V: u32 = 4;
/// The rest of the heritage chain on the heritage-sites outputs (scenic-build heritage), and the
/// area overlays from it with the marks' World Heritage dots (ovconv::overlays). (2: the registers
/// read generically, their caches the pass's answers alone, docs/inputs.md §6.5. 3: no seeds, the
/// layers' `en` the things' own, §6.5.3. 4: roadcore::geo's Earth, task #862.)
pub const HERITAGE_V: u32 = 4;
/// (Overlays 2: each area layer's tiles written as a bundle, docs/formats.md "Bundles", task #449.
/// 3: roadcore::geo's Mercator and Earth, task #862.)
pub const OVERLAYS_V: u32 = 3;

/// The rail service (inputs::rail): the feeds for the coverage, fetched once (landmarks::railfeeds), and
/// trains a day on its rail ways (landmarks::gtfs::railcount, railfreq: global/railfreq). (Rail 2: the static
/// files counted with the feeds, the MTR's among them, docs/inputs.md §6.7.2. 3: the lines in the
/// coverage and the routes matching nothing, `work/rail/lines`, §6.7.3. 4: its ways spaced by the
/// declared datasets, docs/inputs.md §6.8. 5: roadcore::geo's Earth, task #862.)
pub const RAIL_FEEDS_V: u32 = 1;
pub const RAIL_V: u32 = 5;

/// The current z6 tiles' candidates (their content names), for the worldwide jobs' keys.
fn current_pois<'a>(cov: &Coverage, date: &str, m: impl Manifest<'a>) -> Vec<&'a str> {
    pois_units(cov, date, m)
        .into_iter()
        .filter_map(|(u, _, _)| m.get(&format!("work/pois/{}", u.dash())).map(String::as_str))
        .collect()
}

/// The z6 tiles with candidates: those whose extract meets the coverage (the tile and 10 km around it:
/// the clip tests the candidates' points, which are the tile's, and their ways' nodes, which reach
/// a little past it), each with that box.
pub fn pois_units<'m>(cov: &Coverage, date: &str, m: impl Manifest<'m>) -> Vec<(TileId, [i32; 4], String)> {
    let mut units = Vec::new();
    for (l, c) in m.under(&format!("sources/osm/{date}/pieces/")) {
        let Some(u) = l.strip_prefix(&format!("sources/osm/{date}/pieces/")).and_then(TileId::parse) else { break };
        let near = grown_e7(u.z, u.x, u.y, 10.0);
        if cov.meets_rect(near) {
            units.push((u, near, c.clone()));
        }
    }
    units
}

/// `pois_units`, each with its candidates' key: its extract, the coverage over it (the clip), the
/// pass's hiking-route ends and the spacing its extract reads (inputs::dem::spacing, from the
/// planner's `inputs`). None while the spacing isn't known: the candidates wait.
pub fn pois_keys(x: &KeyCtx) -> Option<Vec<(TileId, String)>> {
    inputs::dem::spacing::key_line(x.inputs)?;
    Some(
        pois_units(x.cov, x.date, x.m)
            .into_iter()
            .map(|(u, _, _)| (u, key_now("pois", &u.slash(), false, x)))
            .collect(),
    )
}

/// Tree cover's targets (trees::treepacks::listed), each keyed (`key_now`).
pub fn trees_targets(x: &KeyCtx) -> trees::treepacks::Targets {
    let t = trees::treepacks::listed(x.cov, x.m.whole());
    let k = |step: &str, v: Vec<(String, bool)>| -> Vec<(String, String, bool)> {
        v.into_iter().map(|(t, none)| (t.clone(), key_now(step, &t, none, x), none)).collect()
    };
    trees::treepacks::Targets { pieces: k("trees", t.pieces), lo: k("trees-lo", t.lo) }
}

/// Each region's `RegionState` worked out alone, for the plan's return before its regions (the
/// pass's heritage sites, reaches or roadside buildings awaited: without reaches, every region at 0
/// of 0). Past it, `Planned::built` counts its `Region`s' z6 tiles and those stale: the same counts.
fn region_states_alone(x: &KeyCtx, regions: &[(String, Coverage)], done: &Keys) -> BTreeMap<String, RegionState> {
    let (m, reach, tiles) = (x.m.whole(), x.reach, x.tiles);
    let keys = unit_keys(x);
    let fine = tiles.spacing(m);
    regions
        .iter()
        .map(|(id, rc)| {
            let mine: Vec<&(TileId, Option<String>)> =
                keys.iter().filter(|(u, _)| reach.is_some_and(|r| builds(rc, r, *u, &fine))).collect();
            // (One whose key can't be worked out now isn't counted as built.)
            let built = mine.iter().filter(|(u, k)| k.is_some() && done.unit.get(&u.slash()) == k.as_ref()).count();
            (id.clone(), RegionState { built, total: mine.len() })
        })
        .collect()
}

/// How far each region is built, step by step (the build page's Regions tab, task #636): of its
/// targets of each step that builds regions, [built as the coverage now wants them, all]. A region's
/// targets are the plan's (`plan`'s `Region`, counted whole, not only those left): "unit" its z6
/// tiles; "terrain-hi", "terrain-deep" and "terrain-lo" the terrain z6 tiles, z10 tiles and
/// assemblies of the z3 tiles it reads (its z3 tiles within 20 km and those near its z6 tiles);
/// "slope-deep", "slope-hi" and "slope-lo" its z3 tiles';
/// "trees" and "trees-lo" those of the z3 tiles it meets; "pack" the map tiles its z6 tiles' ways
/// reach. A target counts as built when the plan wouldn't make it again (one whose key can't be
/// worked out now isn't). Counted in targets, not seconds: a step's targets take about alike, and
/// the records know which are built, not how long each took. Empty before the pass's reaches.
pub fn region_steps(
    x: &KeyCtx,
    regions: &[(String, Coverage)],
    done: &Keys,
) -> BTreeMap<String, BTreeMap<&'static str, [usize; 2]>> {
    let (m, tiles) = (x.m.whole(), x.tiles);
    let Some(reach) = x.reach else { return BTreeMap::new() };

    let units = unit_keys(x);
    let unit_built: Vec<bool> =
        units.iter().map(|(u, k)| k.as_ref().is_some_and(|k| done.unit.get(&u.slash()) == Some(k))).collect();
    let tt = terrain_slope_targets(x);
    let tw = terrain_work(&tt, x, done);
    let trees = trees_targets(x);
    let trw = tree_work(&trees, m, done);
    let packs = pack_lo_targets(m, Some(reach)).0;
    let packs: BTreeMap<&str, bool> = packs.iter().map(|(t, k)| (t.as_str(), done.pack.get(t) == Some(k))).collect();
    let fine = tiles.spacing(m);
    let deg = |b: [i32; 4]| [b[0] as f64 * 1e-7, b[1] as f64 * 1e-7, b[2] as f64 * 1e-7, b[3] as f64 * 1e-7];
    // (Each z6 tile's map tiles and terrain z3 tiles, worked out once, as asked for.)
    let unit_tiles: Vec<std::cell::OnceCell<Vec<String>>> = units.iter().map(|_| Default::default()).collect();
    let tiles_of = |i: usize| -> &Vec<String> {
        unit_tiles[i].get_or_init(|| {
            let ext = unit_reach(Some(reach), m, units[i].0);
            roadcore::geo::tiles_in(6, deg(ext))
                .into_iter()
                .filter(|&(x, y)| owns(ext, codecs::hipack::tile_bounds(6, x, y)))
                .map(|(x, y)| format!("6/{x}/{y}"))
                .collect()
        })
    };
    let reads = |i: usize| -> BTreeSet<String> {
        let u = units[i].0;
        roadcore::geo::tiles_in(6, roadcore::geo::tile_box_grown(u.z, u.x, u.y, roads::staging::MARGIN_KM))
            .into_iter()
            .map(|(x, y)| format!("3/{}/{}", x >> 3, y >> 3))
            .collect()
    };
    let count = |it: &mut dyn Iterator<Item = bool>| it.fold([0, 0], |[b, a], d| [b + d as usize, a + 1]);
    let z3 = |t: &str| z3_of(t).unwrap_or_else(|| t.to_string());
    regions
        .iter()
        .map(|(id, rc)| {
            let all: Vec<usize> = (0..units.len()).filter(|&i| builds(rc, reach, units[i].0, &fine)).collect();
            let z3s: BTreeSet<String> = (0..8u32)
                .flat_map(|x| (0..8u32).map(move |y| (x, y)))
                .filter(|&(x, y)| rc.meets_rect(grown_e7(3, x, y, roadcore::geo::NEAR_COVERAGE_KM)))
                .map(|(x, y)| format!("3/{x}/{y}"))
                .collect();
            let tree_z3s: BTreeSet<&String> = z3s
                .iter()
                .filter(|a| TileId::parse(a).is_some_and(|q| rc.meets_rect(codecs::hipack::tile_bounds(3, q.x, q.y))))
                .collect();
            let read: BTreeSet<String> = z3s.iter().cloned().chain(all.iter().flat_map(|&i| reads(i))).collect();
            let mine: BTreeSet<&String> = all.iter().flat_map(|&i| tiles_of(i)).collect();
            let mut s: BTreeMap<&'static str, [usize; 2]> = BTreeMap::new();
            s.insert("unit", count(&mut all.iter().map(|&i| unit_built[i])));
            s.insert(
                "terrain-hi",
                count(
                    &mut tt
                        .terrain
                        .iter()
                        .filter(|t| read.contains(&z3(&t.0)))
                        .map(|t| !tw.terrain_pieces_left.contains(&t.0)),
                ),
            );
            s.insert(
                "terrain-deep",
                count(
                    &mut tt
                        .terrain_deep
                        .iter()
                        .filter(|t| read.contains(&z3(&t.0)))
                        .map(|t| !tw.terrain_deep_left.contains(&t.0)),
                ),
            );
            s.insert(
                "terrain-lo",
                count(
                    &mut tt
                        .terrain_lo
                        .iter()
                        .filter(|t| read.contains(&t.0))
                        .map(|t| !tw.terrain_lo_left.contains(&t.0)),
                ),
            );
            s.insert(
                "slope-deep",
                count(
                    &mut tt
                        .slope_deep
                        .iter()
                        .filter(|t| z3s.contains(&z3(&t.0)))
                        .map(|t| !tw.slope_deep_left.contains(&t.0)),
                ),
            );
            s.insert(
                "slope-hi",
                count(
                    &mut tt
                        .slope
                        .iter()
                        .filter(|t| z3s.contains(&z3(&t.0)))
                        .map(|t| !tw.slope_pieces_left.contains(&t.0)),
                ),
            );
            s.insert(
                "slope-lo",
                count(&mut tt.slope_lo.iter().filter(|t| z3s.contains(&t.0)).map(|t| !tw.slope_lo_left.contains(&t.0))),
            );
            s.insert(
                "trees",
                count(
                    &mut trees
                        .pieces
                        .iter()
                        .filter(|p| !p.2 && trees::treepacks::z3_of(&p.0).is_some_and(|q| tree_z3s.contains(&q)))
                        .map(|p| !trw.stale_pieces.contains(&p.0)),
                ),
            );
            s.insert(
                "trees-lo",
                count(
                    &mut trees
                        .lo
                        .iter()
                        .filter(|p| !p.2 && tree_z3s.contains(&p.0))
                        .map(|p| !trw.stale_lo.contains(&p.0)),
                ),
            );
            // (Its map tiles the plan draws: one its z6 tiles' ways reach that no built z6 tile
            // draws isn't a target, as the plan's.)
            s.insert("pack", count(&mut mine.iter().filter_map(|t| packs.get(t.as_str()).copied())));
            s.retain(|_, c| c[1] > 0);
            (id.clone(), s)
        })
        .collect()
}

/// The assemblies' versions (their keys): bumped on any change to the bytes of the lo packs an
/// assembly makes from the same z6 tiles' mids. Terrain's 3 (task #929): z3–8 from the mids alone,
/// a quarter outside every region the relief's (terrain::terrain_pack::Fill). 4 (task #975): the sea
/// and below 0 m keep the source's heights.
pub const TERRAIN_LO_V: u32 = 4;
/// Terrain's and slope's targets, each with its key (`key_now`: what its declared reads name,
/// crate::agent::steps), done or not (docs/steps.md §2, Terrain): a z6 tile per z6 tile near the
/// coverage (`coverage_tiles`), an assembly per z3 tile with z6 tiles. `UNKNOWN` (None for slope's)
/// while a target's key can't be worked out (its water digest not made, a dataset or a terrain
/// pack's index unread).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TerrainTargets {
    /// Terrain's z6 tiles ("6/x/y").
    pub terrain: Vec<(String, String)>,
    /// Its assemblies ("3/x/y").
    pub terrain_lo: Vec<(String, String)>,
    /// Slope's z6 tiles ("6/x/y").
    pub slope: Vec<(String, Option<String>)>,
    /// Its assemblies ("3/x/y").
    pub slope_lo: Vec<(String, String)>,
    /// The z6 tiles ("6/x/y") with a terrain hi pack or mid that the coverage has left (no z6 tile):
    /// "none" z6 tiles, whose runs drop them. Not in `terrain`: terrain's assembly
    /// doesn't wait for them (it reads no hi pack).
    #[serde(default)]
    pub terrain_none: Vec<(String, String)>,
    /// The same of slope's hi packs and mids (their z3 tile's slope assembly waits for them, as for
    /// any of its slope z6 tiles left).
    #[serde(default)]
    pub slope_none: Vec<(String, String)>,
    /// The z3 tiles ("3/x/y") with a terrain lo pack that the coverage has left (no z6 tile): "none"
    /// assemblies, whose runs drop it; the root is then made again (its key names
    /// the lo packs).
    #[serde(default)]
    pub terrain_lo_none: Vec<(String, String)>,
    /// The same of slope's lo packs.
    #[serde(default)]
    pub slope_lo_none: Vec<(String, String)>,
    /// Terrain-deep's z10 tiles ("10/x/y": terrain::terrain_deep::targets_in); none while the fine
    /// datasets can't be read (the terrain-hi keys are `UNKNOWN` then, and every z6 tile waits).
    #[serde(default)]
    pub terrain_deep: Vec<(String, String)>,
    /// Of them, those with no data past z12 (terrain::terrain_zoom::hollow: its sources' presence
    /// read finer by the input check, `Measured::hollow`, or cut away by its regions' outlines) and
    /// no output of theirs named (`deep_outputs_named`): no data, never run, and their slope-deep
    /// targets with them (task #842). Kept as
    /// targets keyed as before, so no other key moves: a z6 tile over one reads no deep mid there,
    /// as over a run of it that made none.
    #[serde(default)]
    pub deep_hollow: BTreeSet<String>,
    /// Those with no data past z12 and an output named (an earlier run's, an empty mid at least):
    /// each of their two steps dropped, not run, once its key moves (`hollow_drops`, task #1087),
    /// and settled in `deep_hollow` once nothing of theirs is named.
    #[serde(default)]
    pub deep_hollow_named: BTreeSet<String>,
    /// Slope-deep's, the same z10 tiles.
    #[serde(default)]
    pub slope_deep: Vec<(String, Option<String>)>,
    /// The z10 tiles with a deep pack (a retired one too) and no terrain-deep target, and those with
    /// a slope deep pack or deep mid and no slope-deep target: "none" targets, whose runs drop them.
    #[serde(default)]
    pub terrain_deep_none: Vec<(String, String)>,
    #[serde(default)]
    pub slope_deep_none: Vec<(String, String)>,
    /// The slope-hi targets whose slope reads a tile of the terrain's root (z0–2: an edge
    /// neighbour's ancestor where its z3 tile has no lo pack, `slope_reads`): those alone wait for
    /// the root while it's stale (`idents::root_tiles`); the rest read nothing of it (slope-deep,
    /// its deep tiles' fallback within the deep levels, never).
    #[serde(default)]
    pub reads_root: BTreeSet<String>,
}

/// The z3 tile ("3/x/y") of a z6 tile ("6/x/y"), or of a finer one (a deep target's "10/x/y").
pub fn z3_of(piece: &str) -> Option<String> {
    TileId::parse(piece).filter(|u| u.z >= 6).map(|u| format!("3/{}/{}", u.x >> (u.z - 3), u.y >> (u.z - 3)))
}

/// Terrain's and slope's targets (`TerrainTargets`) for the coverage and the build manifest `m`;
/// `tiles`, the terrain packs' indexes the slope z6 tiles' keys read.
pub fn terrain_slope_targets(x: &KeyCtx) -> TerrainTargets {
    match x.memo {
        Some(memo) => memo.terrain.get_or_init(|| terrain_slope_targets_kept(x)).clone(),
        None => terrain_slope_targets_kept(x),
    }
}

/// `terrain_slope_targets`, kept by `x.tiles` while every key is told.
fn terrain_slope_targets_kept(x: &KeyCtx) -> TerrainTargets {
    let (cov, m, tiles) = (x.cov, x.m.whole(), x.tiles);
    // (Kept by `tiles` with what they're worked out from: the coverage's shapes, the terrain packs
    // and the mids by content, the basemap. A plan works them out again only when one changes; not
    // kept while a slope z6 tile's key can't be told.)
    let named = |prefix: &str| m.under(&prefix).map(|(l, c)| format!("{l}={c}")).collect::<Vec<_>>().join(",");
    let from = h(&[
        &cov.version(),
        &named("layers/terrain/"),
        &named("layers/slope/"),
        &named("work/terrain-mid/"),
        &named("work/slope-mid/"),
        &named(terrain::slope_pack::DEEP_MID_PREFIX),
        &named(terrain::terrain_deep::MID_PREFIX),
        &named(codecs::terrain_water::IDX_PREFIX),
        &terrain::terrain_pack::water_source_pin(m).unwrap_or_default(),
        // (The elevation index, and of the sources only the geoids the terrain reads:
        // terrain::terrain_resume::inputs. The index named while the geoids can't be read too.)
        &match tiles.geoid(m) {
            Some(g) => terrain::terrain_resume::inputs(m, &g).join("\n"),
            None => format!("{}\ngeoid unread", terrain::terrain_resume::inputs(m, &[]).join("\n")),
        },
    ]);
    // (A shadow plan's targets are its own: read where the plan keeps them, never kept there, its
    // keys being what it checks. The terrain's and slope's keys served by them aren't derived:
    // docs/incremental-planning.md §4.1.)
    if x.shadow() {
        return match tiles.memo_found("terrain-targets", &from).map(|json| serde_json::from_str(&json)) {
            Some(Ok(t)) => t,
            _ => terrain_slope_targets_made(x),
        };
    }
    let made = std::cell::RefCell::new(None);
    let kept = tiles.memo("terrain-targets", &from, || {
        let t = terrain_slope_targets_made(x);
        let whole = t.slope.iter().chain(&t.slope_deep).all(|(_, k)| k.is_some())
            && !t.terrain.iter().chain(&t.terrain_lo).chain(&t.terrain_deep).any(|(_, k)| k == UNKNOWN);
        let json = serde_json::to_string(&t).unwrap_or_default();
        *made.borrow_mut() = Some(t);
        if whole {
            Ok(json)
        } else {
            Err(Unread("a slope z6 tile's key, or the water or declared sources a terrain target reads".into()))
        }
    });
    match (made.into_inner(), kept) {
        (Some(t), _) => t,
        (None, Ok(json)) => serde_json::from_str(&json).unwrap_or_else(|_| terrain_slope_targets_made(x)),
        (None, Err(_)) => terrain_slope_targets_made(x),
    }
}

/// `terrain_slope_targets`, worked out: which targets there are, and which are "none" (one the
/// coverage left, listed to drop its outputs), each keyed (`key_now`).
pub fn terrain_slope_targets_made(x: &KeyCtx) -> TerrainTargets {
    let (cov, m, tiles) = (x.cov, x.m.whole(), x.tiles);
    let key = |step: &str, t: &str| key_now(step, t, false, x);
    let none = |step: &str, t: &str| (t.to_string(), key_now(step, t, true, x));
    let mut out = TerrainTargets::default();
    let near = coverage_tiles(cov);
    for (q, ts) in &near {
        let qs = format!("3/{}/{}", q.0, q.1);
        for &(tx, ty) in ts {
            let t = format!("6/{tx}/{ty}");
            out.terrain.push((t.clone(), key("terrain-hi", &t)));
            out.slope.push((t.clone(), super::steps::derived_key("slope-hi", &t, x)));
            if reads_root((6, tx, ty), m, tiles) {
                out.reads_root.insert(t.clone());
            }
        }
        out.terrain_lo.push((qs.clone(), key("terrain-lo", &qs)));
        out.slope_lo.push((qs.clone(), key("slope-lo", &qs)));
    }
    // The z6 tiles the coverage has left with a hi pack or a mid still named: "none" z6 tiles.
    let pieces: BTreeSet<(u32, u32)> = near.values().flatten().copied().collect();
    let left = |step: &str, prefixes: [&str; 2]| -> Vec<(String, String)> {
        let mut ts: BTreeSet<(u32, u32)> = BTreeSet::new();
        for p in prefixes {
            ts.extend(
                m.under(&p).filter_map(|(l, _)| TileId::parse(&l[p.len()..])).filter(|u| u.z == 6).map(|u| (u.x, u.y)),
            );
        }
        ts.into_iter().filter(|t| !pieces.contains(t)).map(|(x, y)| none(step, &format!("6/{x}/{y}"))).collect()
    };
    out.terrain_none = left("terrain-hi", ["layers/terrain/hi/", "work/terrain-mid/"]);
    out.slope_none = left("slope-hi", ["layers/slope/hi/", "work/slope-mid/"]);
    // The deep levels: a terrain-deep and a slope-deep target per z10 tile where a fine dataset goes
    // past the base's zoom, keyed on what each reads; none while the fine datasets can't be read
    // (every terrain-hi key is `UNKNOWN` then: the z6 tiles wait).
    let mut deep: BTreeSet<(u32, u32)> = BTreeSet::new();
    if let Some(d) = tiles.deep(m, cov) {
        for &p in &pieces {
            for &t in d.targets_in(p).iter() {
                deep.insert(t);
                let ts = format!("{}/{}/{}", terrain::terrain_deep::PACK_Z, t.0, t.1);
                if terrain::terrain_zoom::hollow(&d.sets, t.0, t.1) {
                    match deep_outputs_named(m, t) {
                        false => out.deep_hollow.insert(ts.clone()),
                        true => out.deep_hollow_named.insert(ts.clone()),
                    };
                }
                out.terrain_deep.push((ts.clone(), key("terrain-deep", &ts)));
                out.slope_deep.push((ts.clone(), super::steps::derived_key("slope-deep", &ts, x)));
            }
        }
    }
    let deep_left = |step: &str, of: &dyn Fn(&str) -> Option<(u32, u32)>, prefixes: &[&str]| -> Vec<(String, String)> {
        let mut ts: BTreeSet<(u32, u32)> = BTreeSet::new();
        for p in prefixes {
            ts.extend(m.under(&p).filter_map(|(l, _)| of(l)));
        }
        ts.into_iter()
            .filter(|t| !deep.contains(t))
            .map(|(x, y)| none(step, &format!("{}/{x}/{y}", terrain::terrain_deep::PACK_Z)))
            .collect()
    };
    out.terrain_deep_none = deep_left(
        "terrain-deep",
        &|l| terrain::terrain_deep::pack_tile(l).or_else(|| terrain::terrain_deep::mid_tile(l)),
        &[terrain::terrain_deep::PREFIX, terrain::terrain_deep::RETIRED, terrain::terrain_deep::MID_PREFIX],
    );
    out.slope_deep_none = deep_left(
        "slope-deep",
        &|l| terrain::slope_pack::deep_tile(l).or_else(|| terrain::slope_pack::deep_mid_tile(l)),
        &[terrain::slope_pack::DEEP_PREFIX, terrain::slope_pack::DEEP_MID_PREFIX],
    );
    // The z3 tiles the coverage has left with a lo pack still named: "none" assemblies.
    let lo_left = |layer: &str| -> Vec<(String, String)> {
        let p = format!("layers/{layer}/lo/");
        m.under(&p)
            .filter_map(|(l, _)| TileId::parse(&l[p.len()..]))
            .filter(|u| u.z == 3 && !near.contains_key(&(u.x, u.y)))
            .map(|u| none(&format!("{layer}-lo"), &format!("3/{}/{}", u.x, u.y)))
            .collect()
    };
    out.terrain_lo_none = lo_left("terrain");
    out.slope_lo_none = lo_left("slope");
    out
}

/// Whether the manifest `m` names any output of z10 tile `t`'s deep targets: its terrain deep pack
/// (a retired one too), its deep mid, its slope deep pack or slope deep mid. A target with no data
/// past z12 is settled unrun only without them (`TerrainTargets::deep_hollow`): its z6 tile's runs
/// read every mid named (terrain::terrain_deep::read_mids, terrain::slope_pack::read_deep_mid), each checked
/// to be of the terrain's and the slope's version now, so one an earlier run left, never written
/// again, would fail them once a version moves; with one its steps drop them once their keys move
/// (`hollow_drops`), and what reads them waits for that.
pub fn deep_outputs_named<'m>(m: impl Manifest<'m>, t: (u32, u32)) -> bool {
    !terrain::terrain_deep::named_under(m, terrain::terrain_deep::PACK_Z, t.0, t.1).is_empty()
        || m.contains_key(&terrain::terrain_deep::mid_logical(t.0, t.1))
        || m.contains_key(&terrain::slope_pack::deep_logical(t.0, t.1))
        || m.contains_key(&terrain::slope_pack::deep_mid_logical(t.0, t.1))
}

/// `tt` with its hollow deep targets that have an output named (`TerrainTargets::deep_hollow_named`)
/// keyed as drops (`steps::none_key`) where `done` doesn't hold their key: each of terrain-deep and
/// slope-deep whose record isn't its key now (a version or what it reads moved, or no record) drops
/// its outputs, reading nothing (scenic-build drops a hollow target as one no target any more),
/// where a run would take minutes to write an empty mid again (task #1087: 231-327 s each). One
/// recorded under its key keeps its outputs, current as they are (a mid of the versions now); one
/// recorded under its "none" key is current as a drop, its outputs gone (the target then in
/// `deep_hollow`). One whose key can't be told now (`UNKNOWN`, slope-deep's None) waits as any
/// target does, so a key unread for a moment never drops outputs that may be current. `tt` itself,
/// not a copy, when no key moves.
pub fn hollow_drops<'a>(tt: &'a TerrainTargets, done: &Keys) -> std::borrow::Cow<'a, TerrainTargets> {
    let moved = |t: &String, k: Option<&String>, rec: &BTreeMap<String, String>| {
        tt.deep_hollow_named.contains(t) && k.is_some_and(|k| k != UNKNOWN && rec.get(t) != Some(k))
    };
    let td: Vec<usize> = (0..tt.terrain_deep.len())
        .filter(|&i| moved(&tt.terrain_deep[i].0, Some(&tt.terrain_deep[i].1), &done.terrain_deep))
        .collect();
    let sd: Vec<usize> = (0..tt.slope_deep.len())
        .filter(|&i| moved(&tt.slope_deep[i].0, tt.slope_deep[i].1.as_ref(), &done.slope_deep))
        .collect();
    if td.is_empty() && sd.is_empty() {
        return std::borrow::Cow::Borrowed(tt);
    }
    let none = |step: &str, t: &str| super::steps::none_key(step, t).expect("its versions declared");
    let mut out = tt.clone();
    for i in td {
        let (t, k) = &mut out.terrain_deep[i];
        *k = none("terrain-deep", t);
    }
    for i in sd {
        let (t, k) = &mut out.slope_deep[i];
        *k = Some(none("slope-deep", t));
    }
    std::borrow::Cow::Owned(out)
}

/// Whether `key` is target `t` of `step`'s "none" key (`steps::none_key`): a drop, its run dropping
/// its packs and reading nothing (scenic-build's `run_drop`, agentcore::needs::DROPS).
pub fn is_none_key(step: &str, t: &str, key: &str) -> bool {
    super::steps::none_key(step, t).as_deref() == Some(key)
}

/// A terrain target's key while the water it reads isn't worked out (the `terrain-water` job hasn't
/// made its digest yet, or the digests can't be read now): it's neither current nor made, and its
/// z3 tile waits (`terrain_work`).
pub const UNKNOWN: &str = "?";

/// The terrain-water job's version (`terrain_water_work`): bumped with any change to the digests it
/// makes (codecs::terrain_water::tiles_digest), which changes every depth key.
pub const TERRAIN_WATER_V: u32 = 1;

/// The water depth target `t` ("depth 6/x/y", "depth 3/x/y") reads, as its key names it: "water
/// <digest>" from the water source's digests (`idx`, pinned `pin`) made from `from`
/// (`depth_water_reads`); "-" without a water source (none read); None while its digest isn't
/// there.
pub fn water_key(
    pin: Option<&str>,
    idx: Option<&codecs::terrain_water::WaterIdx>,
    t: &str,
    from: &str,
) -> Option<String> {
    match pin {
        None => Some("-".into()),
        Some(_) => idx?.get(t, from).map(|d| format!("water {TERRAIN_WATER_V} {d}")),
    }
}

/// The terrain-water job (one, "terrain-water"): the water source's digests of what the depth's
/// targets read (`depth_water_wants`), when its digests' file lacks one of them (the source new, or
/// the coverage grown); keyed on its version, the source's pin and what's wanted. None with nothing
/// lacking, no water source, the depth's sources unread, or once run for the same.
pub fn terrain_water_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (cov, m, tiles) = (x.cov, x.m.whole(), x.tiles);
    let pin = terrain::terrain_pack::water_source_pin(m)?;
    let wants = depth_water_wants(cov, &tiles.depth(m)?);
    let idx = tiles.water_idx(m, &pin);
    if wants.iter().all(|(t, from)| idx.is_some_and(|w| w.get(t, from).is_some())) {
        return None;
    }
    // (A file the manifest names that can't be read now isn't made again for it: its targets wait.)
    if m.contains_key(&codecs::terrain_water::idx_logical(&pin)) && idx.is_none() {
        return None;
    }
    let k = world_key("terrain-water", x)?;
    (done.lo.get("terrain-water").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "terrain-water".into(), targets: vec![("terrain-water".into(), k)] })
}

/// The pyramids-fill step's z6 tiles (terrain::pyramids): each near the coverage (`coverage_tiles`)
/// that a declared pyramid read tile by tile meets (its accepted cover) and that makes hi tiles or has
/// terrain-deep targets, with its key (`key_now`); `UNKNOWN` while the fine datasets it reads aren't
/// worked out.
/// None while the declared elevation datasets can't be read now; none without them.
pub fn pyramids_targets(x: &KeyCtx) -> Option<Vec<(String, String)>> {
    use inputs::dem::declared::Data;
    let (cov, m, tiles) = (x.cov, x.m.whole(), x.tiles);
    let Some(e) = tiles.elevation(m).ok()? else { return Some(Vec::new()) };
    let pyr: Vec<_> = e
        .iter()
        .filter(|(a, _)| matches!(&a.declaration.data, Data::Tiles { every_zoom: false, .. }))
        .cloned()
        .collect();
    if pyr.is_empty() {
        return Some(Vec::new());
    }
    let deep = tiles.deep(m, cov)?;
    let mut out = Vec::new();
    for &(tx, ty) in coverage_tiles(cov).values().flatten() {
        if inputs::dem::declared::meeting(&pyr, roadcore::geo::tile_box(6, tx, ty)).is_empty() {
            continue;
        }
        // (One making no hi tile and no deep target wants nothing: no job.)
        if !terrain::terrain_pack::makes_hi(cov, &deep.sets, (tx, ty)) && deep.targets_in((tx, ty)).is_empty() {
            continue;
        }
        out.push((format!("6/{tx}/{ty}"), false));
    }
    Some(keyed_now("pyramids-fill", out, x))
}

/// The pyramids-fill work (the lead's): its z6 tiles whose recorded key isn't their key now (one
/// `UNKNOWN` waits), all of them for the forecast; its job takes the first alone (`job_of`).
pub fn pyramids_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let targets: Vec<(String, String)> = pyramids_targets(x)?
        .into_iter()
        .filter(|(t, k)| k != UNKNOWN && done.pyramids_fill.get(t) != Some(k))
        .collect();
    (!targets.is_empty()).then(|| Work { step: "pyramids-fill".into(), targets })
}

/// The job made of planned work `w`: a pyramids-fill job is its first z6 tile alone (task #823: one
/// job of twenty, 5,000 s each, held the lead's fetch for a day, its progress and its recovery a
/// whole job's), the next planned once that one's recorded, so one fill runs at a time and holds
/// GSI to one fetcher's limit (buildstore::fetch); the rest whole.
pub fn job_of(mut w: Work) -> Work {
    if w.step == "pyramids-fill" {
        w.targets.truncate(1);
    }
    w
}

/// The terrain tiles a slope pyramid of `top` reads (a slope-hi z6 tile's, its z10 tiles' deep
/// mids' subtrees left out; a slope-deep z10 tile's), as
/// key lines "z/x/y xxh3" ("-" for one none of its packs has), kept by `tiles` with the packs they
/// can be in.
pub fn slope_tile_lines<'m>(
    top: (u8, u32, u32),
    m: impl Manifest<'m>,
    tiles: &TerrainTiles,
) -> Result<Vec<String>, Unread> {
    let (z, x, y) = top;
    let (from, skip) = if z == 6 {
        let skip: BTreeSet<(u32, u32)> =
            terrain::slope_pack::deep_mids_under(m, (x, y)).into_iter().map(|(f, _)| f).collect();
        (slope_piece_from((x, y), m), skip)
    } else {
        (slope_deep_from((x, y), m), BTreeSet::new())
    };
    let v = tiles.memo(&format!("slope tiles {z}/{x}/{y}"), &from, || {
        Ok(read_lines(&slope_reads(top, m, tiles, &skip)?).join("\n"))
    })?;
    Ok(v.lines().map(str::to_string).collect())
}

/// The root's tiles (z0–2) a slope pyramid of `top` reads by content (`slope_tile_lines`); none
/// while they can't be read (its key waits then anyway).
pub fn root_tile_lines<'m>(top: (u8, u32, u32), m: impl Manifest<'m>, tiles: &TerrainTiles) -> Vec<String> {
    slope_tile_lines(top, m, tiles)
        .unwrap_or_default()
        .into_iter()
        .filter(|l| l.split('/').next().and_then(|z| z.parse::<u8>().ok()).is_some_and(|z| z < store::catalogue::LO_Z))
        .collect()
}

/// Whether a slope pyramid of `top` reads a tile of the terrain's root (`root_tile_lines`).
fn reads_root<'m>(top: (u8, u32, u32), m: impl Manifest<'m>, tiles: &TerrainTiles) -> bool {
    !root_tile_lines(top, m, tiles).is_empty()
}

/// Terrain tiles read (`slope_reads`), as a key's lines.
fn read_lines(reads: &[Option<Tile>]) -> Vec<String> {
    reads.iter().map(|r| r.map_or("-".to_string(), |(z, x, y, h)| format!("{z}/{x}/{y} {h:016x}"))).collect()
}

/// What slope-hi z6 tile `t`'s reads (`slope_reads`) are worked out from, as a digest, for
/// `TerrainTiles::memo`: the content names of the packs they can be in (its own and its edge
/// neighbours' hi packs, their z3 tiles' lo packs, the root), of its z10 tiles' deep mids and of
/// those z10 tiles' terrain deep packs (their z13 tiles, whose quadrants the mids hold).
pub fn slope_piece_from<'m>(t: (u32, u32), m: impl Manifest<'m>) -> String {
    let get = |l: &str| m.get(l).map(String::as_str).unwrap_or("-").to_string();
    let mut packs: BTreeSet<String> = BTreeSet::new();
    for (x, y) in std::iter::once(t).chain(edge_neighbours(6, t.0, t.1)) {
        packs.insert(get(&format!("layers/terrain/hi/6-{x}-{y}")));
        packs.insert(get(&format!("layers/terrain/lo/3-{}-{}", x >> 3, y >> 3)));
    }
    packs.insert(get("layers/terrain/root/0-0-0"));
    for ((x, y), c) in terrain::slope_pack::deep_mids_under(m, t) {
        packs.insert(format!("{x}/{y}={c}"));
        packs.insert(format!("{x}/{y} {}", get(&terrain::terrain_deep::pack_logical(x, y))));
    }
    let from = format!(
        "{}\n{}",
        get(&format!("layers/terrain/hi/6-{}-{}", t.0, t.1)),
        packs.into_iter().collect::<Vec<_>>().join(",")
    );
    store::naming::hash16(from.as_bytes())
}

/// What slope-deep z10 tile `t`'s reads are worked out from, as a digest: the content names of the
/// packs they can be in, its and its edge neighbours' terrain deep packs (a deep tile's fallback
/// stays within the deep levels: terrain::slope_pack::fallback_floor).
pub fn slope_deep_from<'m>(t: (u32, u32), m: impl Manifest<'m>) -> String {
    let get = |l: &str| m.get(l).map(String::as_str).unwrap_or("-").to_string();
    let packs: BTreeSet<String> = std::iter::once(t)
        .chain(edge_neighbours(terrain::terrain_deep::PACK_Z, t.0, t.1))
        .map(|(x, y)| format!("{x}/{y}={}", get(&terrain::terrain_deep::pack_logical(x, y))))
        .collect();
    store::naming::hash16(packs.into_iter().collect::<Vec<_>>().join(",").as_bytes())
}

/// The tiles west, east, north and south of (z, x, y) (x wrapping, none past the poles), as
/// terrain::slope_pack::slope_tile reads them.
pub fn edge_neighbours(z: u8, x: u32, y: u32) -> Vec<(u32, u32)> {
    let n = 1u32 << z;
    let mut v = vec![((x + n - 1) % n, y), ((x + 1) % n, y)];
    if y > 0 {
        v.push((x, y - 1));
    }
    if y + 1 < n {
        v.push((x, y + 1));
    }
    v
}

/// The terrain tiles a slope pyramid of tile `top` (a slope-hi z6 tile's, or a slope-deep z10
/// tile's) can read, by content, sorted, without repeats (None: one reading no tile). It works out
/// the tiles terrain::slope_pack's runs do: under a z6 tile the terrain tiles under it (z9–12) and the
/// z13 tiles of its z10 tiles `skip` (their slope-deep runs' quadrants, taken in as made: their
/// tiles in those z10 tiles' terrain deep packs), with their ancestors up to it; under a z10 tile its
/// terrain deep pack's tiles (z13–16) and their ancestors up to z13. Of those, each finest one and
/// each its children don't all cover (none of `skip`'s z13 tiles) reads its own terrain and that of
/// the tiles west, east, north and south of it, at its zoom (Horn's method's border), each resolved
/// as terrain::slope_pack::Terrain resolves it, the tile or its nearest ancestor down to
/// terrain::slope_pack::fallback_floor (`TerrainTiles::resolve`): the tiles along its edges in its
/// neighbours' packs, others' z3 tiles' and the root too, but a deep tile's within the deep packs.
/// (A stored tile that doesn't decode reads as its ancestor: named by its own content here.)
pub fn slope_reads<'m>(
    top: (u8, u32, u32),
    m: impl Manifest<'m>,
    tiles: &TerrainTiles,
    skip: &BTreeSet<(u32, u32)>,
) -> Result<Vec<Option<Tile>>, Unread> {
    let (tz, tx, ty) = top;
    let (pz, fz, mz) = (terrain::terrain_deep::PACK_Z, terrain::terrain_deep::FIRST_Z, terrain::terrain_deep::MAX_Z);
    let mut r = tiles.reader(m);
    let mut set: BTreeSet<(u8, u32, u32)> = BTreeSet::new();
    // (Under a z10 tile, its deep tiles' ancestors down to z13 alone: its run makes no z10–12.)
    if tz < pz {
        set.insert(top);
    }
    let up_to = if tz == pz { fz } else { tz };
    let mut with = |z: u8, x: u32, y: u32| {
        for dz in 0..=(z - up_to) {
            set.insert((z - dz, x >> dz, y >> dz));
        }
    };
    if tz < pz {
        for z in 9.max(tz + 1)..=terrain::slope_pack::HI_MAX {
            let s = 1u32 << (z - tz);
            for x in tx * s..(tx + 1) * s {
                for y in ty * s..(ty + 1) * s {
                    if r.hash(z, x, y)?.is_some() {
                        with(z, x, y);
                    }
                }
            }
        }
    }
    let mut taken: BTreeSet<(u32, u32)> = BTreeSet::new();
    let deep_under = |(x, y): (u32, u32)| (x >> (pz - tz), y >> (pz - tz)) == (tx, ty);
    for f in
        std::iter::once((tx, ty)).filter(|_| tz == pz).chain(skip.iter().copied().filter(|&f| tz < pz && deep_under(f)))
    {
        for (z, x, y) in r.deep_in(f)? {
            if (fz..=mz).contains(&z) {
                if tz < pz {
                    // (Its quadrant taken in: none of its subtree is worked out here.)
                    let k = z - fz;
                    taken.insert((x >> k, y >> k));
                    with(fz, x >> k, y >> k);
                } else {
                    with(z, x, y);
                }
            }
        }
    }
    let mut read: BTreeSet<(u8, u32, u32)> = BTreeSet::new();
    for &(z, x, y) in &set {
        if z == fz && taken.contains(&(x, y)) {
            continue;
        }
        let full = z < mz && (0..4u32).all(|k| set.contains(&(z + 1, 2 * x + (k & 1), 2 * y + (k >> 1))));
        if !full {
            read.insert((z, x, y));
            read.extend(edge_neighbours(z, x, y).into_iter().map(|(a, b)| (z, a, b)));
        }
    }
    let mut out: BTreeSet<Option<Tile>> = BTreeSet::new();
    for (z, x, y) in read {
        out.insert(r.resolve(z, x, y)?);
    }
    Ok(out.into_iter().collect())
}

/// Terrain's and slope's work as the plan lists it (`terrain_slope_targets`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TerrainWork {
    /// Terrain's z6 tiles to make: those stale, and those current without a mid (in the manifest, or
    /// in a hand-off waiting to be merged) in a z3 tile whose assembly will run (it's stale, or a
    /// z6 tile of it is): made again as they are, expected the same; and the "none" z6 tiles not yet
    /// run (`TerrainTargets::terrain_none`), last.
    pub terrain: Vec<(String, String)>,
    /// Its assemblies that can run: stale, every z6 tile of theirs current with its mid; and the
    /// "none" assemblies not yet run (`TerrainTargets::terrain_lo_none`), whenever, last.
    pub terrain_lo: Vec<(String, String)>,
    /// Slope's z6 tiles that can run: stale, their key known, none of the targets they read left
    /// (crate::agent::steps' declaration: their own and edge neighbours' terrain-hi, those z3 tiles'
    /// terrain-lo, their z10 tiles' slope-deep); and the "none" z6 tiles not yet run
    /// (`TerrainTargets::slope_none`), whenever, last.
    pub slope: Vec<(String, String)>,
    /// Its assemblies that can run: stale, none of the targets they read left (their z6 tiles'
    /// slope-hi, their own and edge neighbours' terrain-lo); and the "none" assemblies not yet run
    /// (`TerrainTargets::slope_lo_none`), whenever, last.
    pub slope_lo: Vec<(String, String)>,
    /// The terrain's root when stale and every terrain-lo assembly is done (its readiness: it reads
    /// them all), made in the terrain stage so the slope that reads it waits for it
    /// (docs/readiness.md decision 2).
    pub terrain_root: Vec<(String, String)>,
    /// Terrain-deep's z10 tiles that can run: every stale one whose key is known, from the start (it
    /// reads no built tiles: its base is made from the pool); and the "none" ones not yet run.
    pub terrain_deep: Vec<(String, String)>,
    /// Slope-deep's z10 tiles that can run: stale, their key known, none of the targets they read
    /// left (their own and edge neighbours' terrain-deep, those tiles' z6 terrain-hi and z3
    /// terrain-lo), however much other terrain their z3 tile has left (task #864); and the "none"
    /// ones not yet run, whenever.
    pub slope_deep: Vec<(String, String)>,
    /// The stale terrain-deep and slope-deep targets, "none" ones too, runnable or not.
    pub terrain_deep_left: BTreeSet<String>,
    pub slope_deep_left: BTreeSet<String>,
    /// The current z6 tiles without a mid nothing else makes (recorded without one by an earlier
    /// re-keying): their mids made in idle time, after all other work, expected the same:
    /// terrain's in z3 tiles whose assembly won't run, slope's all.
    pub backfill: Vec<Work>,
    /// The z3 tiles whose terrain is to be made: a z6 tile stale or wanted for its mid, the assembly
    /// stale, or a deep target stale (what the z6 tiles' roads and peaks there wait for, and their
    /// regions: a z6 tile's roads read the deep tiles under them; not the slope's, which waits for
    /// what each target reads).
    pub terrain_left: BTreeSet<String>,
    /// What a region lacks before it's published, runnable or not: the stale z6 tiles, by target, and
    /// the stale assemblies, by z3 tile; and the z3 tiles with either, of slope.
    pub terrain_pieces_left: BTreeSet<String>,
    pub terrain_lo_left: BTreeSet<String>,
    pub slope_pieces_left: BTreeSet<String>,
    pub slope_lo_left: BTreeSet<String>,
    pub slope_left: BTreeSet<String>,
    /// The steps with stale targets held for other steps' targets, each with what it waits for
    /// (`Planned::held`, from their readiness).
    pub held: Vec<(&'static str, String)>,
    /// Those `_left` sets by step: what a target reading them waits for (crate::agent::steps::View).
    pub left: Left,
}

/// Terrain's and slope's work (`TerrainWork`) for their targets `tt`, the manifest `m` and what was
/// done (with the hand-offs waiting to be merged: a z6 tile current by one of them has its mid
/// there, not in `m`, until it's merged).
pub fn terrain_work(tt: &TerrainTargets, x: &KeyCtx, done: &Keys) -> TerrainWork {
    let m = x.m.whole();
    // (A hollow deep target with outputs named is dropped once its key moves: `hollow_drops`.)
    let tt = &*hollow_drops(tt, done);
    let has_mid = |mid: &dyn Fn(u32, u32) -> String, t: &str| {
        TileId::parse(t).is_some_and(|u| m.contains_key(&mid(u.x, u.y)) || done.handed.contains(&mid(u.x, u.y)))
    };
    let tmid = |x, y| terrain::terrain_pack::mid_logical(x, y);
    let smid = |x, y| terrain::slope_pack::mid_logical(x, y);
    let mut w = TerrainWork::default();
    // Terrain.
    // (A target whose key isn't known yet, UNKNOWN, is neither current nor made: its z3 tile waits.)
    let current = |t: &str, k: &str| k != UNKNOWN && done.terrain_hi.get(t).map(String::as_str) == Some(k);
    // (A "none" z6 tile, the coverage gone from its z6 tile, counts as one left until its run has
    // dropped its hi pack and mid: the z6 tiles reading its tiles wait for it.)
    w.terrain_pieces_left =
        tt.terrain.iter().chain(&tt.terrain_none).filter(|(t, k)| !current(t, k)).map(|p| p.0.clone()).collect();
    let lo_none: Vec<(String, String)> =
        tt.terrain_lo_none.iter().filter(|(q, k)| done.terrain_lo.get(q) != Some(k)).cloned().collect();
    w.terrain_lo_left = tt
        .terrain_lo
        .iter()
        .filter(|(q, k)| k == UNKNOWN || done.terrain_lo.get(q) != Some(k))
        .map(|l| l.0.clone())
        .chain(lo_none.iter().map(|l| l.0.clone()))
        .collect();
    let changing: BTreeSet<String> =
        w.terrain_lo_left.iter().cloned().chain(w.terrain_pieces_left.iter().filter_map(|t| z3_of(t))).collect();
    let mut idle = Vec::new();
    for (t, k) in &tt.terrain {
        let needs_mid = current(t, k) && !has_mid(&tmid, t);
        if k == UNKNOWN {
            continue;
        }
        if !current(t, k) || (needs_mid && z3_of(t).is_some_and(|q| changing.contains(&q))) {
            w.terrain.push((t.clone(), k.clone()));
        } else if needs_mid {
            idle.push((t.clone(), k.clone()));
        }
    }
    w.terrain.extend(tt.terrain_none.iter().filter(|(t, k)| !current(t, k)).cloned());
    // (An assembly reads its z6 tiles' mids (not a "none" z6 tile's): one is left until it's
    // current with its mid, made again for it if need be. What reads the packs waits only for
    // those stale: a z6 tile made again for its mid alone keeps its packs.)
    w.left.set("terrain-hi", w.terrain_pieces_left.iter().cloned());
    w.left.mids.insert(
        "terrain-hi",
        tt.terrain.iter().filter(|(t, k)| !(current(t, k) && has_mid(&tmid, t))).map(|p| p.0.clone()).collect(),
    );
    let mut lo_held = Vec::new();
    let mut worked = Worked::new(&w.left);
    for (q, k) in &tt.terrain_lo {
        if k == UNKNOWN || !w.terrain_lo_left.contains(q) {
            continue;
        }
        if worked.ready("terrain-lo", q) {
            w.terrain_lo.push((q.clone(), k.clone()));
        } else if w.terrain_pieces_left.iter().any(|t| z3_of(t).as_deref() == Some(q)) {
            lo_held.push(q.as_str());
        }
    }
    if let Some(n) = held_note("terrain-lo", lo_held, &mut worked) {
        w.held.push(("terrain-lo", n));
    }
    // (A "none" assembly reads nothing: it runs whenever, its z3 tile left until it has.)
    w.terrain_lo.extend(lo_none);
    // The deep levels: from the start (their base is made from the pool, no built tile read), each
    // z3 tile with one left waiting like one with terrain-hi left.
    // (A target with no data past z12 is settled unrun: none waits for it, `TerrainTargets::deep_hollow`.)
    let dcurrent = |t: &str, k: &str| {
        tt.deep_hollow.contains(t) || (k != UNKNOWN && done.terrain_deep.get(t).map(String::as_str) == Some(k))
    };
    w.terrain_deep_left = tt
        .terrain_deep
        .iter()
        .chain(&tt.terrain_deep_none)
        .filter(|(t, k)| !dcurrent(t, k))
        .map(|p| p.0.clone())
        .collect();
    w.terrain_deep = tt
        .terrain_deep
        .iter()
        .chain(&tt.terrain_deep_none)
        .filter(|(t, k)| k != UNKNOWN && !dcurrent(t, k))
        .cloned()
        .collect();
    // (A target whose key can't be told yet (`UNKNOWN`) is offered to no one: it's held for what
    // its key reads, said so (task #965: 4,222 terrain-deep targets waited with no word of it).)
    let unknown = |ts: &[(String, String)]| ts.iter().filter(|(_, k)| k == UNKNOWN).count();
    let unknowns = [
        ("terrain-hi", unknown(&tt.terrain)),
        ("terrain-lo", unknown(&tt.terrain_lo)),
        ("terrain-deep", unknown(&tt.terrain_deep)),
    ];
    for (step, n) in unknowns.into_iter().filter(|(_, n)| *n > 0) {
        w.held.push((step, format!("{n} wait for what their keys read (the declared sources, unread now)")));
    }
    w.terrain_left = changing;
    w.terrain_left.extend(w.terrain_deep_left.iter().filter_map(|t| z3_of(t)));
    // (A z6 tile over a deep target waits for it: its z12 tiles there are its deep mid's means, its
    // declared read (task #929). A "none" z6 tile reads nothing.)
    w.left.set("terrain-deep", w.terrain_deep_left.iter().cloned());
    let mut hi_held: Vec<String> = Vec::new();
    let mut worked = Worked::new(&w.left);
    w.terrain.retain(|(t, k)| {
        let ok = is_none_key("terrain-hi", t, k) || worked.ready("terrain-hi", t);
        if !ok {
            hi_held.push(t.clone());
        }
        ok
    });
    if let Some(n) = held_note("terrain-hi", hi_held.iter().map(String::as_str), &mut worked) {
        w.held.push(("terrain-hi", n));
    }
    if !idle.is_empty() {
        w.backfill.push(Work { step: "terrain-hi".into(), targets: idle });
    }
    // Slope.
    let scurrent = |t: &str, k: &Option<String>| k.as_ref().is_some_and(|k| done.slope_hi.get(t) == Some(k));
    let snone: Vec<(String, String)> =
        tt.slope_none.iter().filter(|(t, k)| done.slope_hi.get(t) != Some(k)).cloned().collect();
    w.slope_pieces_left = tt
        .slope
        .iter()
        .filter(|(t, k)| !scurrent(t, k))
        .map(|p| p.0.clone())
        .chain(snone.iter().map(|p| p.0.clone()))
        .collect();
    let slo_none: Vec<(String, String)> =
        tt.slope_lo_none.iter().filter(|(q, k)| done.slope_lo.get(q) != Some(k)).cloned().collect();
    w.slope_lo_left = tt
        .slope_lo
        .iter()
        .filter(|(q, k)| done.slope_lo.get(q) != Some(k))
        .map(|l| l.0.clone())
        .chain(slo_none.iter().map(|l| l.0.clone()))
        .collect();
    // (Slope-deep: its z10 tiles' parts of the pyramid, which their z6 tiles' slope-hi runs take in.)
    let sdcurrent = |t: &str, k: &Option<String>| {
        tt.deep_hollow.contains(t) || k.as_ref().is_some_and(|k| done.slope_deep.get(t) == Some(k))
    };
    let sdnone: Vec<(String, String)> =
        tt.slope_deep_none.iter().filter(|(t, k)| done.slope_deep.get(t) != Some(k)).cloned().collect();
    w.slope_deep_left = tt
        .slope_deep
        .iter()
        .filter(|(t, k)| !sdcurrent(t, k))
        .map(|p| p.0.clone())
        .chain(sdnone.iter().map(|p| p.0.clone()))
        .collect();
    w.slope_left = w
        .slope_lo_left
        .iter()
        .cloned()
        .chain(w.slope_pieces_left.iter().chain(&w.slope_deep_left).filter_map(|t| z3_of(t)))
        .collect();
    // (Each slope target waits for exactly what it reads, its row's declaration: crate::agent::steps.)
    for (step, set) in [
        ("terrain-hi", &w.terrain_pieces_left),
        ("terrain-lo", &w.terrain_lo_left),
        ("terrain-deep", &w.terrain_deep_left),
        ("slope-deep", &w.slope_deep_left),
        ("slope-hi", &w.slope_pieces_left),
        ("slope-lo", &w.slope_lo_left),
    ] {
        w.left.set(step, set.iter().cloned());
    }
    // The terrain's root, once no assembly is left (its readiness), so slope reads it as it'll
    // stay; left (and what reads it waiting) while stale.
    if let Some(k) = root_key("terrain", x).filter(|k| done.lo.get("terrain-root") != Some(k)) {
        w.left.world("terrain-root", true);
        // (The slope tiles reading a tile of it wait for it: their `root-tiles` input isn't known
        // until it's made.)
        w.left.unknown_for.insert(
            "root-tiles",
            agentcore::agent::seam::UnknownFor {
                targets: tt.reads_root.clone(),
                until: ("terrain-root", "terrain-root".into()),
            },
        );
        match readiness("terrain-root", "terrain-root", &w.left) {
            Ready::Waits(n) => w.held.push(("terrain-root", super::steps::wait_note(&n))),
            _ => w.terrain_root.push(("terrain-root".to_string(), k)),
        }
    }
    let left = &w.left;
    let mut worked = Worked::new(left);
    let mut sd_held = Vec::new();
    let mut slope_deep = Vec::new();
    for (t, k) in &tt.slope_deep {
        let Some(k) = k else { continue };
        if !sdcurrent(t, &Some(k.clone())) {
            // (A drop reads nothing: it waits for nothing, `hollow_drops`.)
            if is_none_key("slope-deep", t, k) || worked.ready("slope-deep", t) {
                slope_deep.push((t.clone(), k.clone()));
            } else {
                sd_held.push(t.as_str());
            }
        }
    }
    let mut idle = Vec::new();
    let mut slope = Vec::new();
    let mut s_held = Vec::new();
    for (t, k) in &tt.slope {
        let Some(k) = k else { continue };
        if !scurrent(t, &Some(k.clone())) {
            if worked.ready("slope-hi", t) {
                slope.push((t.clone(), k.clone()));
            } else {
                s_held.push(t.as_str());
            }
        } else if !has_mid(&smid, t) {
            idle.push((t.clone(), k.clone()));
        }
    }
    let mut slope_lo = Vec::new();
    let mut slo_held = Vec::new();
    for (q, k) in &tt.slope_lo {
        if w.slope_lo_left.contains(q) {
            if worked.ready("slope-lo", q) {
                slope_lo.push((q.clone(), k.clone()));
            } else {
                slo_held.push(q.as_str());
            }
        }
    }
    let mut held = Vec::new();
    for (ts, step) in [(sd_held, "slope-deep"), (s_held, "slope-hi"), (slo_held, "slope-lo")] {
        if let Some(n) = held_note(step, ts, &mut worked) {
            held.push((step, n));
        }
    }
    w.held.extend(held);
    w.slope_deep = slope_deep;
    w.slope_deep.extend(sdnone);
    w.slope = slope;
    // (A "none" target reads nothing: it runs whenever.)
    w.slope.extend(snone);
    w.slope_lo = slope_lo;
    w.slope_lo.extend(slo_none);
    if !idle.is_empty() {
        w.backfill.push(Work { step: "slope-hi".into(), targets: idle });
    }
    w
}

/// Tree cover's work as the plan lists it (trees::treepacks::targets: a z6 tile per z6 tile, an
/// assembly per z3 tile from its z6 tiles' mids).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeWork {
    /// The z6 tiles to make: those stale, and those current without a mid (in the manifest, or in a
    /// hand-off waiting to be merged: made again as they are, expected the same) in a z3 tile whose
    /// assembly will run: it's stale, or a z6 tile of it is.
    pub pieces: Vec<(String, String)>,
    /// The assemblies that can run: stale, every z6 tile of theirs current with its mid (one of
    /// "none", whenever).
    pub lo: Vec<(String, String)>,
    /// The current z6 tiles without a mid in a z3 tile whose assembly won't run (recorded without one
    /// by an earlier re-keying): their mids made in idle time, after all other work, expected the
    /// same (docs/building.md §2, Order).
    pub backfill: Vec<(String, String)>,
    /// What a region lacks before it's published: the stale z6 tiles and assemblies, runnable or not.
    pub stale_pieces: BTreeSet<String>,
    pub stale_lo: BTreeSet<String>,
    /// The stale assemblies that can't run yet wait for their z6 tiles' mids: their waiting note.
    pub lo_held: Option<String>,
    /// The z6 tiles an assembly waits for: not current with their mid (agentcore::agent::seam::Left's
    /// `mids`).
    pub unmid: BTreeSet<String>,
}

/// Tree cover's work (`TreeWork`) for its targets `tt`, the manifest `m` and what was done (with
/// the hand-offs waiting to be merged: a z6 tile current by one of them has its mid there, not in
/// `m`, until it's merged: not made again for it, while its assembly waits for it).
pub fn tree_work(tt: &trees::treepacks::Targets, m: &BTreeMap<String, String>, done: &Keys) -> TreeWork {
    use trees::treepacks::{mid_logical, z3_of};
    let current = |t: &str, k: &str| done.trees.get(t).map(String::as_str) == Some(k);
    let has_mid = |t: &str| TileId::parse(t).is_some_and(|u| m.contains_key(&mid_logical(u.x, u.y)));
    let mid_handed = |t: &str| TileId::parse(t).is_some_and(|u| done.handed.contains(&mid_logical(u.x, u.y)));
    let stale_pieces: BTreeSet<String> =
        tt.pieces.iter().filter(|(t, k, _)| !current(t, k)).map(|p| p.0.clone()).collect();
    let stale_lo: BTreeSet<String> =
        tt.lo.iter().filter(|(q, k, _)| done.trees_lo.get(q) != Some(k)).map(|l| l.0.clone()).collect();
    let changing: BTreeSet<String> =
        stale_lo.iter().cloned().chain(stale_pieces.iter().filter_map(|t| z3_of(t))).collect();
    let mut w = TreeWork::default();
    for (t, k, none) in &tt.pieces {
        let needs_mid = !none && current(t, k) && !has_mid(t) && !mid_handed(t);
        if !current(t, k) || (needs_mid && z3_of(t).is_some_and(|q| changing.contains(&q))) {
            w.pieces.push((t.clone(), k.clone()));
        } else if needs_mid {
            w.backfill.push((t.clone(), k.clone()));
        }
    }
    // (An assembly reads its z6 tiles' mids: one is left until it's current with its mid. A "none"
    // assembly reads nothing.)
    w.unmid = tt.pieces.iter().filter(|(t, k, _)| !(current(t, k) && has_mid(t))).map(|p| p.0.clone()).collect();
    let mut unmid = Left::default();
    unmid.mids.insert("trees", w.unmid.clone());
    let mut worked = Worked::new(&unmid);
    let mut held = Vec::new();
    for (q, k, none) in &tt.lo {
        if !stale_lo.contains(q) {
            continue;
        }
        if *none || worked.ready("trees-lo", q) {
            w.lo.push((q.clone(), k.clone()));
        } else {
            held.push(q.as_str());
        }
    }
    w.lo_held = held_note("trees-lo", held, &mut worked);
    w.stale_pieces = stale_pieces;
    w.stale_lo = stale_lo;
    w
}

/// The publishing chain's steps a catalogue waits for (`publish_chain`): the map tiles no z6 tile
/// reaches pruned, the map tiles whose owners changed, the road index. The rest (the low zooms, rail
/// stops, ferries, roots) go out with a later catalogue.
pub const CATALOGUE_GATE: [&str; 3] = ["prune", "pack", "roadunits"];

/// Whether the low zooms (the roads' and rails' lo packs, the terrain's and slope's roots, the
/// near way's assemblies) may be planned now: everything's built (`last`), nothing else is queued
/// (`queue_empty`), half the lo packs are stale (`half_stale`), or `LOW_EVERY_S` has passed since
/// they were last made (`since`: `Publishing::since_low`; none known: now). The gate decides only
/// when; their keys stay by content.
pub fn low_gate(last: bool, queue_empty: bool, half_stale: bool, since: Option<u64>) -> bool {
    last || half_stale || gate_open(queue_empty, since, LOW_EVERY_S)
}

/// Whether a step gated by time (`GATED`) may be planned now: nothing's left to build (`idle`), its
/// last run isn't known, or it was `every` seconds or more ago.
pub fn gate_open(idle: bool, since: Option<u64>, every: u64) -> bool {
    idle || since.is_none_or(|s| s >= every)
}

/// What a key is worked out from (crate::agent::steps::key): the planner's arguments. The manifest
/// and the inputs are read through views (buildstore::reads::Reads), recording what each key reads
/// when its memo is a shadow plan's (`KeyMemo::after`).
#[derive(Clone, Copy)]
pub struct KeyCtx<'a> {
    pub cov: &'a Coverage,
    pub date: &'a str,
    pub m: Reads<'a>,
    pub inputs: Reads<'a>,
    pub reach: Option<&'a Reaches>,
    pub tiles: &'a TerrainTiles,
    /// The keys derived with this context so far (`memo`; None: each worked out every time asked).
    pub memo: Option<&'a KeyMemo>,
}

/// The keys derived with one `KeyCtx` (crate::agent::steps::derived_key), by (step, target): a key
/// reads nothing but its context, which a `KeyCtx` borrows unchanged for as long as it lives, so
/// one derived once holds for the rest of it. What lets a plan's checklist (`plan`) and its chains
/// run ahead (`remaining`) reuse the keys the plan already worked out instead of deriving each
/// again (task #924); and the terrain's and slope's targets (`terrain_slope_targets`), which
/// `TerrainTiles` keeps only once every key is told (mid-rebuild, the checklist had worked them out
/// again: task #965). The plan's own, on its thread: never shared. It serves only the context it was
/// first given with (`KeyCtx::stamp`, kept as `stamp`): a context made again from what was read
/// again (the Planner's later readers in the round, a lease change's `refilter`) takes it only while
/// that reads the same; otherwise its keys are worked out afresh, never one of another context.
/// A shadow plan's (`after`, docs/incremental-planning.md §4.1, step 4) records what each key read,
/// and starts with the keys of the shadow plan before that the diff since doesn't move.
#[derive(Default)]
pub struct KeyMemo {
    /// Each key, and its node in `rec` when recorded.
    keys: std::cell::RefCell<std::collections::HashMap<(String, String), (Option<String>, Option<u32>)>>,
    terrain: std::cell::OnceCell<TerrainTargets>,
    stamp: std::cell::Cell<Option<u64>>,
    /// A shadow plan's: what its keys read. What it works out from its keys stays its own, never
    /// kept where the plan's would find it (`TerrainTiles::memo`'s terrain targets).
    rec: Option<Recorder>,
}

/// The keys a shadow plan's memo holds (`KeyMemo::read_sets`): each key by (step, target), its node
/// in `graph`, what it read.
#[derive(Clone)]
pub struct ReadSets {
    pub keys: std::collections::HashMap<(String, String), (Option<String>, u32)>,
    pub graph: buildstore::reads::Graph,
}

impl ReadSets {
    /// The bytes its keys hold, about: each one's step, target and key, and its slot (the graph's
    /// apart: `Graph::size`).
    pub fn bytes(&self) -> usize {
        self.keys
            .iter()
            .map(|((s, t), (k, _))| 88 + s.capacity() + t.capacity() + k.as_ref().map_or(0, String::capacity))
            .sum()
    }
}

/// What of a plan's context every key reads besides its entries and inputs (theplan's read sets:
/// changed, the diff moves every key): the coverage whole (`Coverage::identity`: its shapes' countries and
/// sources too, which some keys read, task #1077), the pass, and the reaches the keys read, by what
/// they were read from (`reach`; None: the keys had none).
pub fn context_rest(cov: &Coverage, date: &str, reach: Option<&str>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (cov.identity(), date, reach).hash(&mut h);
    h.finish()
}

/// The keys a shadow plan's memo let go of the plan before's (`KeyMemo::after`), with what each
/// was: moved by the diff, unknown, or reading one that was.
pub type LetGo = Vec<((String, String), Option<String>)>;

impl KeyMemo {
    /// A shadow plan's memo (theplan, docs/incremental-planning.md step 4), recording what each key
    /// derived with it reads: holding the keys of `kept` (the shadow plan before's) that the diff
    /// `d` since doesn't move (`Graph::moved`), each as derived then; none when `all` (the
    /// context's rest changed: `context_rest`), nor one that came out unknown, nor one reading it.
    /// Those let go, with what they were.
    pub fn after(kept: Option<ReadSets>, d: &buildstore::reads::Diff, all: bool) -> (KeyMemo, LetGo) {
        let Some(ReadSets { keys, graph }) = kept else {
            return (KeyMemo { rec: Some(Recorder::default()), ..Default::default() }, Vec::new());
        };
        let gone = if all {
            vec![true; graph.size().nodes]
        } else {
            let unknown: Vec<u32> = keys.values().filter(|(k, _)| k.is_none()).map(|&(_, n)| n).collect();
            graph.moved(d, &unknown)
        };
        let (mut held, mut let_go) = (std::collections::HashMap::with_capacity(keys.len()), Vec::new());
        for (id, (k, n)) in keys {
            if gone[n as usize] {
                let_go.push((id, k));
            } else {
                held.insert(id, (k, Some(n)));
            }
        }
        let rec = Recorder::after(graph, gone);
        (KeyMemo { keys: held.into(), rec: Some(rec), ..Default::default() }, let_go)
    }

    /// Whether it's a shadow plan's (`after`).
    pub fn shadow(&self) -> bool {
        self.rec.is_some()
    }

    /// Target `t`'s key of `step` as derived before, else `derive`d now and kept (not borrowed
    /// meanwhile: a key's derivation may derive others). Recording, what `derive` reads is the
    /// key's, and a key found inside another's derivation is read by it.
    pub fn get_or(&self, step: &str, t: &str, derive: impl FnOnce() -> Option<String>) -> Option<String> {
        let id = (step.to_string(), t.to_string());
        if let Some((k, n)) = self.keys.borrow().get(&id) {
            if let (Some(r), Some(n)) = (&self.rec, n) {
                r.found(*n);
            }
            return k.clone();
        }
        if let Some(r) = &self.rec {
            r.begin();
        }
        let k = derive();
        let n = self.rec.as_ref().map(Recorder::end);
        self.keys.borrow_mut().insert(id, (k.clone(), n));
        k
    }

    /// Whether its keys are `x`'s: it was first given with a context reading what `x` reads, or
    /// not given yet.
    pub fn serves(&self, x: &KeyCtx) -> bool {
        self.stamp.get().is_none_or(|s| s == x.stamp())
    }

    /// Its keys by (step, target) (None: one that couldn't be worked out).
    pub fn keys(&self) -> std::collections::HashMap<(String, String), Option<String>> {
        self.keys.borrow().iter().map(|(id, (k, _))| (id.clone(), k.clone())).collect()
    }

    /// `f` of each key it holds by (step, target) (None: unknown), and whether it was kept from
    /// the plan before (`after`) rather than derived with it.
    pub fn each(&self, mut f: impl FnMut(&(String, String), &Option<String>, bool)) {
        let first = self.rec.as_ref().map_or(0, Recorder::first);
        for (id, (k, n)) in self.keys.borrow().iter() {
            f(id, k, n.is_some_and(|n| n < first));
        }
    }

    /// Its keys and what each read, when a shadow plan's.
    pub fn read_sets(self) -> Option<ReadSets> {
        let (graph, renumber) = self.rec?.renumbered();
        let keys = self
            .keys
            .into_inner()
            .into_iter()
            .filter_map(|(id, (k, n))| Some((id, (k, renumber[n? as usize]))))
            .collect();
        Some(ReadSets { keys, graph })
    }
}

impl<'a> KeyCtx<'a> {
    pub fn new(
        cov: &'a Coverage,
        date: &'a str,
        m: &'a BTreeMap<String, String>,
        inputs: &'a BTreeMap<String, String>,
        reach: Option<&'a Reaches>,
        tiles: &'a TerrainTiles,
    ) -> KeyCtx<'a> {
        KeyCtx { cov, date, m: Reads::plain(m), inputs: Reads::plain(inputs).inputs(), reach, tiles, memo: None }
    }

    /// This context with its keys kept in `memo`, when the memo is this context's (one memo per
    /// context: `KeyMemo`, the first context it's given with); another's: none, each key worked out.
    /// A recording memo's records what its keys read.
    pub fn memo(self, memo: &'a KeyMemo) -> KeyCtx<'a> {
        let s = self.stamp();
        let ours = memo.stamp.get().is_none_or(|t| t == s);
        memo.stamp.set(Some(memo.stamp.get().unwrap_or(s)));
        match (ours, &memo.rec) {
            (false, _) => KeyCtx { memo: None, ..self },
            (true, None) => KeyCtx { memo: Some(memo), ..self },
            (true, Some(r)) => {
                KeyCtx { memo: Some(memo), m: self.m.recording(r), inputs: self.inputs.recording(r), ..self }
            }
        }
    }

    /// Whether its keys are a shadow plan's (`KeyMemo::after`): what it works out it keeps in no
    /// shared cache of one cell the plan's next round would find (the terrain's targets, the warm
    /// passes' marks, `bld_tiles`' plan slot), which it reads.
    pub fn shadow(&self) -> bool {
        self.memo.is_some_and(KeyMemo::shadow)
    }

    /// A digest of everything a key reads of this context (`KeyMemo`): the coverage whole (`Coverage::identity`:
    /// the countries and sources too, which a 3D buildings key reads, task #1077), the
    /// pass, the manifest, the planner's inputs, the reaches (their pass and format, how many z6
    /// tiles, the base packs' extents) and what the terrain packs' indexes hold now
    /// (`TerrainTiles::state`).
    pub fn stamp(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.cov.identity().hash(&mut h);
        self.date.hash(&mut h);
        self.m.unrecorded_map().hash(&mut h);
        self.inputs.unrecorded_map().hash(&mut h);
        self.reach.map(|r| (r.fmt, &r.date, r.units.len(), &r.extents)).hash(&mut h);
        self.tiles.state().hash(&mut h);
        h.finish()
    }
}

/// The steps the pass plans worldwide before there's a coverage (agent::plan: it's drawn from the
/// pass's outlines): their keys read none of it, nor the reaches, the terrain packs or the
/// planner's inputs (`tests::the_pass_steps_read_no_coverage`), so they're keyed in `PassCtx`'s.
pub const PASS_STEPS: [&str; 9] =
    ["outlines", "regions-land", "trailends", "reach", "labels", "polar-points", "spoken", "water", "summits"];

/// What the pass's steps (`PASS_STEPS`) are keyed with besides the pass and the manifest: nothing.
#[derive(Default)]
pub struct PassCtx {
    cov: Coverage,
    inputs: BTreeMap<String, String>,
    tiles: TerrainTiles,
}

impl PassCtx {
    /// The pass of `date`'s, with the build manifest `m`.
    pub fn ctx<'a>(&'a self, date: &'a str, m: &'a BTreeMap<String, String>) -> KeyCtx<'a> {
        KeyCtx::new(&self.cov, date, m, &self.inputs, None, &self.tiles)
    }
}

/// Target `t` of `step`'s key (docs/readiness.md §4): a "none" target's (`none`: one the coverage
/// left, listed to drop its outputs) `steps::none_key`, any other's `steps::derived_key`; `UNKNOWN`
/// while that can't be worked out. The one way an enumeration keys its targets: which targets there
/// are, and which are "none", is the enumeration's; whether a key can be worked out, the
/// derivation's alone.
pub fn key_now(step: &str, t: &str, none: bool, x: &KeyCtx) -> String {
    let k = if none { super::steps::none_key(step, t) } else { super::steps::derived_key(step, t, x) };
    k.unwrap_or_else(|| UNKNOWN.to_string())
}

/// `key_now` of each of `step`'s targets `ts` (target, whether "none").
pub fn keyed_now(step: &str, ts: Vec<(String, bool)>, x: &KeyCtx) -> Vec<(String, String)> {
    ts.into_iter().map(|(t, none)| (t.clone(), key_now(step, &t, none, x))).collect()
}

/// A world step's key, its one target named after it: None while it can't be worked out.
fn world_key(step: &str, x: &KeyCtx) -> Option<String> {
    super::steps::derived_key(step, step, x)
}

/// The plan for the coverage `cov`, the pass of `date`, the build manifest `m` (logical → content)
/// and what was done (`done`). `inputs`: digests of what jobs read from `inputs/` (not in the
/// manifest), by name: "keys" (the key names inputs/keys.env holds), "regions" (the regions' accepted version). `tiles`: the
/// terrain packs' indexes, which the z6 tiles' keys read (`unit_terrain`). The agent runs
/// the first work not waiting out a failure; a member takes a step's from the far end (the agent
/// offers each step's targets together, in this order). The order (docs/building.md §2, Order):
/// - the heritage sites the z6 tiles read;
/// - publishing, as soon as the records change (`publish_chain`): what the coverage no longer
///   builds pruned, the map tiles whose owners changed (a z6 tile's together: `by_unit`), the road
///   index, the low zooms (`low_gate`), rail stops and ferries, the world-level terrain
///   and slope; once the map tiles and road index are drawn (`CATALOGUE_GATE`; or held back
///   `CATALOGUE_CAP_S`), a catalogue when what it would list changed
///   (`catalogue_key`), at most one each `CATALOGUE_EVERY_S`;
/// - the slope and tree cover of the regions done that the map hasn't as they are now;
/// - a region at a time (the regions the map hasn't at all first, the one with the fewest z6 tiles
///   left first): the terrain z3 tiles it reads that are stale, then its z6 tiles whose terrain is built
///   (a z6 tile's key reads the terrain near it: one built before would be built again);
/// - slope (each z3 tile once its terrain is built) and tree cover after them (its z6 tiles, then each
///   z3 tile's assembly once its z6 tiles are built: `tree_work`);
/// - the trains' and the landmarks' chains from the start, each step once what it reads is built,
///   after all that in the order (a slot beside the regions' work takes them: crate::agent), the
///   overlays after the last z6 tile; what they make goes out with the next catalogue;
/// - the 3D buildings' chain from the start too (`bld_work`: the sources' fetch, each z6 tile's
///   normalized file, then its tiles once it and its neighbours are prepared), listed after the
///   other chains, its tiles in the regions' order; it holds no region;
/// - last, in idle time, the mids of current tree cover z6 tiles without one (`TreeWork::backfill`).
///
/// With it, the regions' steps' checklist (`Planned::checklist`), from the same keys.
#[allow(clippy::too_many_arguments)]
pub fn plan(
    cov: &Coverage,
    date: &str,
    m: &BTreeMap<String, String>,
    done: &Keys,
    inputs: &BTreeMap<String, String>,
    reach: Option<&Reaches>,
    tiles: &TerrainTiles,
    updates: Publish,
) -> Planned {
    plan_with(&KeyMemo::default(), cov, date, m, done, inputs, reach, tiles, updates)
}

/// `plan` with its keys kept in `memo`: one memo for the plan and its checklist (the checklist's keys
/// are the plan's, worked out once), and for what else the Planner derives with the same context in
/// that round (`heritage_awaits_acceptance`, `timetables_todo_work`, `chains_left`).
#[allow(clippy::too_many_arguments)]
pub fn plan_with(
    memo: &KeyMemo,
    cov: &Coverage,
    date: &str,
    m: &BTreeMap<String, String>,
    done: &Keys,
    inputs: &BTreeMap<String, String>,
    reach: Option<&Reaches>,
    tiles: &TerrainTiles,
    updates: Publish,
) -> Planned {
    let x = &KeyCtx::new(cov, date, m, inputs, reach, tiles).memo(memo);
    let held = updates.held;
    // (Its sections timed as the plan's phases, `nasread::PLAN`: docs/incremental-planning.md §1.)
    let mut p = plan_in(x, done, updates);
    nasread::PLAN.enter("build::plan: the checklist");
    p.checklist = checklist(x, done, held, &p.ready);
    p
}

/// `plan`'s work, worked out with `x`.
fn plan_in(x: &KeyCtx, done: &Keys, updates: Publish) -> Planned {
    let (cov, date, m, inputs, reach, tiles) = (x.cov, x.date, x.m.whole(), x.inputs.whole(), x.reach, x.tiles);
    // (The agent's plan leaves them to a pass off its thread, theplan's `reask`: its keys of a
    // record not asked yet wait meanwhile.)
    if !tiles.defers() {
        nasread::PLAN.enter("build::plan: the records asked again");
        super::idents::warm_all(x);
    }
    nasread::PLAN.enter("build::plan: the sites, water and pyramids");
    let mut work = Vec::new();
    let stale = |map: &BTreeMap<String, String>, t: &str, k: &str| map.get(t).map(String::as_str) != Some(k);
    let push = |work: &mut Vec<Work>, step: &str, targets: Vec<(String, String)>| {
        if !targets.is_empty() {
            work.push(Work { step: step.into(), targets });
        }
    };

    // The heritage sites and designated areas the z6 tiles read: first, once per pass and coverage (one
    // job). Not waited for: terrain still runs while it waits out a failure.
    let sites = heritage_sites_work(x, done);
    let sites_pending = sites.is_some();
    work.extend(sites);
    // What the terrain's targets read of the water, as digests (one job, minutes, once a basemap
    // and again as the coverage grows): the terrain whose keys need them waits for it.
    work.extend(terrain_water_work(x, done));
    // The elevation pyramids' tiles the terrain reads, stored on the NAS (the lead's, by z6 tile):
    // nothing waits for them, a terrain job fetching what the store lacks.
    work.extend(pyramids_work(x, done));

    // Terrain and slope (z6 tiles per z6 tile, then each z3 tile's assembly; slope's once the terrain
    // it reads is built) and the tree cover layers (likewise), what a region needs before it's
    // published.
    nasread::PLAN.enter("build::plan: the terrain and slope");
    let tw = terrain_work(&terrain_slope_targets(x), x, done);
    let TerrainWork {
        terrain,
        terrain_lo,
        terrain_root,
        terrain_deep,
        slope,
        slope_lo,
        slope_deep,
        terrain_left,
        slope_left,
        ..
    } = tw.clone();
    // The drops, every step's targets offered under its "none" key (`is_none_key`: packs of tiles no
    // target any more, dropped, nothing read): first of all the terrain, slope and tree cover work, each a
    // second or two where a build takes minutes, waiting on nothing (`terrain_work` lists them
    // runnable); what reads their tiles waits on them as before.
    let mut drops: Vec<(String, String)> = Vec::new();
    // (The rest in compact blocks where another step reads its targets together (`blocks`): the
    // regions' order below keeps it within each region.)
    let mut split = |step: &'static str, list: Vec<(String, String)>| -> Vec<(String, String)> {
        let (d, rest): (Vec<_>, Vec<_>) = list.into_iter().partition(|(t, k)| is_none_key(step, t, k));
        drops.extend(d.iter().map(|(t, _)| (step.to_string(), t.clone())));
        push(&mut work, step, d);
        blocks(step, rest)
    };
    let terrain = split("terrain-hi", terrain);
    let terrain_deep = split("terrain-deep", terrain_deep);
    let terrain_lo = split("terrain-lo", terrain_lo);
    let slope_deep = split("slope-deep", slope_deep);
    let slope = split("slope-hi", slope);
    let slope_lo = split("slope-lo", slope_lo);
    nasread::PLAN.enter("build::plan: the tree cover");
    let tt = trees_targets(x);
    let TreeWork {
        pieces: trees,
        lo: trees_lo,
        backfill: tree_backfill,
        stale_pieces: trees_left,
        stale_lo: trees_lo_left,
        lo_held: trees_lo_held,
        unmid: trees_unmid,
    } = tree_work(&tt, m, done);
    let trees = split("trees", trees);
    let trees_lo = split("trees-lo", trees_lo);
    let mut held_steps: Vec<(String, String)> = tw.held.iter().map(|(s, w)| (s.to_string(), w.clone())).collect();
    held_steps.extend(trees_lo_held.map(|n| ("trees-lo".to_string(), n)));
    // What's left of the steps the rest wait for (crate::agent::steps::View): every target the
    // plan holds is held through its readiness in it.
    let mut left = tw.left.clone();
    left.set("trees", trees_left.iter().cloned());
    left.mids.insert("trees", trees_unmid);
    left.set("trees-lo", trees_lo_left.iter().cloned());
    left.world(
        "heritage-sites",
        sites_pending || !m.contains_key(&landmarks::heritage::base_logical(date, "heritage-sources")),
    );
    left.world(
        "buildings",
        tiles.buildings_release(m).is_none_or(|b| !m.contains_key(&bld::buildtiles::index_logical(b))),
    );
    left.world("reach", reach.is_none());
    let mut backfill: Vec<Work> = Vec::new();
    if !tree_backfill.is_empty() {
        backfill.push(Work { step: "trees".into(), targets: tree_backfill });
    }
    backfill.extend(tw.backfill.iter().cloned());
    // A tree cover, terrain or slope target's z3 tile (a z6 tile's z3 tile, an assembly's own).
    let tree_z3 = |t: &(String, String)| trees::treepacks::z3_of(&t.0).unwrap_or_else(|| t.0.clone());
    let z3 = |t: &(String, String)| z3_of(&t.0).unwrap_or_else(|| t.0.clone());

    // The z6 tiles wait for the heritage sites, the pass's reaches (which z6 tiles the coverage builds)
    // and the release's roadside buildings (a worldwide job, once): the terrain, slope and tree
    // cover meanwhile.
    // (Every z6 tile reads them whole, its row's `Read::Whole`s.)
    let waiting = super::steps::wholes("unit").any(|s| left.any_left(s));
    // The trains' and the landmarks' chains: from the start, each step once what it reads is built
    // (`landmarks_work`: none waits for the z6 tiles but the overlays), listed after the regions'
    // work. A slot beside the regions' work takes them (crate::agent: every job by grant, packed by
    // its measures), a member the candidates and peaks.
    let chains = |last: bool, left: &mut Left| -> (Vec<Work>, Vec<(String, String)>) {
        let (lw, held) = landmarks_work(x, done, left, last, updates.way);
        (rail_chain(x, done).into_iter().chain(lw).collect(), held)
    };
    let reach = reach.filter(|_| !waiting);
    let Some(reach) = reach else {
        push(&mut work, "terrain-hi", terrain);
        push(&mut work, "terrain-deep", terrain_deep);
        push(&mut work, "terrain-lo", terrain_lo);
        push(&mut work, "terrain-root", terrain_root);
        push(&mut work, "slope-deep", slope_deep);
        push(&mut work, "slope-hi", slope);
        push(&mut work, "slope-lo", slope_lo);
        push(&mut work, "trees", trees);
        push(&mut work, "trees-lo", trees_lo);
        nasread::PLAN.enter("build::plan: the chains");
        let (cw, lh) = chains(false, &mut left);
        work.extend(cw);
        held_steps.extend(lh);
        let each: Vec<&Coverage> = updates.each.iter().map(|(_, c)| c).collect();
        work.extend(bld_work_in(x, done, &bld_rank(&each), &mut left));
        work.extend(depth_work_in(x, done, &mut left));
        work.extend(polar_work_in(x, done, &mut left));
        work.extend(available_work(x, done));
        work.extend(available_built_work(x, done));
        work.extend(region_tiles_work(x, done));
        work.extend(backfill.iter().cloned());
        let why = match heritage_awaits_acceptance(x) {
            Some(r) => format!("the regions' z6 tiles wait for the pass's heritage sites: {r}"),
            None => "the regions' z6 tiles wait for the pass's heritage sites, reaches or roadside buildings".into(),
        };
        let publishing = PublishLine { why, ..Default::default() };
        let built = region_states_alone(x, updates.each, done);
        return Planned { work, backfill, publishing, left, held: held_steps, drops, built, ..Default::default() };
    };

    // base(U): the z6 tiles the coverage builds. Each region's: those it builds itself (a road of theirs
    // may touch its outline), the ones of them not built as the coverage now wants, its z3 tiles (the
    // z3 tiles its slope and tree cover are in) and the terrain z3 tiles it reads (its z3 tiles and those
    // near its z6 tiles).
    nasread::PLAN.enter("build::plan: the z6 tiles' keys");
    let units = unit_keys(x);
    // (One whose key can't be worked out now is left, and isn't built: `unknown`.)
    let unit_stale: Vec<bool> =
        units.iter().map(|(u, k)| k.as_ref().is_none_or(|k| stale(&done.unit, &u.slash(), k))).collect();
    // What each reads along its own long ways (roads::staging::Area: the terrain packs there, past its
    // box's), from its reach: waited for as its other reads (steps::Read::Along).
    for (u, _) in &units {
        if let Some(r) = reach.get(*u) {
            along_add(&mut left.along, "unit", &u.slash(), r);
        }
    }
    // A z6 tile's terrain z3 tiles: those of the z6 tiles near it and along its long ways, whose packs
    // hold the tiles its key reads (every tile it stages is in the lo or hi pack of a z3 tile it meets).
    let reads: Vec<BTreeSet<String>> = units
        .iter()
        .map(|(u, _)| {
            let t = u.slash();
            let along = ["terrain-lo", "terrain-hi"].into_iter().flat_map(|s| left.along.get("unit", &t, s));
            roadcore::geo::tiles_in(6, roadcore::geo::tile_box_grown(u.z, u.x, u.y, roads::staging::MARGIN_KM))
                .into_iter()
                .chain(along.filter_map(|p| TileId::parse(p)).map(|p| (p.x << (6 - p.z), p.y << (6 - p.z))))
                .map(|(x, y)| format!("3/{}/{}", x >> 3, y >> 3))
                .collect()
        })
        .collect();
    // (What a z6 tile waits for is finer than those z3 tiles: the terrain targets it reads, its row's
    // declaration, crate::agent::steps; `reads` is the terrain its region lists as its own.)
    let unit_held: Vec<bool> = {
        let mut worked = Worked::new(&left);
        units.iter().map(|(u, _)| !worked.ready("unit", &u.slash())).collect()
    };
    left.set("unit", units.iter().zip(&unit_stale).filter(|p| *p.1).map(|((u, _), _)| u.slash()));
    let buildable = |i: usize| units[i].1.is_some() && !unit_held[i];
    let unknown: Vec<String> = units.iter().filter(|(_, k)| k.is_none()).map(|(u, _)| u.slash()).collect();
    let target = |i: usize| -> Option<(String, String)> { Some((units[i].0.slash(), units[i].1.clone()?)) };
    struct Region<'a> {
        id: &'a str,
        /// Its z6 tiles, and those not built as the coverage wants them.
        all: Vec<usize>,
        stale: Vec<usize>,
        /// Its slope's z3 tiles (the z3 tiles within 20 km of it, as the terrain's and slope's targets
        /// go) and its tree cover's (those it meets: their assemblies, and every z6 tile of them,
        /// which the assemblies read), and its tree cover's z6 tiles (the z6 tiles it meets).
        z3s: BTreeSet<String>,
        tree_z3s: BTreeSet<String>,
        tree_pieces: BTreeSet<String>,
        terrain: BTreeSet<String>,
        /// Its slope z6 tiles left whose z6 tile is within 20 km of it (`Publishing::near`).
        slope_near: BTreeSet<String>,
    }
    nasread::PLAN.enter("build::plan: the regions");
    let fine = tiles.spacing(m);
    let regions: Vec<Region> = updates
        .each
        .iter()
        .map(|(id, rc)| {
            let all: Vec<usize> = (0..units.len()).filter(|&i| builds(rc, reach, units[i].0, &fine)).collect();
            let stale: Vec<usize> = all.iter().copied().filter(|&i| unit_stale[i]).collect();
            let z3s: BTreeSet<String> = (0..8u32)
                .flat_map(|x| (0..8u32).map(move |y| (x, y)))
                .filter(|&(x, y)| rc.meets_rect(grown_e7(3, x, y, roadcore::geo::NEAR_COVERAGE_KM)))
                .map(|(x, y)| format!("3/{x}/{y}"))
                .collect();
            let tree_z3s: BTreeSet<String> = z3s
                .iter()
                .filter(|a| {
                    codecs::tile::TileId::parse(a)
                        .is_some_and(|q| rc.meets_rect(codecs::hipack::tile_bounds(3, q.x, q.y)))
                })
                .cloned()
                .collect();
            let tree_pieces: BTreeSet<String> = tree_z3s
                .iter()
                .flat_map(|q| tt.pieces_of(q))
                .filter(|p| {
                    TileId::parse(&p.0).is_some_and(|u| rc.meets_rect(codecs::hipack::tile_bounds(6, u.x, u.y)))
                })
                .map(|p| p.0.clone())
                .collect();
            let terrain = z3s
                .iter()
                .cloned()
                .chain(stale.iter().flat_map(|&i| reads[i].iter().cloned()))
                .filter(|a| terrain_left.contains(a))
                .collect();
            // (Its stale slope z6 tiles and deep targets whose z6 tile is within 20 km of it: what its
            // slope reads, the near way's.)
            let slope_near = tw
                .slope_pieces_left
                .iter()
                .chain(&tw.slope_deep_left)
                .filter(|t| {
                    TileId::parse(t).is_some_and(|u| {
                        let k = u.z.saturating_sub(6);
                        u.z >= 6 && rc.meets_rect(grown_e7(6, u.x >> k, u.y >> k, roadcore::geo::NEAR_COVERAGE_KM))
                    })
                })
                .cloned()
                .collect();
            Region { id, all, stale, z3s, tree_z3s, tree_pieces, terrain, slope_near }
        })
        .collect();
    // The regions a catalogue made now records as built: every z6 tile of theirs built as the coverage
    // wants it and merged (one whose hand-off waits counts as built, but its files aren't in the
    // manifest), their map tiles drawn and merged (a catalogue postponed past `CATALOGUE_CAP_S` goes
    // out while some are left), and their z3 tiles' slope and tree cover.
    // (The near way: its slope and tree cover z6 tiles near it, their assemblies later.)
    let near = updates.way.near;
    let slope_done = |r: &Region| if near { r.slope_near.is_empty() } else { r.z3s.is_disjoint(&slope_left) };
    let unmerged = |i: &usize| {
        let d = units[*i].0.dash();
        buildstore::out::UNIT_OUTPUTS.iter().any(|p| done.handed.contains(&format!("{p}{d}")))
    };
    // (A z6 tile's map tiles: those its ways meet; stale, or drawn by a hand-off not yet merged.)
    // (pack(T)'s and lo's targets, once for the plan.)
    nasread::PLAN.enter("build::plan: the map tiles");
    let pl = pack_lo_targets(m, Some(reach));
    let stale_tiles: BTreeSet<&str> =
        pl.0.iter().filter(|(t, k)| stale(&done.pack, t, k)).map(|(t, _)| t.as_str()).collect();
    let deg = |b: [i32; 4]| [b[0] as f64 * 1e-7, b[1] as f64 * 1e-7, b[2] as f64 * 1e-7, b[3] as f64 * 1e-7];
    // (Each z6 tile's tiles worked out once, as asked for.)
    let unit_tiles: Vec<std::cell::OnceCell<Vec<(u32, u32)>>> = units.iter().map(|_| Default::default()).collect();
    let tiles_of = |i: usize| -> &Vec<(u32, u32)> {
        unit_tiles[i].get_or_init(|| {
            let ext = unit_reach(Some(reach), m, units[i].0);
            roadcore::geo::tiles_in(6, deg(ext))
                .into_iter()
                .filter(|&(x, y)| owns(ext, codecs::hipack::tile_bounds(6, x, y)))
                .collect()
        })
    };
    let tiles_unmerged = |i: &usize| {
        tiles_of(*i).iter().any(|&(x, y)| pack_files(TileId { z: 6, x, y }).iter().any(|l| done.handed.contains(l)))
    };
    let tiles_stale = |i: &usize| tiles_of(*i).iter().any(|(x, y)| stale_tiles.contains(format!("6/{x}/{y}").as_str()));
    // Why a region done isn't recorded built yet (None: it is).
    let held = |r: &Region| -> Option<&'static str> {
        if r.all.iter().any(unmerged) || r.all.iter().any(tiles_unmerged) {
            Some("waiting to be merged")
        } else if r.all.iter().any(tiles_stale) {
            Some("map tiles to draw")
        } else if !(slope_done(r)
            && r.tree_pieces.is_disjoint(&trees_left)
            && (near || r.tree_z3s.is_disjoint(&trees_lo_left)))
        {
            Some("slope and tree cover to make")
        } else {
            None
        }
    };
    let ready: Vec<String> = regions
        .iter()
        .filter(|r| r.stale.is_empty() && r.terrain.is_empty() && held(r).is_none())
        .map(|r| r.id.to_string())
        .collect();
    let building: Vec<(String, usize, usize)> = regions
        .iter()
        .filter(|r| !ready.iter().any(|id| id == r.id))
        .map(|r| (r.id.to_string(), r.all.len() - r.stale.len(), r.all.len()))
        .collect();
    let built: BTreeMap<String, RegionState> = regions
        .iter()
        .map(|r| (r.id.to_string(), RegionState { built: r.all.len() - r.stale.len(), total: r.all.len() }))
        .collect();

    // A region at a time: those the map hasn't at all first, then those it has (redrawn, or their
    // z6 tiles' keys changed: on the map as they were meanwhile); of each, the one with the fewest z6 tiles
    // left first, so regions are done (and published) as soon as they can be. Each region's stale
    // terrain z3 tiles, then its z6 tiles whose terrain is built, neighbours together (`spatial_order`), so
    // the downloads and caches one fills serve the next; a z6 tile or a z3 tile two regions share comes
    // with the first. (A z6 tile whose terrain isn't built comes once it is: the plan's made again after
    // each job.)
    nasread::PLAN.enter("build::plan: the regions' order");
    let mut order: Vec<&Region> = regions.iter().filter(|r| !r.stale.is_empty() || !r.terrain.is_empty()).collect();
    order.sort_by_key(|r| {
        (
            updates.on_map.contains_key(r.id),
            r.stale.len(),
            r.stale.iter().map(|&i| spatial_order(units[i].0)).min(),
            r.id,
        )
    });
    let mut taken = vec![false; units.len()];
    let mut listed: BTreeSet<String> = BTreeSet::new();
    // (The terrain's targets, in the order a region takes them, each tagged in `listed` (a z3 tile's
    // assembly no z6 tile's); those no region took, last: every one offered, its readiness its own.)
    let terrain_lists: [(&str, &Vec<(String, String)>, &str); 3] =
        [("terrain-hi", &terrain, ""), ("terrain-deep", &terrain_deep, ""), ("terrain-lo", &terrain_lo, "lo ")];
    let mut by_region_all: Vec<Work> = Vec::new();
    for r in &order {
        // (Its work, then the ready work of the steps reading it in the region (its slope), each moved
        // ahead of what it reads (steps::readers_first, task #909): its z6 tiles and slope ready
        // ahead of the terrain of its others. No step ranked by hand: what reads a target is
        // never offered before it's built.)
        let mut chunk: Vec<Work> = Vec::new();
        let by_region = &mut chunk;
        for (step, list, tag) in &terrain_lists {
            let t: Vec<(String, String)> = list
                .iter()
                .filter(|t| r.terrain.contains(&z3(t)) && listed.insert(format!("{tag}{}", t.0)))
                .cloned()
                .collect();
            push(by_region, step, t);
        }
        let mut mine: Vec<usize> = r.stale.iter().copied().filter(|&i| !taken[i] && buildable(i)).collect();
        mine.sort_by_key(|&i| spatial_order(units[i].0));
        for &i in &mine {
            taken[i] = true;
        }
        push(by_region, "unit", mine.into_iter().filter_map(target).collect());
        for (step, list, trees) in [
            ("slope-deep", &slope_deep, false),
            ("slope-hi", &slope, false),
            ("slope-lo", &slope_lo, false),
            ("trees", &trees, true),
            ("trees-lo", &trees_lo, true),
        ] {
            // (Only a step reading the region's own work: the rest keep their place after it.)
            if !["terrain-hi", "terrain-deep", "terrain-lo", "unit"].iter().any(|s| super::steps::reads_from(step, s)) {
                continue;
            }
            let t: Vec<(String, String)> = list
                .iter()
                .filter(|t| if trees { r.tree_z3s.contains(&tree_z3(t)) } else { r.z3s.contains(&z3(t)) })
                // (Not a done region's, off the map as it is now: that goes before every region's work.)
                .filter(|t| {
                    !regions.iter().any(|q| {
                        q.stale.is_empty()
                            && q.terrain.is_empty()
                            && updates.on_map.get(q.id) != Some(&true)
                            && (q.z3s.contains(&z3(t)) || q.slope_near.contains(&t.0) || q.tree_pieces.contains(&t.0))
                    })
                })
                .filter(|t| listed.insert(format!("{step} {}", t.0)))
                .cloned()
                .collect();
            push(by_region, step, t);
        }
        by_region_all.extend(super::steps::readers_first(chunk, |w| w.step.as_str()));
    }
    let mut by_region = by_region_all;
    // (What a region's work took of the slope and tree cover isn't listed again.)
    let unlisted = |step: &str, v: Vec<(String, String)>| -> Vec<(String, String)> {
        v.into_iter().filter(|t| !listed.contains(&format!("{step} {}", t.0))).collect()
    };
    let slope_deep = unlisted("slope-deep", slope_deep);
    let slope = unlisted("slope-hi", slope);
    let slope_lo = unlisted("slope-lo", slope_lo);
    let trees = unlisted("trees", trees);
    let trees_lo = unlisted("trees-lo", trees_lo);
    // Every region's work left, buildable now or not, for the forecast: its z6 tiles (each with the
    // first region in this order that builds it) and terrain likewise, its slope and tree cover.
    let mut claimed = vec![false; units.len()];
    let mut claimed_terrain: BTreeSet<String> = BTreeSet::new();
    // (The drops are no region's own: the forecast's first, `Planned::drops`.)
    for (step, t) in &drops {
        claimed_terrain.insert(match step.as_str() {
            "terrain-lo" => format!("lo {t}"),
            _ => t.clone(),
        });
    }
    let mut lefts: Vec<RegionLeft> = Vec::new();
    for r in order.iter().copied().chain(regions.iter().filter(|r| r.stale.is_empty() && r.terrain.is_empty())) {
        let mut all = r.stale.clone();
        all.sort_by_key(|&i| spatial_order(units[i].0));
        let own: Vec<usize> = all.iter().copied().filter(|&i| !std::mem::replace(&mut claimed[i], true)).collect();
        let own_terrain: Vec<String> = tw
            .terrain
            .iter()
            .filter(|t| r.terrain.contains(&z3(t)) && claimed_terrain.insert(t.0.clone()))
            .map(|t| t.0.clone())
            .collect();
        let own_terrain_lo: Vec<String> = tw
            .terrain_lo_left
            .iter()
            .filter(|q| r.terrain.contains(*q) && claimed_terrain.insert(format!("lo {q}")))
            .cloned()
            .collect();
        let own_terrain_deep: Vec<String> = tw
            .terrain_deep_left
            .iter()
            .filter(|t| {
                r.terrain.contains(&z3(&(t.to_string(), String::new()))) && claimed_terrain.insert(t.to_string())
            })
            .cloned()
            .collect();
        lefts.push(RegionLeft {
            id: r.id.to_string(),
            on_map: updates.on_map.get(r.id).copied(),
            units: all.iter().map(|&i| units[i].0.slash()).collect(),
            own_units: own.iter().map(|&i| units[i].0.slash()).collect(),
            terrain: tw.terrain.iter().filter(|t| r.terrain.contains(&z3(t))).map(|t| t.0.clone()).collect(),
            own_terrain,
            terrain_lo: tw.terrain_lo_left.iter().filter(|q| r.terrain.contains(*q)).cloned().collect(),
            own_terrain_lo,
            terrain_deep: tw
                .terrain_deep_left
                .iter()
                .filter(|t| z3_of(t).is_some_and(|q| r.terrain.contains(&q)))
                .cloned()
                .collect(),
            own_terrain_deep,
            slope_deep: tw
                .slope_deep_left
                .iter()
                .filter(|t| z3_of(t).is_some_and(|a| r.z3s.contains(&a)))
                .cloned()
                .collect(),
            slope: tw
                .slope_pieces_left
                .iter()
                .filter(|t| z3_of(t).is_some_and(|a| r.z3s.contains(&a)))
                .cloned()
                .collect(),
            slope_lo: tw.slope_lo_left.iter().filter(|q| r.z3s.contains(*q)).cloned().collect(),
            trees: trees.iter().filter(|t| r.tree_z3s.contains(&tree_z3(t))).map(|t| t.0.clone()).collect(),
            trees_lo: r.tree_z3s.iter().filter(|a| trees_lo_left.contains(*a)).cloned().collect(),
            expected: r
                .all
                .iter()
                .copied()
                .filter(|&i| !unit_stale[i] && unit_held[i])
                .map(|i| units[i].0.slash())
                .collect(),
            packs: {
                // (Its z6 tiles left's tiles, and its built z6 tiles' tiles stale now; each with the z6 tiles
                // of its that draw it: what it waits for.)
                let mut p: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for &i in &r.all {
                    if !unit_stale[i] && stale_tiles.is_empty() {
                        continue;
                    }
                    for (x, y) in tiles_of(i) {
                        let t = format!("6/{x}/{y}");
                        if unit_stale[i] || stale_tiles.contains(t.as_str()) {
                            p.entry(t).or_default().push(units[i].0.slash());
                        }
                    }
                }
                p.into_iter().collect()
            },
        });
    }

    // (Terrain no region with work left reads, and a z6 tile in no region's own coverage, last.)
    for (step, list, tag) in &terrain_lists {
        push(
            &mut by_region,
            step,
            list.iter().filter(|t| !listed.contains(&format!("{tag}{}", t.0))).cloned().collect(),
        );
    }
    let mut rest: Vec<usize> = (0..units.len()).filter(|&i| unit_stale[i] && !taken[i] && buildable(i)).collect();
    rest.sort_by_key(|&i| spatial_order(units[i].0));
    push(&mut by_region, "unit", rest.into_iter().filter_map(target).collect());
    // Slope and tree cover in the same order: the z3 tiles of the region built first, first.
    let rank = |t: &(String, String)| order.iter().position(|r| r.z3s.contains(&z3(t))).unwrap_or(usize::MAX);
    let tree_rank =
        |t: &(String, String)| order.iter().position(|r| r.tree_z3s.contains(&tree_z3(t))).unwrap_or(usize::MAX);
    let (mut slope, mut slope_lo, mut slope_deep, mut trees, mut trees_lo) =
        (slope, slope_lo, slope_deep, trees, trees_lo);
    slope.sort_by_key(rank);
    slope_deep.sort_by_key(rank);
    slope_lo.sort_by_key(rank);
    trees.sort_by_key(tree_rank);
    trees_lo.sort_by_key(tree_rank);

    // Publishing (docs/building.md §2, Updating the map): as soon as the records change, before the regions'
    // work, what goes out with the z6 tiles: what the coverage no longer builds pruned, then the
    // publishing chain (`publish_chain`: the map tiles whose owners changed, a z6 tile's together, the
    // road index, the low zooms, rail stops and ferries, the world-level terrain and slope); once
    // the map tiles and road index are drawn (or held back `CATALOGUE_CAP_S`), a catalogue when what it
    // would list changed, at most one a minute
    // (`CATALOGUE_EVERY_S`; with the trains', the landmarks' and the 3D buildings' work made by then).
    let done_now = |r: &Region| r.stale.is_empty() && r.terrain.is_empty();
    // (Done, and not on the map as it is now: its slope and tree cover come first.)
    let to_publish: Vec<&Region> =
        regions.iter().filter(|r| done_now(r) && updates.on_map.get(r.id) != Some(&true)).collect();
    let last_now = !unit_stale.iter().any(|&s| s) && terrain_left.is_empty();
    // The 3D buildings' chain (`bld_work`): its tiles in the regions' order, those the regions
    // being built first.
    let bld_regions: Vec<&Coverage> = order
        .iter()
        .map(|r| r.id)
        .chain(regions.iter().map(|r| r.id))
        .filter_map(|id| updates.each.iter().find(|(x, _)| x == id).map(|(_, c)| c))
        .collect();
    nasread::PLAN.enter("build::plan: the chains and publishing");
    let bld = bld_work_in(x, done, &bld_rank(&bld_regions), &mut left);
    let depth = depth_work_in(x, done, &mut left);
    let polar = polar_work_in(x, done, &mut left);
    // The low zooms (the roads' and rails' lo packs, the terrain's and slope's roots, the near
    // way's assemblies) by their cadence (`low_gate`): nothing else queued counts the z6 tiles, terrain,
    // slope and tree z6 tiles, the 3D buildings and the depths (their assemblies aside: they go with
    // the low zooms).
    let near = updates.way.near;
    let queue_empty = by_region.is_empty()
        && slope.is_empty()
        && slope_deep.is_empty()
        && trees.is_empty()
        && bld.is_empty()
        && depth.is_empty()
        && polar.is_empty();
    let low = low_gate(last_now, queue_empty, low_due_of(&pl.1, done), updates.way.since_low);
    // The slope's root waits for what makes the lo packs it reads (the terrain left and the slope
    // left), so it isn't made while an assembly runs (or waits to be merged) and again after it.
    // (The terrain's is made in the terrain stage: `TerrainWork::terrain_root`.)
    let root_held = !low || !tw.terrain_left.is_empty() || !tw.slope_left.is_empty() || !tw.terrain_root.is_empty();
    let mut plan_low = low;
    let mut catalogue_held = false;
    let mut catalogue_due = false;
    let mut publishing = PublishLine {
        low,
        regions: to_publish
            .iter()
            .map(|r| {
                let mut kinds = vec![if updates.on_map.contains_key(r.id) {
                    "rebuilt".to_string()
                } else {
                    "new region".to_string()
                }];
                kinds.extend(held(r).map(String::from));
                PublishRegion { id: r.id.to_string(), kinds }
            })
            .collect(),
        ..Default::default()
    };
    // (Listed before the regions' work, not holding it: while one waits out a failure, the z6 tiles
    // go on.)
    match prune_units(cov, date, m, &units) {
        Some(w) => {
            publishing.why = format!("pruning what the coverage no longer builds ({} targets)", w.targets.len());
            work.push(w);
        }
        // (Nothing before a z6 tile is built, while the regions have work left: none of theirs to show
        // yet.)
        None if done.unit.is_empty() && !last_now => {
            publishing.why = "no map update until a z6 tile is built".into();
        }
        None => {
            let chain = publish_chain(x, done, &pl, root_held, low);
            // A catalogue once the z6 tiles' map tiles and the road index are drawn (`CATALOGUE_GATE`): the
            // low zooms, rail stops, ferries and roots go out with a later one. Postponed past
            // `CATALOGUE_CAP_S` by map tiles still to draw (z6 tiles landing one after another), it goes
            // with what's drawn.
            let gated = chain.as_ref().is_some_and(|w| CATALOGUE_GATE.contains(&w.step.as_str()));
            let capped = gated && updates.held_for.is_some_and(|s| s >= CATALOGUE_CAP_S);
            let mut catalogue = None;
            let due = catalogue_work(m, done, inputs, &ready, updates.held);
            // (A catalogue the gate holds back: the agent counts how long, `Publish::held_for`.)
            catalogue_held = gated && !capped && due.is_some();
            if gated && !capped && due.is_some() {
                let left = CATALOGUE_CAP_S.saturating_sub(updates.held_for.unwrap_or(0));
                publishing.wait_s = left;
            }
            if !gated || capped {
                match due {
                    Some(w) => {
                        // (With the low zooms due and the chain done, it made them; else they're
                        // made if no lo pack is stale.)
                        plan_low = (low && chain.is_none()) || pl.1.iter().all(|(t, k)| done.lo.get(t) == Some(k));
                        let wait = updates.since_catalogue.map_or(0, |s| CATALOGUE_EVERY_S.saturating_sub(s));
                        publishing.wait_s = wait;
                        if wait == 0 {
                            publishing.why = if capped {
                                format!(
                                    "a map update now with what's drawn: held {} min by the map tiles or the road index to draw",
                                    CATALOGUE_CAP_S / 60
                                )
                            } else {
                                "a map update now: what it would list changed".into()
                            };
                            catalogue = Some(w);
                        } else {
                            catalogue_due = true;
                            publishing.why =
                                format!("a map update once a minute has passed since the last (in {wait} s)");
                        }
                    }
                    None if inputs.get("regions").map(String::as_str) == Some("?") => {
                        publishing.why = "the map update waits for the regions to be read".into();
                    }
                    None => publishing.why = "caught up: the map has everything built".into(),
                }
            }
            if let Some(mut w) = chain {
                // (The map tiles a halo a job (task #260): each group of `by_unit`'s its own work,
                // offered so, its base packs opened once; the first here, the rest after it.)
                let mut halos = Vec::new();
                if w.step == "pack" {
                    let (groups, n) = by_unit(std::mem::take(&mut w.targets), m, Some(reach), updates.served);
                    let mut groups = groups.into_iter();
                    w.targets = groups.next().unwrap_or_default();
                    halos = groups.map(|targets| Work { step: "pack".into(), targets }).collect();
                    publishing.tiles = w.targets.len() + halos.iter().map(|h| h.targets.len()).sum::<usize>();
                    publishing.units = n;
                    if catalogue.is_none() {
                        publishing.why = format!(
                            "drawing the map tiles whose owners changed ({} for {n} unit{})",
                            publishing.tiles,
                            if n == 1 { "" } else { "s" }
                        );
                    }
                } else if gated && catalogue.is_none() {
                    publishing.why = format!("{} next, then a map update", super::steps::current(&w.step));
                }
                // (The catalogue first: what it waits for is done.)
                work.extend(catalogue.take());
                work.push(w);
                work.extend(halos);
            }
            work.extend(catalogue);
        }
    }
    // The slope and tree cover of the regions done that the map hasn't as they are now: before the
    // regions' work, so they're on the map as built soon after their z6 tiles. (The near way: their
    // z6 tiles near them; the assemblies with the low zooms.)
    let slope_waits = |t: &(String, String)| {
        to_publish.iter().any(|r| if near { r.slope_near.contains(&t.0) } else { r.z3s.contains(&z3(t)) })
    };
    let slope_lo_waits = |t: &(String, String)| (!near || low) && to_publish.iter().any(|r| r.z3s.contains(&z3(t)));
    let trees_waits = |t: &(String, String)| {
        to_publish.iter().any(|r| if near { r.tree_pieces.contains(&t.0) } else { r.tree_z3s.contains(&tree_z3(t)) })
    };
    let trees_lo_waits =
        |t: &(String, String)| (!near || low) && to_publish.iter().any(|r| r.tree_z3s.contains(&tree_z3(t)));
    // (The terrain's root first of them: all the slope waits for it, a short run of the lead's.)
    push(&mut work, "terrain-root", terrain_root);
    let (prep, rest): (Vec<_>, Vec<_>) = slope_deep.into_iter().partition(slope_waits);
    push(&mut work, "slope-deep", prep);
    let slope_deep = rest;
    let (prep, rest): (Vec<_>, Vec<_>) = slope.into_iter().partition(slope_waits);
    push(&mut work, "slope-hi", prep);
    let slope = rest;
    let (prep, rest): (Vec<_>, Vec<_>) = slope_lo.into_iter().partition(slope_lo_waits);
    push(&mut work, "slope-lo", prep);
    let slope_lo = rest;
    let (prep, rest): (Vec<_>, Vec<_>) = trees.into_iter().partition(trees_waits);
    push(&mut work, "trees", prep);
    let trees = rest;
    let (prep, rest): (Vec<_>, Vec<_>) = trees_lo.into_iter().partition(trees_lo_waits);
    push(&mut work, "trees-lo", prep);
    let trees_lo = rest;
    work.extend(by_region);
    push(&mut work, "slope-deep", slope_deep);
    push(&mut work, "slope-hi", slope);
    push(&mut work, "slope-lo", slope_lo);
    push(&mut work, "trees", trees);
    push(&mut work, "trees-lo", trees_lo);
    let (cw, lh) = chains(last_now, &mut left);
    work.extend(cw);
    held_steps.extend(lh);
    work.extend(bld);
    work.extend(depth);
    work.extend(polar);
    work.extend(available_work(x, done));
    work.extend(available_built_work(x, done));
    work.extend(region_tiles_work(x, done));
    // Last of all, in idle time: the mids of current z6 tiles that have none (expected the same).
    work.extend(backfill.iter().cloned());
    Planned {
        work,
        ready,
        building,
        regions: lefts,
        drops,
        low: plan_low,
        catalogue_held,
        catalogue_due,
        unknown,
        backfill,
        publishing,
        idle: last_now,
        left,
        held: held_steps,
        checklist: Default::default(),
        built,
    }
}

/// The map tiles `targets` to draw, a z6 tile's together, a group a halo (task #260: a job of the map
/// tiles takes one group, its base packs opened once, agentcore::needs::HALO_STEPS): grouped by the z6 tile
/// whose change made each stale (its base pack or road values in `m` not what the served catalogue
/// `served` has: the owners as `restaled_by` takes them), the z6 tiles in the order
/// they're built (`spatial_order`), a tile two z6 tiles made stale with the first; those no z6 tile's
/// change explains (a version's change, a reach's) last, in their order, grouped by their z3 tile
/// (the base packs near it). And how many z6 tiles.
fn by_unit(
    targets: Vec<(String, String)>,
    m: &BTreeMap<String, String>,
    reach: Option<&Reaches>,
    served: &BTreeMap<String, String>,
) -> (Vec<Vec<(String, String)>>, usize) {
    let at: BTreeMap<&str, usize> = targets.iter().enumerate().map(|(i, t)| (t.0.as_str(), i)).collect();
    let mut changed: Vec<TileId> = m
        .keys()
        .filter_map(|l| l.strip_prefix("base/").and_then(TileId::parse))
        .filter(|u| {
            [format!("base/{}", u.dash()), format!("global/roads/{}", u.dash())]
                .iter()
                .any(|l| m.get(l) != served.get(l))
        })
        .collect();
    changed.sort_by_key(|&u| spatial_order(u));
    let deg = |b: [i32; 4]| [b[0] as f64 * 1e-7, b[1] as f64 * 1e-7, b[2] as f64 * 1e-7, b[3] as f64 * 1e-7];
    let mut taken = vec![false; targets.len()];
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut units = 0;
    for u in changed {
        let ext = unit_reach(reach, m, u);
        let mut mine: Vec<usize> = roadcore::geo::tiles_in(6, deg(ext))
            .into_iter()
            .filter(|&(x, y)| owns(ext, codecs::hipack::tile_bounds(6, x, y)))
            .filter_map(|(x, y)| at.get(format!("6/{x}/{y}").as_str()).copied())
            .filter(|&i| !taken[i])
            .collect();
        mine.sort_unstable();
        if mine.is_empty() {
            continue;
        }
        units += 1;
        for &i in &mine {
            taken[i] = true;
        }
        groups.push(mine);
    }
    // (The rest by z3 tile, in the order the first of each comes.)
    let z3 = |t: &str| TileId::parse(t).map(|u| (u.x >> 3, u.y >> 3));
    let mut rest: Vec<(Option<(u32, u32)>, Vec<usize>)> = Vec::new();
    for i in (0..targets.len()).filter(|&i| !taken[i]) {
        let q = z3(&targets[i].0);
        match rest.iter_mut().find(|(r, _)| *r == q) {
            Some((_, g)) => g.push(i),
            None => rest.push((q, vec![i])),
        }
    }
    groups.extend(rest.into_iter().map(|(_, g)| g));
    let mut slots: Vec<Option<(String, String)>> = targets.into_iter().map(Some).collect();
    (groups.into_iter().map(|g| g.into_iter().filter_map(|i| slots[i].take()).collect()).collect(), units)
}

/// `targets` of `step` in compact blocks when another step reads several of them for one of its own
/// (steps::read_together: slope-deep a z10 tile's terrain-deep and its 8 neighbours', an assembly
/// its z6 tiles), by steps::block_order; else as they are. A job takes a run of its step's targets
/// in this order (agentcore::coord::sched's `pick_every`), so the runs are squares and what reads them
/// is ready a neighbourhood at a time, not once a row is done (task #909).
pub fn blocks(step: &str, mut targets: Vec<(String, String)>) -> Vec<(String, String)> {
    if super::steps::read_together(step) && targets.iter().all(|t| super::steps::block_order(&t.0).is_some()) {
        targets.sort_by_cached_key(|t| super::steps::block_order(&t.0));
    }
    targets
}

/// Where a z6 tile comes in a run of z6 tiles: by the 10° square its tile's centre is in (column, then
/// row from the north), then by tile.
fn spatial_order(u: TileId) -> (i32, i32, u32, u32) {
    let b = codecs::hipack::tile_bounds(u.z, u.x, u.y);
    let (lon, lat) = ((b[0] as f64 + b[2] as f64) / 2.0 * 1e-7, (b[1] as f64 + b[3] as f64) / 2.0 * 1e-7);
    ((lon / 10.0).floor() as i32, -(lat / 10.0).floor() as i32, u.x, u.y)
}

/// The rail service's chain (inputs::rail), its first stale step (`rail_next`).
fn rail_chain(x: &KeyCtx, done: &Keys) -> Option<Work> {
    rail_next(x, done).flatten()
}

/// The rail service's chain (inputs::rail): Some(its first stale step, or None when it's done), or
/// None while it can't go on: before the timetable feeds' declarations have an accepted version
/// (inputs::inputs::feeds), while inputs/keys.env or the declarations can't be read (`inputs` "keys",
/// "feeds" or "feed-keys" "?"), and,
/// rail-feeds done, without the feeds' list, the static files' accepted version
/// (inputs::inputs::gtfs: rail waits for it rather than count without them) or the pass's rail set.
/// - rail-feeds reads what decides which feeds there are: the declarations (`inputs` "feeds": the
///   digest of their `keyed` digests, so an edited description or note doesn't rerun it),
///   the catalogue's copy (none: it's fetched), the coverage, the pass's outlines (the countries
///   it's in) and which keys inputs/keys.env holds (`inputs` "keys": their names, never their
///   values). Not what it writes (the feeds' lists, checks and zips), so it doesn't run again for
///   its own sake.
/// - rail reads the feeds' list (each feed's zip by content name, and its day), the static files'
///   accepted index (each zip by content), the pass's rail set and the coverage.
fn rail_next(x: &KeyCtx, done: &Keys) -> Option<Option<Work>> {
    let (date, m) = (x.date, x.m.whole());
    m.get(&inputs::inputs::logical(inputs::inputs::feeds::UNIT))?;
    let k = world_key("rail-feeds", x)?;
    if done.lo.get("rail-feeds").map(String::as_str) != Some(k.as_str()) {
        return Some(Some(Work { step: "rail-feeds".into(), targets: vec![("rail-feeds".into(), k)] }));
    }
    m.get(inputs::rail::FEEDS)?;
    m.get(&inputs::osmpass::set_name(date, "rail"))?;
    m.get(&inputs::inputs::logical(inputs::inputs::gtfs::UNIT))?;
    let k = world_key("rail", x)?;
    Some(
        (done.lo.get("rail").map(String::as_str) != Some(k.as_str()))
            .then(|| Work { step: "rail".into(), targets: vec![("rail".into(), k)] }),
    )
}

/// Where z6 tile `u`'s ways lie (E7): its owned extent (`Reach::owned_extent`), without a reach its
/// tile + 20 km (`reach::near_box`). A map tile it meets (`owns`) is one of its owners'.
pub fn unit_ways(reach: Option<&Reaches>, u: TileId) -> [i32; 4] {
    reach.and_then(|r| r.get(u)).map(|r| r.owned_extent(u)).unwrap_or_else(|| roads::reach::near_box(u))
}

/// Whether a z6 tile whose ways lie in `ways` owns the tile of box `tile` (both E7): they meet.
pub fn owns(ways: [i32; 4], tile: [i32; 4]) -> bool {
    ways[0] <= tile[2] && ways[2] >= tile[0] && ways[1] <= tile[3] && ways[3] >= tile[1]
}

/// Where z6 tile `u`'s ways lie, its base pack in manifest `m` taken in: `unit_ways`, grown by the
/// pack's own extent when the reaches keep it (codecs::extents) and it lies further (a pack built by
/// other reaches). A pack whose extent isn't kept yet is taken to lie inside (the pack and lo jobs
/// keep it: then its tiles are keyed again).
pub fn unit_reach(reach: Option<&Reaches>, m: &BTreeMap<String, String>, u: TileId) -> [i32; 4] {
    let w = unit_ways(reach, u);
    match reach.zip(m.get(&format!("base/{}", u.dash()))).and_then(|(r, c)| r.extents.get(c)) {
        Some(e) => [w[0].min(e[0]), w[1].min(e[1]), w[2].max(e[2]), w[3].max(e[3])],
        None => w,
    }
}

/// The z6 tiles whose change made each of `tiles` (z6, "6/x/y") stale: of its owners (their ways meet
/// it: `unit_reach`, `owns`, as its key reads them), those whose base pack or
/// road values in the manifest `m` aren't what `served` (the served catalogue's, by logical name)
/// has: by z6 tile ("6/x/y"), its tiles. A z6 tile rebuilt the same (the same content names) made none
/// stale.
pub fn restaled_by(
    m: &BTreeMap<String, String>,
    reach: Option<&Reaches>,
    served: &BTreeMap<String, String>,
    tiles: &[String],
) -> BTreeMap<String, Vec<String>> {
    use codecs::tile::TileId;
    let changed: Vec<(TileId, [i32; 4])> = m
        .keys()
        .filter_map(|l| l.strip_prefix("base/").and_then(TileId::parse))
        .filter(|u| {
            [format!("base/{}", u.dash()), format!("global/roads/{}", u.dash())]
                .iter()
                .any(|l| m.get(l) != served.get(l))
        })
        .map(|u| (u, unit_reach(reach, m, u)))
        .collect();
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in tiles {
        let Some(u) = TileId::parse(t) else { continue };
        let b = codecs::hipack::tile_bounds(u.z, u.x, u.y);
        for (u, _) in changed.iter().filter(|(_, e)| owns(*e, b)) {
            out.entry(u.slash()).or_default().push(t.clone());
        }
    }
    out
}

/// Of the z6 tiles of manifest `m`, those owning any of `tiles` ((z, x, y)): whose ways
/// (`unit_reach`) meet its box (`owns`), the z6 tiles a tile's key in `pack_lo_targets` reads. What a
/// pack or lo job opens.
pub fn owners_of(reach: Option<&Reaches>, m: &BTreeMap<String, String>, tiles: &[(u8, u32, u32)]) -> BTreeSet<TileId> {
    let boxes: Vec<[i32; 4]> = tiles.iter().map(|&(z, x, y)| codecs::hipack::tile_bounds(z, x, y)).collect();
    m.keys()
        .filter_map(|l| l.strip_prefix("base/").and_then(TileId::parse))
        .filter(|&u| boxes.iter().any(|b| owns(unit_reach(reach, m, u), *b)))
        .collect()
}

/// pack(T)'s targets (the z6 tiles the built z6 tiles' ways reach) and lo's (their z3 tiles), each with
/// its key, done or not. Both are keyed on what they read, the base packs and road values of the
/// z6 tiles whose ways come into the tile (its owners: pack(T)'s `here` index points into their base
/// packs, way by way, and its catalogue lists them). A z6 tile's
/// ways lie in its owned extent (`Reach::owned_extent`: long ways such as ferries reach far), or
/// without a reach within its tile + 20 km. An identical rebuild of a z6 tile (same content names)
/// reruns neither.
fn pack_lo_targets(
    m: &BTreeMap<String, String>,
    reach: Option<&Reaches>,
) -> (Vec<(String, String)>, Vec<(String, String)>) {
    let get = |l: &str| m.get(l).map(String::as_str).unwrap_or("-");
    let base_units: Vec<(TileId, String, [i32; 4])> = m
        .iter()
        .filter_map(|(l, c)| {
            l.strip_prefix("base/")
                .and_then(TileId::parse)
                .map(|u| (u, format!("{c}+{}", get(&format!("global/roads/{}", u.dash())))))
        })
        .map(|(u, c)| (u, c, unit_reach(reach, m, u)))
        .collect();
    let deg = |b: [i32; 4]| [b[0] as f64 * 1e-7, b[1] as f64 * 1e-7, b[2] as f64 * 1e-7, b[3] as f64 * 1e-7];
    let mut tiles: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (_, _, ext) in &base_units {
        tiles.extend(roadcore::geo::tiles_in(6, deg(*ext)));
    }
    // The z6 tiles whose extent meets a tile's box.
    let owners = |z: u8, x: u32, y: u32| -> Vec<String> {
        let gb = codecs::hipack::tile_bounds(z, x, y);
        base_units.iter().filter(|(_, _, e)| owns(*e, gb)).map(|(_, c, _)| c.clone()).collect()
    };
    let key = |head: String, ins: Vec<String>| {
        let mut all = vec![head];
        all.extend(ins);
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        h(&refs)
    };
    let packs: Vec<(String, String)> =
        tiles.iter().map(|&(x, y)| (format!("6/{x}/{y}"), key(format!("pack {PACK_V}"), owners(6, x, y)))).collect();
    let qs: BTreeSet<(u32, u32)> = tiles.iter().map(|&(x, y)| (x >> 3, y >> 3)).collect();
    let lo = qs.into_iter().map(|(x, y)| (format!("3/{x}/{y}"), key(format!("lo {LO_V}"), owners(3, x, y)))).collect();
    (packs, lo)
}

/// What the coverage no longer builds (`units`: the z6 tiles it does): the outputs of z6 tiles it doesn't
/// (their base pack, road values and English), and the candidates and peaks of z6 tiles out of the
/// candidates' set, and what either asked of the coverage, as prune targets ("unit 6/x/y", "pois 6/x/y"). Catalogues then stop listing them
/// and GC frees them.
fn prune_units(
    cov: &Coverage,
    date: &str,
    m: &BTreeMap<String, String>,
    units: &[(TileId, Option<String>)],
) -> Option<Work> {
    let built: BTreeSet<String> = units.iter().map(|(u, _)| u.dash()).collect();
    let cands: BTreeSet<String> = pois_units(cov, date, m).iter().map(|(u, _, _)| u.dash()).collect();
    let mut t: BTreeSet<String> = BTreeSet::new();
    for l in m.keys() {
        for (prefix, set, kind) in [
            ("base/", &built, "unit"),
            ("global/roads/", &built, "unit"),
            ("global/roaden/", &built, "unit"),
            (buildstore::out::ROAD_IDS, &built, "unit"),
            ("work/pois/", &cands, "pois"),
            ("work/peaks/", &cands, "pois"),
            ("work/asked/unit/", &built, "unit"),
            ("work/asked/pois/", &cands, "pois"),
        ] {
            if let Some(u) = l.strip_prefix(prefix).and_then(TileId::parse) {
                if !set.contains(&u.dash()) {
                    t.insert(format!("{kind} {}", u.slash()));
                }
            }
        }
    }
    (!t.is_empty()).then(|| Work { step: "prune".into(), targets: t.into_iter().map(|x| (x, String::new())).collect() })
}

/// pack(T)'s and lo's targets with their keys (`pack_lo_targets`), worked out once per plan.
type PackLo = (Vec<(String, String)>, Vec<(String, String)>);

/// Map tiles no z6 tile's ways reach any more: pack(T)'s outputs (`pack_files`) of tiles that
/// aren't pack targets (`pl`, `pack_lo_targets`), and lo's (`lo_files`) of z3 tiles that aren't lo
/// targets, as prune targets ("pack 6/x/y", "lo 3/x/y").
fn prune_tiles(m: &BTreeMap<String, String>, pl: &PackLo) -> Option<Work> {
    let (packs, lo) = pl;
    let packs: HashSet<TileId> = packs.iter().filter_map(|(t, _)| TileId::parse(t)).collect();
    let lo: HashSet<TileId> = lo.iter().filter_map(|(t, _)| TileId::parse(t)).collect();
    let mut t: BTreeSet<String> = BTreeSet::new();
    for l in m.keys() {
        let Some(u) = l.rsplit_once('/').and_then(|(_, d)| TileId::parse(d)) else { continue };
        let (kind, targets, files): (&str, &HashSet<TileId>, fn(TileId) -> Vec<String>) = match u.z {
            6 => ("pack", &packs, pack_files),
            3 => ("lo", &lo, lo_files),
            _ => continue,
        };
        if !targets.contains(&u) && files(u).contains(l) {
            t.insert(format!("{kind} {}", u.slash()));
        }
    }
    (!t.is_empty()).then(|| Work { step: "prune".into(), targets: t.into_iter().map(|x| (x, String::new())).collect() })
}

/// The publishing chain, every step drawn (the forecast's and the checklist's: `publish_chain`).
fn roads_chain(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (m, reach) = (x.m.whole(), x.reach);
    publish_chain(x, done, &pack_lo_targets(m, reach), false, true)
}

/// Whether so much of the low zooms is stale that they're made however long since they last were
/// (`low_gate`): half the roads' lo packs or more (a z3 tile's, by its key: what the
/// z6 tiles near it are now).
pub fn low_due(m: &BTreeMap<String, String>, done: &Keys, reach: Option<&Reaches>) -> bool {
    low_due_of(&pack_lo_targets(m, reach).1, done)
}

/// `low_due` with the lo targets worked out (`pack_lo_targets`).
fn low_due_of(lo: &[(String, String)], done: &Keys) -> bool {
    let stale = lo.iter().filter(|(t, k)| done.lo.get(t) != Some(k)).count();
    !lo.is_empty() && stale * 2 >= lo.len()
}

/// The publishing chain after the z6 tiles, its first stale step: map tiles no z6 tile reaches pruned,
/// the map tiles whose owners changed (pack(T)), the road → z6 tiles index, the roads' and rails' lo
/// packs, rail stops and ferries, the slope root (`pl`: pack(T)'s and lo's targets,
/// `pack_lo_targets`). `low` false: the low zooms not due (`low_gate`): no lo packs (the roots are
/// root held by `root_held`).
fn publish_chain(x: &KeyCtx, done: &Keys, pl: &PackLo, root_held: bool, low: bool) -> Option<Work> {
    let m = x.m.whole();
    let stale = |map: &BTreeMap<String, String>, t: &str, k: &str| map.get(t).map(String::as_str) != Some(k);
    // Map tiles no z6 tile's ways reach any more (a region removed) leave the manifest.
    if let Some(w) = prune_tiles(m, pl) {
        return Some(w);
    }
    let (packs, lo) = pl;
    let packs: Vec<(String, String)> = packs.iter().filter(|(t, k)| stale(&done.pack, t, k)).cloned().collect();
    if !packs.is_empty() {
        return Some(Work { step: "pack".into(), targets: packs });
    }
    // The road → z6 tiles index, once the z6 tiles' road values are made: on each z6 tile's road ids by
    // content (`global/roadids/`; a z6 tile built before them: its road values), what the job reads
    // (only those changed since the index before: `roadunits_reads`).
    if let Some(k) = roadunits_key(x) {
        if done.lo.get("roadunits").map(String::as_str) != Some(k.as_str()) {
            return Some(Work { step: "roadunits".into(), targets: vec![("roadunits".into(), k)] });
        }
    }
    let lo: Vec<(String, String)> = lo.iter().filter(|(t, k)| low && stale(&done.lo, t, k)).cloned().collect();
    if !lo.is_empty() {
        return Some(Work { step: "lo".into(), targets: lo });
    }

    // Rail stops near the built z6 tiles, and ferries worldwide, from the pass's sets (once there are
    // z6 tiles: before them there are no roads to ride to). The stops are keyed on the z6 tiles they're
    // kept for (landmarks::ovconv::cover_of: a z6 tile within the halo of those built changes nothing).
    for step in ["stations", "ferries"] {
        let Some(k) = transit_key(step, x) else { continue };
        if done.lo.get(step).map(String::as_str) != Some(k.as_str()) {
            return Some(Work { step: step.into(), targets: vec![(step.to_string(), k)] });
        }
    }

    // The slope's root (z0–2), from its lo packs.
    if root_held {
        return None;
    }
    let k = root_key("slope", x)?;
    (done.lo.get("slope-root").map(String::as_str) != Some(k.as_str()))
        .then(|| Work { step: "slope-root".into(), targets: vec![("slope-root".to_string(), k)] })
}

/// The road → z6 tiles index's key: on each z6 tile's road ids by content (`global/roadids/`; a z6
/// tile built before them: its road values), what the job reads (only those changed since the
/// index before: `roadunits_reads`); None before any z6 tile's road values are made.
pub(crate) fn roadunits_key(x: &KeyCtx) -> Option<String> {
    if roadunits_reads(x.m).is_empty() {
        return None;
    }
    world_key("roadunits", x)
}

/// Rail stops' (`stations`) or ferries' key, from the pass's set, once there are z6 tiles (before
/// them there are no roads to ride to). The stops are keyed on the z6 tiles they're kept for
/// (landmarks::ovconv::cover_of: a z6 tile within the halo of those built changes nothing), clipped to
/// their tiles; the ferries aren't clipped at all, and count the ferry feeds' zips and the static
/// files: they wait for the list (the zips' content names and days) and the static files' accepted
/// index rather than be made without them (all ovconv::ferries_job reads).
pub(crate) fn transit_key(step: &str, x: &KeyCtx) -> Option<String> {
    let m = x.m.whole();
    m.range("base/".to_string()..).next().filter(|(l, _)| l.starts_with("base/"))?;
    m.get(&inputs::osmpass::set_name(x.date, if step == "stations" { "rail" } else { "ferries" }))?;
    if step == "ferries" {
        m.get(inputs::rail::FERRY_FEEDS)?;
        m.get(&inputs::inputs::logical(inputs::inputs::gtfs::UNIT))?;
    }
    world_key(step, x)
}

/// What the road → z6 tiles index reads, per z6 tile in `m`: (z6 tile, logical name, content name) of its
/// road ids (`global/roadids/`, the `unit` job's), or, for a z6 tile built before they were made, its
/// road values (`global/roads/`). In the z6 tiles' order.
pub fn roadunits_reads<'m>(m: impl Manifest<'m>) -> Vec<(TileId, String, String)> {
    m.under("global/roads/")
        .filter_map(|(l, c)| {
            let d = l.strip_prefix("global/roads/")?;
            let u = TileId::parse(d)?;
            let ids = format!("{}{d}", buildstore::out::ROAD_IDS);
            Some(match m.get(&ids) {
                Some(i) => (u, ids, i.clone()),
                None => (u, l.clone(), c.clone()),
            })
        })
        .collect()
}

/// The terrain's or slope's root key (`layer`): its lo packs by content name (a lo pack dropped,
/// the coverage gone from its z3 tile, makes it again), and the slope's the terrain's root; None
/// without one.
pub fn root_key(layer: &str, x: &KeyCtx) -> Option<String> {
    let p = format!("layers/{layer}/lo/");
    x.m.under(&p).next()?;
    world_key(&format!("{layer}-root"), x)
}

/// The items' facts and pageviews' key (network; only new items within a pass): the current z6 tiles'
/// candidates (`current_pois`).
pub(crate) fn items_key(x: &KeyCtx) -> String {
    key_now("items", "items", false, x)
}

/// The rest of the heritage chain's key (network), on the pass's heritage sites (the registers'
/// fields the chain reads are in their heritage-sources); None before they're made, or before the
/// pass's World Heritage sources (its `whs` set, which pass-sets makes for a pass older than it)
/// are (the marks wait).
pub(crate) fn heritage_key(x: &KeyCtx) -> Option<String> {
    x.m.get(&landmarks::heritage::base_logical(x.date, "heritage-sources"))?;
    x.m.get(&inputs::osmpass::set_name(x.date, "whs"))?;
    world_key("heritage", x)
}

/// The landmark points' key: every current z6 tile's candidates and peaks (`units`: pois_keys), the
/// items' facts and pageviews, the heritage sites (the files markconv reads: the pass's heritage
/// job's).
pub(crate) fn marks_key(x: &KeyCtx) -> String {
    key_now("marks", "marks", false, x)
}

/// The area overlays' key: the pass's heritage, with the dots the marks gave the World Heritage
/// sites, and the built z6 tiles (their hi tiles are where the z6 tiles are); None before the pass's
/// heritage job has made its outputs.
pub(crate) fn overlays_key(x: &KeyCtx) -> Option<String> {
    let src = landmarks::markconv::heritage_source(x.date);
    if !["layer-heritage", "details-heritage", "props-heritage"].iter().all(|s| x.m.contains_key(&format!("{src}/{s}")))
    {
        return None;
    }
    world_key("overlays", x)
}

/// The landmarks' chain, a step at a time: candidates, peaks, the items' facts and pageviews, the
/// rest of the heritage chain, the landmark points, the area overlays; its first stale step (the
/// forecast's and the checklist's view of what's left: `landmarks_work` is what runs).
fn landmarks_chain(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (cov, date, m) = (x.cov, x.date, x.m.whole());
    let stale = |map: &BTreeMap<String, String>, t: &str, k: &str| map.get(t).map(String::as_str) != Some(k);
    // (Not while the spacing their extract reads isn't known.)
    let units: Vec<(TileId, String)> = pois_keys(x)?;
    // The candidates (once the pass's hiking-route ends exist).
    if !m.contains_key(&format!("work/trailends/{date}")) {
        return None;
    }
    let stale_pois: Vec<(String, String)> =
        units.iter().filter(|(u, k)| stale(&done.pois, &u.slash(), k)).map(|(u, k)| (u.slash(), k.clone())).collect();
    if !stale_pois.is_empty() {
        return Some(Work { step: "pois".into(), targets: stale_pois });
    }
    // Their peaks (once the pass's summits exist).
    if !m.contains_key(&format!("work/summits/{date}")) {
        return None;
    }
    let stale_peaks: Vec<(String, String)> = peaks_keys(x)
        .into_iter()
        .filter(|(u, k)| stale(&done.peaks, &u.slash(), k))
        .map(|(u, k)| (u.slash(), k))
        .collect();
    if !stale_peaks.is_empty() {
        return Some(Work { step: "peaks".into(), targets: stale_peaks });
    }
    let pois_now = current_pois(cov, date, m);
    if pois_now.is_empty() {
        return None;
    }
    let k = items_key(x);
    if done.lo.get("items").map(String::as_str) != Some(k.as_str()) {
        return Some(Work { step: "items".into(), targets: vec![("items".into(), k)] });
    }
    // (The heritage chain once the pass's heritage sites are made; the marks wait for it. Nothing
    // of it while the sites have no key (no registers accepted yet): an older pass's
    // heritage-sources isn't what the chain reads now.)
    heritage_sites_key(x)?;
    let k = heritage_key(x)?;
    if done.lo.get("heritage") != Some(&k) {
        return Some(Work { step: "heritage".into(), targets: vec![("heritage".into(), k)] });
    }
    let k = marks_key(x);
    if done.lo.get("marks").map(String::as_str) != Some(k.as_str()) {
        return Some(Work { step: "marks".into(), targets: vec![("marks".into(), k)] });
    }
    overlays_key(x)
        .filter(|k| done.lo.get("overlays") != Some(k))
        .map(|k| Work { step: "overlays".into(), targets: vec![("overlays".into(), k)] })
}

/// The landmarks' work that can run now (docs/building.md §2, Order), each target once what it
/// reads is built as it will stay (its readiness in `left`, crate::agent::steps: a worldwide job of
/// the pass that's stale, about to make it again, counts as left: what read it would be built
/// twice), none waiting for the z6 tiles but the overlays (they read the built z6 tiles: after the
/// last, `last`): the candidates once the pass's hiking-route ends are made; a tile's peaks once its
/// candidates are, the pass's summits and the terrain packs they read; the items' facts and
/// pageviews once every candidate is; the rest of the heritage chain once the heritage sites are;
/// the landmark points and the overlays once those are (on the pass's heritage, never today's
/// meanwhile). They don't wait for each other otherwise: the heritage chain (an hour and more of
/// network) runs beside the candidates. The landmark points and the overlays are gated by time
/// (`gate_open`, `way`'s gaps): the points at most hourly while z6 tiles build (`MARKS_EVERY_S`),
/// the overlays every `OVERLAYS_EVERY_S`; both at once after the last z6 tile. With it, the steps
/// with targets held, each with what they wait for (`Planned::held`); the time gates aren't a wait.
/// What it finds left of its steps goes into `left`.
#[allow(clippy::too_many_arguments)]
fn landmarks_work(
    x: &KeyCtx,
    done: &Keys,
    left: &mut Left,
    last: bool,
    way: Publishing,
) -> (Vec<Work>, Vec<(String, String)>) {
    let (cov, date, m) = (x.cov, x.date, x.m.whole());
    let stale = |map: &BTreeMap<String, String>, t: &str, k: &str| map.get(t).map(String::as_str) != Some(k);
    let mut out = Vec::new();
    let mut held: Vec<(String, String)> = Vec::new();
    // (Each of a step's stale targets that can run, the rest held, said.)
    let mut take = |step: &str, targets: Vec<(String, String)>, left: &Left, out: &mut Vec<Work>| {
        let mut worked = Worked::new(left);
        let (go, wait): (Vec<_>, Vec<_>) = targets.into_iter().partition(|(t, _)| worked.ready(step, t));
        if let Some(n) = held_note(step, wait.iter().map(|(t, _)| t.as_str()), &mut worked) {
            held.push((step.to_string(), n));
        }
        if !go.is_empty() {
            out.push(Work { step: step.into(), targets: go });
        }
    };
    // (None while the spacing their extract reads isn't known: the candidates wait, and what reads
    // them.)
    let keyed = pois_keys(x);
    if keyed.is_none() {
        left.unknown.insert("spacing");
    }
    let units: Vec<(TileId, String)> = keyed.clone().unwrap_or_default();
    left.world("trailends", !m.contains_key(&format!("work/trailends/{date}")) || trailends_work(x, done).is_some());
    left.world("summits", !m.contains_key(&format!("work/summits/{date}")) || summits_work(x, done).is_some());
    let stale_pois: Vec<(String, String)> =
        units.iter().filter(|(u, k)| stale(&done.pois, &u.slash(), k)).map(|(u, k)| (u.slash(), k.clone())).collect();
    left.world("pois", keyed.is_none());
    left.set("pois", stale_pois.iter().map(|t| t.0.clone()));
    // (Before keyed candidates nothing of the chain is known: none of it is said.)
    let stale_peaks: Vec<(String, String)> = if keyed.is_some() {
        peaks_keys(x)
            .into_iter()
            .filter(|(u, k)| stale(&done.peaks, &u.slash(), k))
            .map(|(u, k)| (u.slash(), k))
            .collect()
    } else {
        Vec::new()
    };
    left.world("peaks", keyed.is_none());
    left.set("peaks", stale_peaks.iter().map(|t| t.0.clone()));
    // (The lo packs each stale peaks tile waits for: those its record says it read.)
    for (t, _) in &stale_peaks {
        along_add_built(&mut left.along, "peaks", t, x);
    }
    // (The items are left without candidates now: their key reads them.)
    let pois_now = if keyed.is_some() { current_pois(cov, date, m) } else { Vec::new() };
    let items = (!pois_now.is_empty()).then(|| items_key(x));
    let items_stale = items.as_ref().filter(|k| done.lo.get("items") != Some(*k));
    left.world("items", items.is_none() || items_stale.is_some());
    // (With no key for the heritage sites (no registers accepted yet) nothing heritage-related runs,
    // an older heritage-sources there or not.)
    if heritage_sites_key(x).is_none() {
        left.unknown.insert("registers");
        left.world("heritage-sites", true);
    } else {
        left.world("heritage-sites", heritage_sites_work(x, done).is_some());
    }
    let heritage = heritage_key(x);
    let heritage_stale = heritage.clone().filter(|k| done.lo.get("heritage") != Some(k));
    left.world("heritage", heritage.is_none() || heritage_stale.is_some());
    take("pois", stale_pois, left, &mut out);
    take("peaks", stale_peaks, left, &mut out);
    // (Held for the candidates, the items say so only when stale on the candidates there now: a
    // candidates' run that writes the same files leaves their key as it is.)
    take("items", items_stale.map(|k| ("items".to_string(), k.clone())).into_iter().collect(), left, &mut out);
    take("heritage", heritage_stale.map(|k| ("heritage".to_string(), k)).into_iter().collect(), left, &mut out);
    let marks_k = marks_key(x);
    let marks_stale = keyed.is_some() && done.lo.get("marks").map(String::as_str) != Some(marks_k.as_str());
    left.world("marks", marks_stale);
    let overlays = overlays_key(x).filter(|k| done.lo.get("overlays") != Some(k));
    left.world("overlays", overlays.is_some());
    if !m.contains_key(landmarks::markconv::HERITAGE_DOTS) {
        left.unknown.insert("heritage-dots");
    }
    // (Gated by time once ready: not held then.)
    let marks = marks_stale.then(|| ("marks".to_string(), marks_k));
    if ready("marks", "marks", left) {
        if gate_open(last, way.since_marks, MARKS_EVERY_S) {
            take("marks", marks.into_iter().collect(), left, &mut out);
        }
    } else {
        take("marks", marks.into_iter().collect(), left, &mut out);
    }
    // (The overlays on their own gate, from the dots the last marks run wrote, whether or not
    // the marks are current: under z6 tiles arriving every minute they rarely are.)
    let overlays = overlays.map(|k| ("overlays".to_string(), k));
    match readiness("overlays", "overlays", left) {
        Ready::Yes => {
            if gate_open(last, way.since_overlays, OVERLAYS_EVERY_S) {
                take("overlays", overlays.into_iter().collect(), left, &mut out);
            }
        }
        Ready::Unknown(_) => {}
        Ready::Waits(_) => take("overlays", overlays.into_iter().collect(), left, &mut out),
    }
    (out, held)
}

/// Whether the landmark points' inputs are built as `landmarks_work` decides it (the candidates,
/// their peaks, the items and the heritage chain, each current), so the points may run: the
/// checklist's view of the points and overlays, whatever the chain before them can be told.
fn marks_ready(x: &KeyCtx, done: &Keys) -> bool {
    let (cov, date, m) = (x.cov, x.date, x.m.whole());
    let stale = |map: &BTreeMap<String, String>, t: &str, k: &str| map.get(t).map(String::as_str) != Some(k);
    let Some(units) = pois_keys(x) else { return false };
    let pois_built = m.contains_key(&format!("work/trailends/{date}"))
        && trailends_work(x, done).is_none()
        && units.iter().all(|(u, k)| !stale(&done.pois, &u.slash(), k));
    let peaks_built = pois_built
        && m.contains_key(&format!("work/summits/{date}"))
        && summits_work(x, done).is_none()
        && peaks_keys(x).iter().all(|(u, k)| !stale(&done.peaks, &u.slash(), k));
    let pois_now = if peaks_built { current_pois(cov, date, m) } else { Vec::new() };
    let items_built = !pois_now.is_empty() && done.lo.get("items").map(String::as_str) == Some(items_key(x).as_str());
    items_built
        && heritage_sites_key(x).is_some()
        && heritage_sites_work(x, done).is_none()
        && heritage_key(x).is_some_and(|k| done.lo.get("heritage") == Some(&k))
}

/// The 3D buildings' sources fetched onto the NAS (bld::bld::fetch, `scenic-build bld-fetch`): the
/// pinned release's files and GHSL's tiles meeting the coverage grown by
/// `roadcore::geo::NEAR_COVERAGE_KM`. (2, task #862: grown by roadcore::geo's Earth.)
pub const BLD_FETCH_V: u32 = 2;

/// bld-fetch's key (network): the declared release (`inputs` "bld-key": the release while the
/// declarations name what the code had, bld::bld::sources::declared) and the whole coverage. Not the footers it reads and
/// writes (`footers.json.gz`): a release's files never change, so the release names them, and a key
/// on what the job writes would run it a second time for its own sake.
pub(crate) fn bld_fetch_key(x: &KeyCtx) -> String {
    key_now("bld-fetch", "bld-fetch", false, x)
}

/// Whether the release's sources are here (`inputs` "bld-release", bld::bld::sources::digests:
/// the declared release when its indexes read, "" before anything was downloaded); None when they can't be
/// read now ("?"), or weren't asked about (no entry, or no "bld-key": the sources not declared): no
/// 3D buildings' work then.
pub(crate) fn bld_sources<'m>(inputs: impl Manifest<'m>) -> Option<bool> {
    match inputs.get("bld-release").map(String::as_str) {
        None | Some("?") => None,
        Some(_) if !inputs.contains_key("bld-key") => None,
        Some(r) => Some(!r.is_empty()),
    }
}

/// The 3D buildings' targets (docs/buildings3d.md §3.1–3.2), each with its key (`key_now`), done
/// or not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BldTargets {
    /// `bldprep T`: the z6 tiles within 1 km of the coverage (so a tile's neighbours within the
    /// fill's 620 m are prepared too) with a downloaded row group or GHSL tile meeting them
    /// (`inputs` "bldprep 6/x/y": what it reads, bld::bld::sources).
    pub prep: Vec<(String, String)>,
    /// `bldtiles T`: the z6 tiles meeting the coverage (its buffers included).
    pub tiles: Vec<(String, String)>,
    /// `bldfield-lo Q`: the z3 tiles holding a `bldtiles` target, each with its `bldtiles` targets.
    pub lo: Vec<(String, String, Vec<String>)>,
}

/// The 3D buildings' targets for the coverage `cov`, the manifest `m` and the sources (`inputs`).
pub fn bld_targets(x: &KeyCtx) -> BldTargets {
    let sources = bld_sources(x.inputs) == Some(true);
    let mut out = BldTargets::default();
    for (tx, ty, shapes) in bld_tiles(x.cov, x.shadow()).iter() {
        let t = format!("6/{tx}/{ty}");
        if sources && x.inputs.contains_key(&format!("bldprep {t}")) {
            out.prep.push((t.clone(), key_now("bldprep", &t, false, x)));
        }
        if shapes.is_some() {
            out.tiles.push((t.clone(), key_now("bldtiles", &t, false, x)));
        }
    }
    let mut by_q: BTreeMap<(u32, u32), Vec<String>> = BTreeMap::new();
    for (t, _) in &out.tiles {
        if let Some(u) = TileId::parse(t) {
            by_q.entry((u.x >> 3, u.y >> 3)).or_default().push(t.clone());
        }
    }
    for ((qx, qy), ts) in by_q {
        let q = format!("3/{qx}/{qy}");
        out.lo.push((q.clone(), key_now("bldfield-lo", &q, false, x), ts));
    }
    out
}

/// The z6 tiles within 1 km of the coverage, each with, when it meets the coverage itself, the
/// coverage's shapes over it grown by 1 km (`idents::shapes_geo`): what `bld_targets` reads of
/// the coverage. Kept for the coverage last asked about (the plan, the checklist and the forecast
/// each ask, several times a loop; the shapes' fingerprints over 380 tiles are seconds of work):
/// the plan's in one slot, a shadow plan's (`shadow`: theplan's, of a round maybe older) in
/// another, so a shadow never puts out what the plan's next round finds. Either slot answers
/// either. Made with no lock held.
type BldTiles = std::sync::Arc<Vec<(u32, u32, Option<String>)>>;
pub(crate) fn bld_tiles(cov: &Coverage, shadow: bool) -> BldTiles {
    static KEPT: std::sync::Mutex<[Option<(String, BldTiles)>; 2]> = std::sync::Mutex::new([None, None]);
    // (The coverage by what shapes_key and meets_rect read, its rings, buffer, water and countries,
    // without reading the rings' points again: `Coverage::identity`.)
    let id = cov.identity();
    let kept =
        KEPT.lock().unwrap_or_else(|e| e.into_inner()).iter().flatten().find(|(k, _)| *k == id).map(|(_, v)| v.clone());
    if let Some(v) = kept {
        return v;
    }
    let mut v = Vec::new();
    for x in 0..64u32 {
        for y in 0..64u32 {
            let b = codecs::hipack::tile_bounds(6, x, y);
            let near = codecs::hipack::grow(b, 1.0);
            if cov.meets_rect(near) {
                v.push((x, y, cov.meets_rect(b).then(|| super::idents::shapes_geo(cov, TileId { z: 6, x, y }))));
            }
        }
    }
    let v = std::sync::Arc::new(v);
    KEPT.lock().unwrap_or_else(|e| e.into_inner())[usize::from(shadow)] = Some((id, v.clone()));
    v
}

/// Z6 tile (x, y) and its 8 neighbours, rows from the north (None past the world's edge: not
/// wrapped across the antimeridian, as bldtiles reads them: bld::bld::job::work_files).
pub(crate) fn bld_around(x: u32, y: u32) -> Vec<(Option<u32>, Option<u32>)> {
    let c = |v: u32, d: i64| u32::try_from(v as i64 + d).ok().filter(|&v| v < 64);
    (-1i64..=1)
        .flat_map(|dy| (-1i64..=1).map(move |dx| (dx, dy)))
        .map(|(dx, dy)| (c(x, dx), c(y, dy)))
        .map(|(a, b)| if a.is_some() && b.is_some() { (a, b) } else { (None, None) })
        .collect()
}

/// The normalized files and tiles no target has any more (the coverage shrank): prune targets
/// ("bldprep 6/x/y", "bldtiles 6/x/y": its packs, the field's mid and what it asked of the coverage, "bldfield-lo 3/x/y"). The
/// files only while the sources read (an index missing would make every tile seem to read nothing).
fn prune_bld(m: &BTreeMap<String, String>, tt: &BldTargets, sources: bool) -> Option<Work> {
    let prep: BTreeSet<String> = tt.prep.iter().map(|t| t.0.replace('/', "-")).collect();
    let tiles: BTreeSet<String> = tt.tiles.iter().map(|t| t.0.replace('/', "-")).collect();
    let lo: BTreeSet<String> = tt.lo.iter().map(|t| t.0.replace('/', "-")).collect();
    let mut t: BTreeSet<String> = BTreeSet::new();
    let pack = format!("layers/{}/hi/", bld::bld::LAYER);
    let fpack = format!("layers/{}/hi/", bld::bld::field::LAYER);
    let flo = format!("layers/{}/lo/", bld::bld::field::LAYER);
    // (A tile's prepared files, each folder of them: bld::bld::PREPARED.)
    let prepared = bld::bld::PREPARED.map(|p| (p, &prep, "bldprep"));
    for (prefix, keep, kind) in prepared.into_iter().chain([
        (pack.as_str(), &tiles, "bldtiles"),
        (fpack.as_str(), &tiles, "bldtiles"),
        ("work/bldfield-mid/", &tiles, "bldtiles"),
        ("work/asked/bldtiles/", &tiles, "bldtiles"),
        (flo.as_str(), &lo, "bldfield-lo"),
    ]) {
        if kind == "bldprep" && !sources {
            continue;
        }
        for (l, _) in m.under(&prefix) {
            let d = &l[prefix.len()..];
            // (A side file whose normalized file is gone, too: bldprep drops both or neither.)
            let lone = prefix == bld::bld::SIDE && !m.contains_key(&format!("{}{d}", bld::bld::WORK));
            if TileId::parse(d).is_some() && (!keep.contains(d) || lone) {
                t.insert(format!("{kind} {}", d.replace('-', "/")));
            }
        }
    }
    (!t.is_empty()).then(|| Work { step: "prune".into(), targets: t.into_iter().map(|x| (x, String::new())).collect() })
}

/// The 3D buildings' chain (docs/buildings3d.md §3.3), the work that can run now: the sources'
/// fetch when its key changed (beside the rest: what's here is prepared meanwhile, a file fetched
/// later changes the keys of the tiles it meets), what no target has any more pruned, the stale
/// `bldprep` targets, then the stale `bldtiles` targets whose tile and neighbours are prepared as
/// they will stay (none before the sources are here); each step's tiles by `rank` (the regions' order). None of it while the sources'
/// indexes can't be read now.
pub fn bld_work(x: &KeyCtx, done: &Keys, rank: &dyn Fn(&str) -> BldRank) -> Vec<Work> {
    bld_work_in(x, done, rank, &mut Left::default())
}

/// `bld_work`, what it finds left of its steps put in `left`.
fn bld_work_in(x: &KeyCtx, done: &Keys, rank: &dyn Fn(&str) -> BldRank, left: &mut Left) -> Vec<Work> {
    let Some(sources) = bld_sources(x.inputs) else { return Vec::new() };
    let mut out = Vec::new();
    if !sources {
        left.unknown.insert("bld-sources");
    }
    let k = bld_fetch_key(x);
    if done.lo.get("bld-fetch") != Some(&k) {
        out.push(Work { step: "bld-fetch".into(), targets: vec![("bld-fetch".into(), k)] });
    }
    let tt = bld_targets(x);
    out.extend(prune_bld(x.m.whole(), &tt, sources));
    let prep: Vec<(String, String)> = tt.prep.iter().filter(|(t, k)| done.bldprep.get(t) != Some(k)).cloned().collect();
    left.set("bldprep", prep.iter().map(|t| t.0.clone()));
    // (Each target once what it reads is: crate::agent::steps' declaration.)
    let mut prep: Vec<(String, String)> = {
        let mut worked = Worked::new(&*left);
        prep.into_iter().filter(|(t, _)| worked.ready("bldprep", t)).collect()
    };
    let tiles_stale: Vec<(String, String)> =
        tt.tiles.iter().filter(|(t, k)| done.bldtiles.get(t) != Some(k)).cloned().collect();
    left.set("bldtiles", tiles_stale.iter().map(|t| t.0.clone()));
    let (mut tiles, lo): (Vec<(String, String)>, Vec<(String, String)>) = {
        let mut worked = Worked::new(&*left);
        let tiles = tiles_stale.into_iter().filter(|(t, _)| worked.ready("bldtiles", t)).collect();
        // The field's lo levels once every bldtiles target of their z3 tile is done as it will stay.
        let lo = tt
            .lo
            .iter()
            .filter(|(q, k, _)| done.bldfield_lo.get(q) != Some(k) && worked.ready("bldfield-lo", q))
            .map(|(q, k, _)| (q.clone(), k.clone()))
            .collect();
        (tiles, lo)
    };
    prep.sort_by_cached_key(|t| rank(&t.0));
    tiles.sort_by_cached_key(|t| rank(&t.0));
    for (step, targets) in [("bldprep", prep), ("bldtiles", tiles), ("bldfield-lo", lo)] {
        if !targets.is_empty() {
            out.push(Work { step: step.into(), targets });
        }
    }
    out
}

/// The 3D buildings' chain's first stale step, as if each before it succeeded (`remaining`: the
/// checklist's and the forecast's view): the fetch, every stale `bldprep`, every stale `bldtiles`.
fn bld_next(x: &KeyCtx, done: &Keys) -> Option<Work> {
    bld_sources(x.inputs)?;
    let k = bld_fetch_key(x);
    if done.lo.get("bld-fetch") != Some(&k) {
        return Some(Work { step: "bld-fetch".into(), targets: vec![("bld-fetch".into(), k)] });
    }
    let tt = bld_targets(x);
    let prep: Vec<(String, String)> = tt.prep.into_iter().filter(|(t, k)| done.bldprep.get(t) != Some(k)).collect();
    if !prep.is_empty() {
        return Some(Work { step: "bldprep".into(), targets: prep });
    }
    let tiles: Vec<(String, String)> = tt.tiles.into_iter().filter(|(t, k)| done.bldtiles.get(t) != Some(k)).collect();
    if !tiles.is_empty() {
        return Some(Work { step: "bldtiles".into(), targets: tiles });
    }
    let lo: Vec<(String, String)> =
        tt.lo.into_iter().filter(|(q, k, _)| done.bldfield_lo.get(q) != Some(k)).map(|(q, k, _)| (q, k)).collect();
    (!lo.is_empty()).then(|| Work { step: "bldfield-lo".into(), targets: lo })
}

/// A z6 tile's place in the 3D buildings' order (`bld_rank`).
pub type BldRank = (usize, (i32, i32, u32, u32));

/// A z6 tile's place in the 3D buildings' order: the first of `regions` (in the order they're
/// built) whose coverage meets it, then `spatial_order`.
fn bld_rank<'a>(regions: &'a [&'a Coverage]) -> impl Fn(&str) -> BldRank + 'a {
    move |t: &str| {
        let Some(u) = TileId::parse(t) else { return (usize::MAX, (0, 0, 0, 0)) };
        let b = codecs::hipack::tile_bounds(6, u.x, u.y);
        (regions.iter().position(|c| c.meets_rect(b)).unwrap_or(usize::MAX), spatial_order(u))
    }
}

/// The depth chain's targets (docs/steps.md §3): every z6 tile within `REACH_KM` of the coverage
/// that a source with a grid finer than the lo packs' meets (`depth`: its hi packs, zooms 9–16),
/// and every z3 tile within it that a depth source meets (`depth-lo`: its lo packs, zooms 3–8, the
/// depth and its shading, after its z6 tiles), each with its key; the targets whose water digests
/// aren't worked out yet (`unknown`, by step) wait.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DepthTargets {
    pub lo: Vec<(String, String)>,
    pub hi: Vec<(String, String)>,
    /// The lake-depth step's (terrain::depth::lakes): every z6 tile near the coverage while a source
    /// it makes is declared, and under its "none" key a z6 tile with its packs or its record of
    /// what it asked of the terrain and no target now (its run drops them).
    pub lakes: Vec<(String, String)>,
    pub unknown: Vec<(&'static str, String)>,
}

/// The depth's version line in its keys: its steps' versions, its tiles' codec
/// (terrain::depth::fall::version) and its shading's (codecs::shade_codec::version).
pub(crate) fn depth_versions(step: &str) -> String {
    format!(
        "{step} {} {}; {}; {}",
        terrain::depth::build::DEPTH_V,
        terrain::depth::build::DEPTH_LO_V,
        terrain::depth::fall::version(),
        codecs::shade_codec::version()
    )
}

/// What a depth z6 tile's water digest is made from (`WaterIdx`'s from): at z6–8 its tiles and two
/// rings around them (the coarse levels it composes over it and a ring, each block reading a ring
/// past it), and at each zoom from z9 to z14 a grid of that zoom meets (those its blocks compose:
/// `compose::composes_at`; a grid of z15–16 at z14, which they're drawn from) its tiles and the
/// ring around them, as the depth reads them, the rivers too (`depth_hi_water`).
pub const DEPTH_WATER_FROM: &str = "depth z6-8 ring 2, z9-14 of a grid's zoom (z15-16 as z14) ring 1, +rivers";
/// A depth assembly's: its z3 tile's z3–8, the rivers too ("depth 3/x/y": `depth_lo_water`).
pub const DEPTH_LO_WATER_FROM: &str = "depth z3-8 +rivers";

/// The z3 tiles (assemblies) and z6 tiles (z6 tiles) the depth builds for the coverage and its
/// declared sources (`DepthTargets`).
pub fn depth_tiles(
    cov: &Coverage,
    sources: &[terrain::depth::grids::DepthSource],
) -> (Vec<(u32, u32)>, Vec<(u32, u32)>) {
    let deg =
        |b: [i32; 4]| [f64::from(b[0]) * 1e-7, f64::from(b[1]) * 1e-7, f64::from(b[2]) * 1e-7, f64::from(b[3]) * 1e-7];
    let (mut lo, mut hi) = (Vec::new(), Vec::new());
    if sources.is_empty() {
        return (lo, hi);
    }
    for qx in 0..8u32 {
        for qy in 0..8u32 {
            let b = codecs::hipack::tile_bounds(3, qx, qy);
            if !cov.meets_rect_depth(codecs::hipack::grow(b, terrain::depth::build::REACH_KM))
                || !sources.iter().any(|s| s.max_zoom_in(deg(b)).is_some())
            {
                continue;
            }
            lo.push((qx, qy));
            for x in qx * 8..qx * 8 + 8 {
                for y in qy * 8..qy * 8 + 8 {
                    let b6 = codecs::hipack::tile_bounds(6, x, y);
                    if cov.meets_rect_depth(codecs::hipack::grow(b6, terrain::depth::build::REACH_KM))
                        && sources
                            .iter()
                            .any(|s| s.max_zoom_in(deg(b6)).is_some_and(|z| z > terrain::depth::build::LO.1))
                    {
                        hi.push((x, y));
                    }
                }
            }
        }
    }
    (lo, hi)
}

/// The depth's targets' tiles for GC (agentcore::agent::gc::DepthKeep, at `now`): the z3 and z6 tiles
/// `depth_tiles` finds, whatever their water's keys (a target waiting for its water is still one),
/// and the z6 tile and ring of each lake-depth target not yet made once (`done`).
/// None while the depth's sources can't be read, or none is declared, or the coverage is empty: no
/// depth pack is dropped then.
pub fn depth_kept(
    cov: &Coverage,
    m: &BTreeMap<String, String>,
    tiles: &TerrainTiles,
    done: &Keys,
    now: u64,
) -> Option<agentcore::agent::gc::DepthKeep> {
    let sources = tiles.depth(m)?;
    if sources.is_empty() || (cov.shapes.is_empty() && cov.depth_only.is_empty()) {
        return None;
    }
    let (lo, hi) = depth_tiles(cov, &sources);
    let mut hi: BTreeSet<(u32, u32)> = hi.into_iter().collect();
    // (A lake-depth target never made yet may still give its tile and ring a depth target, as the
    // sources it makes did by their indexes before task #959: their depth packs kept meanwhile.)
    for t in lake_tiles(cov, &sources) {
        if !done.lake_depth.contains_key(&format!("6/{}/{}", t.0, t.1)) {
            hi.extend(terrain::depth::lakes::ring(t));
        }
    }
    Some(agentcore::agent::gc::DepthKeep { at: now, lo: lo.into_iter().collect(), hi })
}

/// The depth's targets that read the water, by tile: the assemblies (z3), then the z6 tiles.
fn depth_water_targets(cov: &Coverage, sources: &[terrain::depth::grids::DepthSource]) -> Vec<(u8, (u32, u32))> {
    let (lo, hi) = depth_tiles(cov, sources);
    lo.into_iter().map(|q| (3, q)).chain(hi.into_iter().map(|t| (6, t))).collect()
}

/// A depth target that reads the water ("depth 3/x/y", "depth 6/x/y"), and what decides the tiles
/// it reads (`WaterIdx`'s from).
fn depth_water_want(z: u8, t: (u32, u32)) -> (String, String) {
    let from = if z == 3 { DEPTH_LO_WATER_FROM } else { DEPTH_WATER_FROM };
    (format!("depth {z}/{}/{}", t.0, t.1), from.to_string())
}

/// What the plan asks of the water's digests: the depth's targets that read the water, by name
/// (`depth_water_want`), never with their tiles (`depth_water_reads`: a z6 tile's are tens of
/// thousands, 3 GB for the world's targets held at once, task #1251).
pub fn depth_water_wants(cov: &Coverage, sources: &[terrain::depth::grids::DepthSource]) -> Vec<(String, String)> {
    depth_water_targets(cov, sources).into_iter().map(|(z, t)| depth_water_want(z, t)).collect()
}

/// The water the depth's targets read (`depth_water_wants`, each with its tiles), as the
/// terrain-water job works their digests out: an assembly's z3–8 tiles (`depth_lo_water`), a z6
/// tile's `depth_hi_water`, the rivers in both.
pub fn depth_water_reads(
    cov: &Coverage,
    sources: &[terrain::depth::grids::DepthSource],
) -> Vec<codecs::terrain_water::Reads> {
    depth_water_targets(cov, sources)
        .into_iter()
        .map(|(z, t)| {
            let (name, from) = depth_water_want(z, t);
            (name, from, if z == 3 { depth_lo_water(t) } else { depth_hi_water(sources, t) })
        })
        .collect()
}

/// The water tiles z3 tile `q`'s assembly reads: its tiles at each zoom it composes (z3–8).
fn depth_lo_water(q: (u32, u32)) -> Vec<(u8, u32, u32)> {
    let (lo, hi) = terrain::depth::build::LO;
    (lo..=hi)
        .flat_map(|z| {
            let s = 1u32 << (z - 3);
            (q.0 * s..(q.0 + 1) * s).flat_map(move |x| (q.1 * s..(q.1 + 1) * s).map(move |y| (z, x, y)))
        })
        .collect()
}

/// Z6 tile `t` grown by the blocks' margin (`PAD` pixels) at zoom `z`, as a lon/lat box: what a
/// block of it at `z` tests and reads the sources over (`window_box`).
fn depth_hi_box(t: (u32, u32), z: u8) -> [f64; 4] {
    use terrain::depth::compose::PAD;
    let s = 1i64 << (z - 6);
    let side = (s * 256) as usize + 2 * PAD;
    terrain::depth::grids::window_box(
        z,
        i64::from(t.0) * s * 256 - PAD as i64,
        i64::from(t.1) * s * 256 - PAD as i64,
        side,
        side,
    )
}

/// The zooms of `HI` z6 tile `t`'s depth composes: those where a grid of that zoom meets the tile
/// with the blocks' margin there (terrain::depth::compose::composes_at), as `build`'s blocks test.
fn depth_hi_zooms(sources: &[terrain::depth::grids::DepthSource], t: (u32, u32)) -> Vec<u8> {
    use terrain::depth::build::HI;
    (HI.0..=HI.1).filter(|&z| terrain::depth::compose::composes_at(sources, depth_hi_box(t, z), z)).collect()
}

/// The water tiles z6 tile `t`'s depth reads: at z6–8 its tiles and two rings around them (its
/// coarse levels are composed over it and a ring, a block reading a ring past it); at each zoom it
/// composes (`depth_hi_zooms`), its tiles and the ring of one around them, a zoom past the
/// basemap's z14 read as z14 (z15–16 are drawn from z14's polygons, and a grid of z15–16 alone
/// composes no z14). A change at a zoom from z9 it never composes isn't among them.
fn depth_hi_water(sources: &[terrain::depth::grids::DepthSource], t: (u32, u32)) -> Vec<(u8, u32, u32)> {
    use terrain::depth::build::{coarse_areas, Area, LO, PIECE_Z};
    let (lo0, lo1) = (PIECE_Z, LO.1);
    let fine = depth_hi_zooms(sources, t).into_iter().map(|z| z.min(terrain::depth::build::WATER_Z)).map(|z| {
        let s = 1u32 << (z - 6);
        (z, Area { x0: t.0 * s, y0: t.1 * s, nx: s, ny: s })
    });
    // (A set, not a scan of `out`: a z14 tile's ring alone is ~66k tiles.)
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<(u8, u32, u32)> = Vec::new();
    for (z, a) in (lo0..=lo1).flat_map(|z| coarse_areas(t, z).into_iter().map(move |a| (z, a))).chain(fine) {
        let n = 1i64 << z;
        let (x0, y0) = (i64::from(a.x0), i64::from(a.y0));
        for ty in (y0 - 1..=y0 + i64::from(a.ny)).filter(|ty| (0..n).contains(ty)) {
            for tx in (x0 - 1..=x0 + i64::from(a.nx)).filter(|tx| (0..n).contains(tx)) {
                let k = (z, tx as u32, ty as u32);
                if seen.insert(k) {
                    out.push(k);
                }
            }
        }
    }
    out
}

/// The depth's targets with their keys (`steps::derived_key`; those whose key can't be worked out
/// now, their water digests not made, in `unknown`); None while its sources can't be read or
/// there's no water source (no basemap yet).
pub fn depth_targets(x: &KeyCtx) -> Option<DepthTargets> {
    let sources = x.tiles.depth(x.m)?;
    terrain::terrain_pack::water_source_pin(x.m)?;
    let (lo, hi) = depth_tiles(x.cov, &sources);
    let mut out = DepthTargets::default();
    let lo = lo.into_iter().map(|q| ("depth-lo", format!("3/{}/{}", q.0, q.1)));
    let hi = hi.into_iter().map(|(tx, ty)| ("depth", format!("6/{tx}/{ty}")));
    let lakes: Vec<String> = lake_tiles(x.cov, &sources).into_iter().map(|(tx, ty)| format!("6/{tx}/{ty}")).collect();
    for (step, t) in lo.chain(hi).chain(lakes.iter().map(|t| ("lake-depth", t.clone()))) {
        match super::steps::derived_key(step, &t, x) {
            Some(k) if step == "depth" => out.hi.push((t, k)),
            Some(k) if step == "lake-depth" => out.lakes.push((t, k)),
            Some(k) => out.lo.push((t, k)),
            None => out.unknown.push((step, t)),
        }
    }
    // (A z6 tile with packs or its record of what it asked of the terrain, and no target now: its
    // run drops them.)
    let at: BTreeSet<&String> = lakes.iter().collect();
    let asked = "work/asked/lake-depth/";
    let had: BTreeSet<String> = terrain::depth::lakes::named(x.m)
        .map(|(_, t, _)| format!("6/{}/{}", t.0, t.1))
        .chain(
            x.m.under(&asked)
                .filter_map(|(l, _)| TileId::parse(&l[asked.len()..]).filter(|u| u.z == 6).map(|u| u.slash())),
        )
        .collect();
    for t in had.into_iter().filter(|t| !at.contains(t)) {
        if let Some(k) = super::steps::none_key("lake-depth", &t) {
            out.lakes.push((t, k));
        }
    }
    Some(out)
}

/// The lake-depth step's z6 tiles: those near the coverage (`coverage_tiles`, the terrain's, whose
/// z12 tiles the small lakes' slope reads) while a source it makes is declared.
pub fn lake_tiles(cov: &Coverage, sources: &[terrain::depth::grids::DepthSource]) -> Vec<(u32, u32)> {
    if !sources.iter().any(|s| s.made.is_some()) {
        return Vec::new();
    }
    coverage_tiles(cov).into_values().flatten().collect()
}

/// The depth chain's work that can run now: the stale z6 tiles; the stale assemblies whose z6 tiles
/// are done as they'll stay (their hi packs are in the assemblies' keys).
pub fn depth_work(x: &KeyCtx, done: &Keys) -> Vec<Work> {
    depth_work_in(x, done, &mut Left::default())
}

/// `depth_work`, what it finds left of its steps put in `left`.
fn depth_work_in(x: &KeyCtx, done: &Keys, left: &mut Left) -> Vec<Work> {
    let Some(dt) = depth_targets(x) else { return Vec::new() };
    // (The lakes' estimates first, reading no depth; a depth target waits for those it reads.)
    let lakes: Vec<(String, String)> =
        dt.lakes.iter().filter(|(t, k)| done.lake_depth.get(t) != Some(k)).cloned().collect();
    left.set("lake-depth", lakes.iter().map(|t| t.0.clone()));
    let hi: Vec<(String, String)> = dt.hi.iter().filter(|(t, k)| done.depth.get(t) != Some(k)).cloned().collect();
    // (A target is left while stale, or while one of its packs is in a hand-off waiting to be
    // merged: such a pack isn't in the manifest its readers' keys read yet, so they would run again
    // once it is. A target whose key can't be worked out now is left too: what reads it waits,
    // what doesn't runs.)
    left.set("depth", hi.iter().map(|t| t.0.clone()));
    // (What a target reads where what's built says, past its name: the terrain under an enclosed
    // sea, for those meeting one.)
    for (step, list) in [("depth", &dt.hi), ("depth-lo", &dt.lo)] {
        for (t, _) in list {
            along_add_built(&mut left.along, step, t, x);
        }
    }
    for (step, t) in &dt.unknown {
        left.set(*step, [t.clone()]);
    }
    let layers = [terrain::depth::LAYER, terrain::depth::CLASS_LAYER, terrain::depth::SHADE_LAYER];
    let handed = |level: &str, z: u8| -> Vec<String> {
        let pres: Vec<String> = layers.iter().map(|l| format!("layers/{l}/{level}/{z}-")).collect();
        done.handed
            .iter()
            .filter_map(|l| pres.iter().find_map(|p| l.strip_prefix(p.as_str())))
            .filter_map(|r| TileId::parse(&format!("{z}-{r}")))
            .map(|u| u.slash())
            .collect()
    };
    left.set("depth", handed("hi", 6));
    left.set("depth-lo", dt.lo.iter().filter(|(t, k)| done.depth_lo.get(t) != Some(k)).map(|t| t.0.clone()));
    left.set("depth-lo", handed("lo", 3));
    let mut worked = Worked::new(&*left);
    let lo: Vec<(String, String)> =
        dt.lo.iter().filter(|(t, k)| done.depth_lo.get(t) != Some(k) && worked.ready("depth-lo", t)).cloned().collect();
    // (The root once no assembly is left: its key reads their packs, so it isn't made while one
    // runs and again after it.)
    let root = if worked.ready("depth-root", "depth-root") { depth_root_work(x, done) } else { None };
    let hi: Vec<(String, String)> = hi.into_iter().filter(|(t, _)| worked.ready("depth", t)).collect();
    // (A lake-depth target once the terrain hi packs it reads are made: a region just added runs
    // it once, after its terrain, not before and again after; a drop at once.)
    let lakes: Vec<(String, String)> =
        lakes.into_iter().filter(|(t, k)| is_none_key("lake-depth", t, k) || worked.ready("lake-depth", t)).collect();
    let mut out = Vec::new();
    for (step, targets) in [("lake-depth", lakes), ("depth", hi), ("depth-lo", lo)] {
        if !targets.is_empty() {
            out.push(Work { step: step.into(), targets });
        }
    }
    out.extend(root);
    out
}

/// The depth chain's first stale step, as if each before it succeeded (`remaining`).
fn depth_next(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let dt = depth_targets(x)?;
    let lakes: Vec<(String, String)> =
        dt.lakes.into_iter().filter(|(t, k)| done.lake_depth.get(t) != Some(k)).collect();
    if !lakes.is_empty() {
        return Some(Work { step: "lake-depth".into(), targets: lakes });
    }
    let hi: Vec<(String, String)> = dt.hi.into_iter().filter(|(t, k)| done.depth.get(t) != Some(k)).collect();
    if !hi.is_empty() {
        return Some(Work { step: "depth".into(), targets: hi });
    }
    let lo: Vec<(String, String)> = dt.lo.into_iter().filter(|(t, k)| done.depth_lo.get(t) != Some(k)).collect();
    if !lo.is_empty() {
        return Some(Work { step: "depth-lo".into(), targets: lo });
    }
    depth_root_work(x, done)
}

/// The depth root's key (terrain::depth::build::build_root): its version, the depth's versions and
/// every lo pack of the three layers by content (an assembly made again, or a z3 tile's dropped,
/// makes it again); None with no lo pack (and no root to drop).
pub fn depth_root_key(x: &KeyCtx) -> Option<String> {
    let m = x.m.whole();
    let lo = [terrain::depth::LAYER, terrain::depth::CLASS_LAYER, terrain::depth::SHADE_LAYER].iter().any(|layer| {
        let p = format!("layers/{layer}/lo/");
        m.range(p.clone()..).next().is_some_and(|(l, _)| l.starts_with(&p))
    });
    if !lo && !m.contains_key(&format!("layers/{}/root/0-0-0", terrain::depth::LAYER)) {
        return None;
    }
    world_key("depth-root", x)
}

/// The depth root's work when it's stale (`depth_root_key`; recorded as the other roots are, in
/// the `lo` keys).
fn depth_root_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let k = depth_root_key(x)?;
    (done.lo.get("depth-root") != Some(&k))
        .then(|| Work { step: "depth-root".into(), targets: vec![("depth-root".into(), k)] })
}

/// The polar caps' targets with their keys (`steps::derived_key`; terrain::polar; docs/polar.md §3),
/// of the poles built (`polar::POLES`): a block where the coverage meets its latitudes
/// (`roadcore::polar::lat_box`), and a root per pole with a block. None while a key can't be worked
/// out (the elevation pool's datasets can't be told).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PolarTargets {
    pub terrain: Vec<(String, String)>,
    pub slope: Vec<(String, String)>,
    pub root: Vec<(String, String)>,
}

pub fn polar_targets(x: &KeyCtx) -> Option<PolarTargets> {
    use terrain::polar as p;
    let key = |step: &str, t: String| Some((t.clone(), super::steps::derived_key(step, &t, x)?));
    let mut out = PolarTargets::default();
    for pole in p::POLES {
        let blocks = p::built(x.cov, pole);
        if blocks.is_empty() {
            continue;
        }
        for &b in &blocks {
            out.terrain.push(key("polar-terrain", p::target(pole, b))?);
            out.slope.push(key("polar-slope", p::target(pole, b))?);
        }
        out.root.push(key("polar-root", p::root_target(pole))?);
    }
    Some(out)
}

/// The polar chain's work that can run now: the stale blocks' terrain; the stale blocks' shading
/// whose own and neighbours' terrain is done as it'll stay (their packs are in its key); a pole's
/// root once none of its blocks is stale in either.
pub fn polar_work(x: &KeyCtx, done: &Keys) -> Vec<Work> {
    polar_work_in(x, done, &mut Left::default())
}

/// `polar_work`, what it finds left of its steps put in `left`.
fn polar_work_in(x: &KeyCtx, done: &Keys, left: &mut Left) -> Vec<Work> {
    let Some(pt) = polar_targets(x) else { return Vec::new() };
    let stale = |map: &BTreeMap<String, String>, v: &[(String, String)]| -> Vec<(String, String)> {
        v.iter().filter(|(t, k)| map.get(t) != Some(k)).cloned().collect()
    };
    let terrain = stale(&done.polar_terrain, &pt.terrain);
    let slope = stale(&done.polar_slope, &pt.slope);
    // (A block is left while stale, or while its pack is in a hand-off waiting to be merged: it
    // isn't in the manifest its readers' keys read yet.)
    let handed = |kind: &str, t: &str| {
        terrain::polar::parse_target(t)
            .is_some_and(|(pole, b)| done.handed.contains(&terrain::polar::block_logical(kind, pole, b)))
    };
    left.set("polar-terrain", terrain.iter().map(|t| t.0.clone()));
    left.set("polar-slope", slope.iter().map(|t| t.0.clone()));
    for (step, kind) in [("polar-terrain", "terrain"), ("polar-slope", "slope")] {
        left.set(step, pt.terrain.iter().filter(|(t, _)| handed(kind, t)).map(|t| t.0.clone()));
    }
    let mut worked = Worked::new(&*left);
    let slope: Vec<(String, String)> = slope.into_iter().filter(|(t, _)| worked.ready("polar-slope", t)).collect();
    let root: Vec<(String, String)> =
        stale(&done.polar_root, &pt.root).into_iter().filter(|(r, _)| worked.ready("polar-root", r)).collect();
    let mut out = Vec::new();
    for (step, targets) in [("polar-terrain", terrain), ("polar-slope", slope), ("polar-root", root)] {
        if !targets.is_empty() {
            out.push(Work { step: step.into(), targets });
        }
    }
    out
}

/// The data-available layers (terrain::available; docs/steps.md §14): a target per theme the
/// source extents have (`available-<theme>`, recorded with the worldwide steps' keys), those whose
/// key isn't the one recorded; none before the extents are accepted, or while their index can't
/// be read.
pub fn available_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let targets: Vec<(String, String)> =
        available_targets(x).into_iter().filter(|(t, k)| done.lo.get(t) != Some(k)).collect();
    (!targets.is_empty()).then(|| Work { step: "available".into(), targets })
}

/// The data-available layers of the data built into the map (terrain::available::built;
/// docs/steps.md §14): its one target (`available-built-terrain`, recorded with the worldwide
/// steps' keys) when its key isn't the one recorded; none before the elevation datasets are
/// accepted and switched, or while their index can't be read.
pub fn available_built_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (t, k) = available_built_target(x)?;
    (done.lo.get(&t) != Some(&k)).then(|| Work { step: "available-built".into(), targets: vec![(t, k)] })
}

/// The built set's target with its key: none while no elevation dataset is accepted (nothing built
/// in, no layer) or while the datasets can't be read.
fn available_built_target(x: &KeyCtx) -> Option<(String, String)> {
    if x.tiles.elevation(x.m).ok()??.is_empty() {
        return None;
    }
    let t = codecs::available::layer(terrain::available::built::THEME, codecs::available::BUILT);
    let k = super::steps::derived_key("available-built", &t, x)?;
    Some((t, k))
}

/// The region layer (terrain::regionlayer; docs/steps.md §15): its one target (`region-tiles`,
/// recorded with the worldwide steps' keys) when its key isn't the one recorded; none before the
/// regions are accepted, or while their index can't be read.
pub fn region_tiles_work(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let (t, k) = region_tiles_target(x)?;
    (done.lo.get(&t) != Some(&k)).then(|| Work { step: "region-tiles".into(), targets: vec![(t, k)] })
}

/// The region layer's target with its key.
fn region_tiles_target(x: &KeyCtx) -> Option<(String, String)> {
    let k = super::steps::derived_key("region-tiles", "region-tiles", x)?;
    Some(("region-tiles".to_string(), k))
}

/// Every data-available target with its key (`available_work`): a theme's whose accepted extents
/// have pieces (none: no layer).
fn available_targets(x: &KeyCtx) -> Vec<(String, String)> {
    inputs::inputs::extents::THEMES
        .iter()
        .filter(|th| x.inputs.get(&format!("extents:{th}")).is_some_and(|v| !v.is_empty()))
        .filter_map(|th| {
            let t = codecs::available::layer(th, codecs::available::BEST);
            let k = super::steps::derived_key("available", &t, x)?;
            Some((t, k))
        })
        .collect()
}

/// The polar chain's first stale step, as if each before it succeeded (`remaining`).
fn polar_next(x: &KeyCtx, done: &Keys) -> Option<Work> {
    let pt = polar_targets(x)?;

    for (step, map, v) in [
        ("polar-terrain", &done.polar_terrain, pt.terrain),
        ("polar-slope", &done.polar_slope, pt.slope),
        ("polar-root", &done.polar_root, pt.root),
    ] {
        let left: Vec<(String, String)> = v.into_iter().filter(|(t, k)| map.get(t) != Some(k)).collect();
        if !left.is_empty() {
            return Some(Work { step: step.into(), targets: left });
        }
    }
    None
}

/// The checklist's lines from its items: a line per stage with an item, in the stages' order
/// (crate::agent::steps::STAGES), its steps every one of the stage's, its items in the table's
/// order, and its jobs to come (`next`, by stage) and the notes (`note`, by stage).
pub fn fold(items: &[Item], next: &BTreeMap<&str, Vec<String>>, notes: &BTreeMap<&str, String>) -> Vec<Line> {
    use super::steps::{self, Scope, STAGES, TABLE};
    let mut out = Vec::new();
    for st in STAGES {
        let steps: Vec<&str> = TABLE.iter().filter(|s| s.stage == st.id).map(|s| s.name).collect();
        let mut its: Vec<Item> = steps.iter().filter_map(|s| items.iter().find(|i| i.step == *s)).cloned().collect();
        // (An item of a step the table doesn't place: left out.)
        its.extend(
            items
                .iter()
                .filter(|i| steps::row(&i.step).is_none() && steps::stage_of(&i.step).is_some_and(|g| g.id == st.id))
                .cloned(),
        );
        if its.is_empty() {
            continue;
        }
        for i in its.iter_mut() {
            i.noun = steps::noun(&i.step).into();
        }
        let known = its.iter().all(Item::known);
        // (The line's noun: the first sized item's, else the first item's; its count the items of
        // that noun, so tiles and z3 tiles are never summed as one.)
        let noun =
            its.iter().find(|i| i.total.is_some()).or(its.first()).map(|i| steps::noun(&i.step)).unwrap_or("run");
        let sized: Vec<&Item> = its.iter().filter(|i| i.total.is_some() && steps::noun(&i.step) == noun).collect();
        out.push(Line {
            id: st.id.into(),
            what: st.id.into(),
            steps: steps.iter().map(|s| s.to_string()).collect(),
            done: sized.iter().map(|i| i.done).sum(),
            total: (known && !sized.is_empty()).then(|| sized.iter().map(|i| i.total.unwrap_or(0)).sum()),
            left: known.then(|| its.iter().map(|i| i.left.unwrap_or(0)).sum()),
            counted_in: if its.iter().all(|i| steps::row(&i.step).is_some_and(|r| r.scope == Scope::World)) {
                "runs".into()
            } else {
                format!("{noun}s")
            },
            items: its,
            next: next.get(st.id).cloned().unwrap_or_default(),
            note: notes.get(st.id).cloned(),
            ..Default::default()
        });
    }
    mark_shared(&mut out);
    out
}

/// The jobs `works` would run, by name, a step's runs together, its targets counted.
fn next_of(works: &[Work]) -> Vec<String> {
    let mut runs: Vec<(&str, usize)> = Vec::new();
    for w in works {
        match runs.last_mut() {
            Some((s, n)) if *s == w.step => *n += w.targets.len(),
            _ => runs.push((&w.step, w.targets.len())),
        }
    }
    runs.into_iter().map(|(s, n)| super::steps::said(s, n)).collect()
}

/// Marks each line whose steps a member may do: all of them, or which (by their targets' noun, a
/// step's title where the noun says nothing).
pub fn mark_shared(lines: &mut [Line]) {
    for l in lines {
        let shared: Vec<&str> =
            l.steps.iter().map(String::as_str).filter(|s| super::steps::SHARED.contains(s)).collect();
        l.shared = match shared.len() {
            0 => None,
            n if n == l.steps.len() => Some("all".into()),
            _ => Some(shared.iter().map(|s| super::steps::current(s)).collect::<Vec<_>>().join(" and ")),
        };
    }
}

/// The steps the checklist counts, in order: the regions' build to the end (the pass's own are the
/// agent's, before them).
pub const COUNTED: [&str; 39] = [
    "heritage-sites",
    "terrain-hi",
    "terrain-deep",
    "terrain-lo",
    "terrain-root",
    "slope-deep",
    "slope-hi",
    "slope-lo",
    "trees",
    "trees-lo",
    "lake-depth",
    "depth",
    "depth-lo",
    "depth-root",
    "unit",
    "pack",
    "lo",
    "prune",
    "roadunits",
    "stations",
    "ferries",
    "slope-root",
    "available",
    "available-built",
    "region-tiles",
    "rail-feeds",
    "rail",
    "pois",
    "peaks",
    "items",
    "heritage",
    "marks",
    "overlays",
    "bld-fetch",
    "bldprep",
    "bldtiles",
    "bldfield-lo",
    store::catalogue::NAME,
    store::catalogue::HELD_NAME,
];

/// The regions' steps' items, unsized, for before there's a pass to size them by.
pub fn checklist_to_come() -> Vec<Item> {
    COUNTED.iter().filter(|s| **s != store::catalogue::HELD_NAME).map(|s| Item::left(s, None)).collect()
}

/// The works a chain would still run, one after another, as if each succeeded (its targets recorded
/// with their keys as they are now).
fn remaining(done: &Keys, next: impl Fn(&Keys) -> Option<Work>) -> Vec<Work> {
    let mut d = done.clone();
    let mut out: Vec<Work> = Vec::new();
    while let Some(w) = next(&d) {
        // (A work recording doesn't change (a prune: it reads the manifest alone) is the chain's
        // last that can be told now.)
        if out.len() >= 64 || out.last().is_some_and(|l| l.step == w.step && l.targets == w.targets) {
            break;
        }
        d.record(&w.step, &w.targets);
        out.push(w);
    }
    out
}

/// The chains' work still to run, as if each step succeeded (`remaining`): the trains', the
/// landmarks', the 3D buildings', the depths' and the polar caps' (with the data-available
/// layers, a step waiting on nothing built), for the forecast (agentcore::agent::forecast; the
/// regions' map tiles are each region's, `RegionLeft::packs`, and the whole-map steps go by their
/// cadence).
pub fn chains_left(x: &KeyCtx, done: &Keys) -> [Vec<Work>; 5] {
    [
        remaining(done, |d| rail_chain(x, d)),
        remaining(done, |d| landmarks_chain(x, d)),
        remaining(done, |d| bld_next(x, d)),
        remaining(done, |d| depth_next(x, d)),
        remaining(done, |d| polar_next(x, d))
            .into_iter()
            .chain(available_work(x, done))
            .chain(available_built_work(x, done))
            .chain(region_tiles_work(x, done))
            .collect(),
    ]
}

/// A chain's items: a step's targets left (its works' to come), for each of `steps`; None while
/// the chain can't be told (`known` false).
fn chain_items(works: &[Work], steps: &[&str], known: bool) -> Vec<Item> {
    steps
        .iter()
        .map(|s| Item::left(s, known.then(|| works.iter().filter(|w| w.step == *s).map(|w| w.targets.len()).sum())))
        .collect()
}

/// The checklist's items and each stage's jobs to come (`next`): the regions' build to the end,
/// step by step (the pass's own steps are the agent's): the heritage sites, terrain, slope, tree
/// cover, the roads, the map tiles, the map's finishing, trains a day, the landmarks, the 3D
/// buildings, publishing.
/// `held`: the catalogue is held for review (the pool's `hold-catalog`): publishing is its held copy.
/// `ready`: the regions a catalogue would record as built now (`Planned::ready`). Made with each plan,
/// with its keys (`plan`: `x`'s memo).
pub fn checklist(x: &KeyCtx, done: &Keys, held: bool, ready: &[String]) -> Checklist {
    let (date, m, inputs, reach, tiles) = (x.date, x.m.whole(), x.inputs.whole(), x.reach, x.tiles);
    let count = |all: &[(String, String)], map: &BTreeMap<String, String>| {
        all.iter().filter(|(t, k)| map.get(t) == Some(k)).count()
    };
    let sized = |step: &str, all: &[(String, String)], map: &BTreeMap<String, String>, known: bool| {
        Item::sized(step, count(all, map), known.then_some(all.len()))
    };
    let mut out = Vec::new();
    let mut next: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let tt = terrain_slope_targets(x);
    let ts = &*hollow_drops(&tt, done);
    let sites_left = heritage_sites_work(x, done).is_some()
        || !m.contains_key(&landmarks::heritage::base_logical(date, "heritage-sources"));
    out.push(Item::left("heritage-sites", Some(sites_left as usize)));
    if sites_left {
        next.insert("sites", vec!["heritage-sites".into()]);
    }
    // (A slope target whose key can't be told now isn't done; the deep levels' are known once the
    // fine datasets are read.)
    out.push(sized("terrain-hi", &ts.terrain, &done.terrain_hi, true));
    out.push(sized("terrain-deep", &ts.terrain_deep, &done.terrain_deep, tiles.zoom_sets(m).is_some()));
    out.push(sized("terrain-lo", &ts.terrain_lo, &done.terrain_lo, true));
    // (The terrain's root, made in the terrain stage once its assemblies are: one target.)
    let root: Vec<(String, String)> =
        root_key("terrain", x).map(|k| ("terrain-root".to_string(), k)).into_iter().collect();
    out.push(sized("terrain-root", &root, &done.lo, true));
    let slope_of = |step: &str, all: &[(String, Option<String>)], map: &BTreeMap<String, String>| {
        let known: Vec<(String, String)> = all.iter().filter_map(|(t, k)| Some((t.clone(), k.clone()?))).collect();
        let mut line = sized(step, &known, map, true);
        line.total = Some(all.len());
        line.left = Some(all.len() - line.done);
        line
    };
    out.push(slope_of("slope-deep", &ts.slope_deep, &done.slope_deep));
    // (Of the deep tiles done (their keys as recorded), those that made no pack: nothing to
    // publish there.)
    let empty_of =
        |step: &str, all: &mut dyn Iterator<Item = (&String, Option<&String>)>, map: &BTreeMap<String, String>| {
            all.filter(|(t, k)| k.is_some() && map.get(*t) == *k)
                .filter(|(t, _)| super::steps::output_named(step, t, m) == Some(false))
                .count()
        };
    let deep_empty =
        empty_of("terrain-deep", &mut ts.terrain_deep.iter().map(|(t, k)| (t, Some(k))), &done.terrain_deep);
    let slope_empty = empty_of("slope-deep", &mut ts.slope_deep.iter().map(|(t, k)| (t, k.as_ref())), &done.slope_deep);
    // (Those with no data past z12, never run (`TerrainTargets::deep_hollow`): done, said apart. One
    // recorded current is done as any other.)
    let unrun = |all: &mut dyn Iterator<Item = (&String, Option<&String>)>, map: &BTreeMap<String, String>| {
        all.filter(|(t, k)| ts.deep_hollow.contains(*t) && (k.is_none() || map.get(*t) != *k)).count()
    };
    let deep_nodata = unrun(&mut ts.terrain_deep.iter().map(|(t, k)| (t, Some(k))), &done.terrain_deep);
    let slope_nodata = unrun(&mut ts.slope_deep.iter().map(|(t, k)| (t, k.as_ref())), &done.slope_deep);
    for it in out.iter_mut() {
        let (empty, nodata) = match it.step.as_str() {
            "terrain-deep" => (deep_empty, deep_nodata),
            "slope-deep" => (slope_empty, slope_nodata),
            _ => (it.empty, 0),
        };
        it.empty = empty;
        it.nodata = nodata;
        it.done += nodata;
        it.left = it.left.map(|l| l - nodata);
    }
    out.push(slope_of("slope-hi", &ts.slope, &done.slope_hi));
    out.push(sized("slope-lo", &ts.slope_lo, &done.slope_lo, true));
    let tt = trees_targets(x);
    let pieces: Vec<(String, String)> = tt.pieces.iter().map(|(t, k, _)| (t.clone(), k.clone())).collect();
    let assemblies: Vec<(String, String)> = tt.lo.iter().map(|(q, k, _)| (q.clone(), k.clone())).collect();
    out.push(sized("trees", &pieces, &done.trees, true));
    out.push(sized("trees-lo", &assemblies, &done.trees_lo, true));
    // (Known once the depth sources are read and the water's digests are worked out.)
    let dt = depth_targets(x);
    let dk = dt.as_ref().is_some_and(|d| d.unknown.is_empty());
    let empty = DepthTargets::default();
    let d = dt.as_ref().unwrap_or(&empty);
    out.push(sized("lake-depth", &d.lakes, &done.lake_depth, dk));
    out.push(sized("depth", &d.hi, &done.depth, dk));
    out.push(sized("depth-lo", &d.lo, &done.depth_lo, dk));
    let root: Vec<(String, String)> = depth_root_key(x).map(|k| ("depth-root".to_string(), k)).into_iter().collect();
    out.push(sized("depth-root", &root, &done.lo, dk));
    next.insert("depth", next_of(&remaining(done, |k| depth_next(x, k))));
    // (The polar caps where the coverage reaches them: known once the elevation pool's datasets
    // are read.)
    match polar_targets(x) {
        Some(pt) if pt.terrain.is_empty() => {}
        pt => {
            let pk = pt.is_some();
            let pt = pt.unwrap_or_default();
            out.push(sized("polar-terrain", &pt.terrain, &done.polar_terrain, pk));
            out.push(sized("polar-slope", &pt.slope, &done.polar_slope, pk));
            out.push(sized("polar-root", &pt.root, &done.polar_root, pk));
        }
    }
    // (The finishing's worldwide layers, a run a target left, as the roads' chain's are: the
    // stage's counts are its runs.)
    let runs = |step: &str, all: &[(String, String)], known: bool| {
        Item::left(step, known.then(|| all.len() - count(all, &done.lo)))
    };
    // (The data-available layers once the source extents are accepted: known once their index is
    // read, a theme with no pieces having none.)
    if m.contains_key(&inputs::inputs::logical(inputs::inputs::extents::UNIT)) {
        let known = inputs::inputs::extents::THEMES
            .iter()
            .all(|th| x.inputs.get(&format!("extents:{th}")).is_some_and(|v| v != "?"));
        out.push(runs("available", &available_targets(x), known));
    }
    // (The built set once the elevation datasets are switched: known once its key is, or once their
    // index is read and lists none.)
    if inputs::inputs::elevation::switched(m) {
        let t = available_built_target(x);
        let known = t.is_some() || x.tiles.elevation(m).is_ok_and(|e| e.is_some_and(|e| e.is_empty()));
        out.push(runs("available-built", &t.into_iter().collect::<Vec<_>>(), known));
    }
    // (The region layer once the regions are accepted: known once their index is read.)
    if m.contains_key(&inputs::inputs::logical(inputs::inputs::regions::UNIT)) {
        let known = x.inputs.get("regions:geometry").is_some_and(|v| v != "?");
        out.push(runs("region-tiles", &region_tiles_target(x).into_iter().collect::<Vec<_>>(), known));
    }
    let pieces = m.keys().any(|l| l.starts_with(&format!("sources/osm/{date}/pieces/")));
    let units = unit_keys(x);
    // (One whose key can't be worked out now isn't done.)
    let known: Vec<(String, String)> = units.iter().filter_map(|(u, k)| Some((u.slash(), k.clone()?))).collect();
    let mut line = sized("unit", &known, &done.unit, pieces && reach.is_some());
    if line.total.is_some() {
        line.total = Some(units.len());
        line.left = Some(units.len() - line.done);
    }
    out.push(line);
    let (packs, lo) = pack_lo_targets(m, reach);
    let built = m.keys().any(|l| l.starts_with("base/"));
    let fresh = packs.iter().filter(|(t, k)| done.pack.get(t) == Some(k)).count();
    out.push(Item::sized("pack", fresh, built.then_some(packs.len())));
    out.push(sized("lo", &lo, &done.lo, built));
    let roads: Vec<Work> = remaining(done, |d| roads_chain(x, d))
        .into_iter()
        .filter(|w| !matches!(w.step.as_str(), "pack" | "lo"))
        .collect();
    out.extend(chain_items(&roads, &["prune", "roadunits", "stations", "ferries", "slope-root"], built));
    // (The stage's worldwide layers after the roads' chain, as their items above count them.)
    let world = [available_work(x, done), available_built_work(x, done), region_tiles_work(x, done)];
    next.insert("finish", next_of(&roads.iter().cloned().chain(world.into_iter().flatten()).collect::<Vec<_>>()));
    // (A run of rail-feeds is followed by rail, whose key reads what it writes. Unknown while the
    // chain can't go on: before the rail sources are seeded, while inputs/keys.env can't be read,
    // without the feeds' list or the pass's rail set.)
    let rail = rail_next(x, done);
    let trains: Vec<Work> = match &rail {
        Some(Some(w)) if w.step == "rail-feeds" => {
            vec![w.clone(), Work { step: "rail".into(), targets: vec![("rail".into(), String::new())] }]
        }
        Some(Some(w)) => vec![w.clone()],
        _ => Vec::new(),
    };
    out.extend(chain_items(&trains, &["rail-feeds", "rail"], rail.is_some()));
    next.insert("trains", next_of(&trains));
    let landmarks = remaining(done, |d| landmarks_chain(x, d));
    out.extend(chain_items(&landmarks, &["pois", "peaks", "items", "heritage", "marks", "overlays"], pieces));
    // (The heritage details as landmarks_work decides them, beside the candidates: not after the
    // chain's pois, peaks and items, which stop it early. One run left while their key isn't
    // recorded, or the heritage sites are to be made first; none without registers accepted.)
    if let Some(i) = out.iter_mut().find(|i| i.step == "heritage" && i.known()) {
        let left = heritage_sites_key(x).is_some()
            && (sites_left || heritage_key(x).is_none_or(|k| done.lo.get("heritage") != Some(&k)));
        i.left = Some(left as usize);
    }
    // (The landmark points and the overlays likewise, as landmarks_work decides them: a run of each
    // left while what they read isn't all built (it will be, and they run after), or their key
    // isn't recorded; none without registers accepted (the heritage chain never runs, nor they).)
    let registers = heritage_sites_key(x).is_some();
    let inputs_built = registers && !sites_left && marks_ready(x, done);
    let marks_left = registers && (!inputs_built || done.lo.get("marks") != Some(&marks_key(x)));
    let overlays_left = registers
        && (marks_left
            || !m.contains_key(landmarks::markconv::HERITAGE_DOTS)
            || overlays_key(x).is_none_or(|k| done.lo.get("overlays") != Some(&k)));
    for (step, left) in [("marks", marks_left), ("overlays", overlays_left)] {
        if let Some(i) = out.iter_mut().find(|i| i.step == step && i.known()) {
            i.left = Some(left as usize);
        }
    }
    next.insert("landmarks", next_of(&landmarks));
    // (Its tiles' normalized files and tiles together; known once the sources' indexes read.)
    let bt = bld_targets(x);
    let bld_known = bld_sources(inputs) == Some(true);
    let bld = remaining(done, |d| bld_next(x, d));
    out.extend(chain_items(&bld, &["bld-fetch"], bld_known));
    out.push(sized("bldprep", &bt.prep, &done.bldprep, bld_known));
    out.push(sized("bldtiles", &bt.tiles, &done.bldtiles, bld_known));
    let lo: Vec<(String, String)> = bt.lo.iter().map(|(q, k, _)| (q.clone(), k.clone())).collect();
    out.push(sized("bldfield-lo", &lo, &done.bldfield_lo, bld_known));
    next.insert("buildings", next_of(&bld));
    let key = catalogue_key(m, inputs, ready);
    let publish_left = if held {
        done.catalogue_held.as_deref() != Some(key.as_str())
    } else {
        done.catalogue.as_deref() != Some(key.as_str())
    } as usize;
    // (Its one job is the line itself: no `next`.)
    out.push(Item::left(
        if held { store::catalogue::HELD_NAME } else { store::catalogue::NAME },
        built.then_some(publish_left),
    ));
    (out, next)
}

/// A catalogue when what it would list or record has changed since the last one (not while the
/// regions can't be read: `inputs` "regions" "?"). `ready`: the regions it records as built
/// (`Planned::ready`).
/// The catalogue, when the last (`held`: the last held one) has other files or regions than one made
/// now would; none while the regions can't be read.
fn catalogue_work(
    m: &BTreeMap<String, String>,
    done: &Keys,
    inputs: &BTreeMap<String, String>,
    ready: &[String],
    held: bool,
) -> Option<Work> {
    if ["regions", "feeds-credited"].iter().any(|i| inputs.get(*i).map(String::as_str) == Some("?")) {
        return None;
    }
    let k = catalogue_key(m, inputs, ready);
    let last = if held { &done.catalogue_held } else { &done.catalogue };
    (last.as_deref() != Some(k.as_str()))
        .then(|| Work { step: store::catalogue::NAME.into(), targets: vec![(store::catalogue::NAME.into(), k)] })
}

/// What a catalogue would list and record, hashed: the served files' logical and content names, the
/// regions (`inputs` "regions": their recipes and outline files), so a region renamed, or drawn
/// inside another, gets a catalogue that records it, which of them it records as built (`ready`),
/// and, once any input has a description, the descriptions' credits (`inputs` "credits":
/// inputs::inputs::credits::digest), so an edited credit gets a new catalogue without rebuilding
/// anything, and the declared timetable feeds it credits (`inputs` "feeds-credited":
/// inputs::inputs::feeds::credited).
pub fn catalogue_key(m: &BTreeMap<String, String>, inputs: &BTreeMap<String, String>, ready: &[String]) -> String {
    let mut served: Vec<String> = m
        .iter()
        .filter(|(l, _)| {
            ["layers/", "base/", "hidata/", "markdata/", "ovdata/"].iter().any(|p| l.starts_with(p))
                || (l.starts_with("global/") && crate::agent::steps::made(l))
                || l.ends_with("/outlines")
        })
        .map(|(l, c)| format!("{l}={c}"))
        .collect();
    served.push(format!("regions {}", inputs.get("regions").map(String::as_str).unwrap_or("-")));
    served.push(format!("ready {}", ready.join(",")));
    if let Some(c) = inputs.get("credits") {
        served.push(format!("credits {c}"));
    }
    if let Some(f) = inputs.get("feeds-credited") {
        served.push(format!("feeds credited {f}"));
    }
    let refs: Vec<&str> = served.iter().map(String::as_str).collect();
    h(&refs)
}

// (The plan's own tests: pipeline's alone, not where agentcore compiles the plan in, agentcore/build.rs.)
#[cfg(all(test, not(in_agentcore)))]
mod tests {
    use super::*;
    use agentcore::agent::publish::{LastCatalogue, GATED};
    use buildstore::recipes::Recipe;
    use roads::reach::{LongWay, Reach};
    use terrain::depth::build::depth_hi_box_read;

    /// Task #1473: the z6 tiles' steps keyed on what each asked of the coverage (pois, trees,
    /// bldtiles here; unit's in `a_units_coverage_line_moves_only_with_an_answer`). With no record,
    /// a target's coverage line is its geometry's, the line it had before: no key moves until its
    /// own run records what it asked, so no target is re-keyed or run again by the change. With its
    /// run's record, a redraw that answers nothing differently keeps its key; one that flips an
    /// answer moves it.
    #[test]
    fn a_z6_tiles_coverage_line_moves_only_with_an_answer() {
        use crate::agent::idents;
        use buildstore::asked::{target_line, target_logical, Record};
        use buildstore::coverage::Asking;
        let d = tempfile::tempdir().unwrap();
        let cov_of = |places: &[&str]| {
            let recipes: Vec<Recipe> = places
                .iter()
                .enumerate()
                .map(|(i, p)| Recipe {
                    id: format!("r{i}"),
                    name: format!("R{i}"),
                    outline: vec![format!("place:{p}")],
                })
                .collect();
            Coverage::fixture(&recipes, None, d.path()).unwrap()
        };
        let reykjavik = cov_of(&["-21.9,64.13,20"]);
        // Its outline a little wider with a region inside it (its pixels moved, no point asked
        // answered differently); with a region inside it alone (the same pixels too); grown past
        // a point asked 25 km east.
        let redrawn = cov_of(&["-21.9,64.13,20.5", "-21.9,64.13,5"]);
        let inner = cov_of(&["-21.9,64.13,20", "-21.9,64.13,5"]);
        let grown = cov_of(&["-21.9,64.13,30"]);
        let (middle, east) = ([-219_000_000, 641_300_000], [-213_860_000, 641_300_000]);
        let u = TileId { z: 6, x: 28, y: 17 };
        let t = u.slash();
        let inputs = BTreeMap::new();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut tiles = TerrainTiles::default();
        {
            let x = KeyCtx::new(&reykjavik, "d", &m, &inputs, None, &tiles);
            assert_eq!(idents::coverage_clip(&t, &x).unwrap(), [idents::clip_geo(&reykjavik, u)]);
            assert_eq!(idents::coverage_inside(&t, &x).unwrap(), [idents::inside_geo(&reykjavik, u)]);
            assert_eq!(idents::coverage_shapes(&t, &x).unwrap(), [idents::shapes_geo(&reykjavik, u)]);
        }
        // Each step's run: its questions asked of Reykjavik under the line it has no record for.
        let none = |_: &str| None;
        let geos: [(&str, fn(&Coverage, TileId) -> String); 3] =
            [("pois", idents::clip_geo), ("trees", idents::inside_geo), ("bldtiles", idents::shapes_geo)];
        let mut lines = BTreeMap::new();
        for (k, (step, geo)) in geos.into_iter().enumerate() {
            let g = geo(&reykjavik, u);
            let line = target_line(&reykjavik, &g, None, &none);
            let a = Asking::new(&reykjavik);
            let mut also = Vec::new();
            match step {
                "pois" => {
                    assert!(a.contains(middle) && !a.contains(east));
                }
                "trees" => {
                    // (No block's live cells: each block's pixels, all of them.)
                    let q = trees::treepacks::mask_question(&Default::default());
                    also.push((q.clone(), trees::treepacks::mask_answer(&reykjavik, u, &q).unwrap()))
                }
                _ => {
                    assert!(a.country_at(middle).is_some() && a.country_at(east).is_none());
                }
            }
            let rec = Record::read_as(&reykjavik, g, a.asked(), also, line.clone());
            let content =
                format!("{}.{k}{k}{k}{k}{k}{k}{k}{k}{k}{k}{k}{k}{k}{k}{k}{k}.json.zst", target_logical(step, &t));
            m.insert(target_logical(step, &t), content.clone());
            tiles.hold_asked(&content, rec);
            lines.insert(step, line);
        }
        let now = |step: &str, c: &Coverage| {
            let x = KeyCtx::new(c, "d", &m, &inputs, None, &tiles);
            match step {
                "pois" => idents::coverage_clip(&t, &x),
                "trees" => idents::coverage_inside(&t, &x),
                _ => idents::coverage_shapes(&t, &x),
            }
        };
        for (step, line) in &lines {
            assert_eq!(now(step, &reykjavik).unwrap(), [line.clone()], "{step}");
            assert_ne!(now(step, &grown).unwrap(), [line.clone()], "{step}");
        }
        for c in [&redrawn, &inner] {
            assert_ne!(idents::clip_geo(c, u), idents::clip_geo(&reykjavik, u));
            assert_eq!(now("pois", c).unwrap(), [lines["pois"].clone()]);
            assert_eq!(now("bldtiles", c).unwrap(), [lines["bldtiles"].clone()]);
        }
        // The trees' mask: the same pixels through a region inside, not through one a little wider.
        assert_eq!(now("trees", &inner).unwrap(), [lines["trees"].clone()]);
        assert_ne!(now("trees", &redrawn).unwrap(), [lines["trees"].clone()]);
    }

    /// Task #1473, a z6 tile's roads (`unit`): its coverage line is `Reach::coverage_key`'s with no
    /// record, as before; with its run's record (its ways' points asked, `Asking::touches`), it
    /// moves only once a way's answer does.
    #[test]
    fn a_units_coverage_line_moves_only_with_an_answer() {
        use crate::agent::idents;
        use buildstore::asked::{target_line, target_logical, Record};
        use buildstore::coverage::Asking;
        let d = tempfile::tempdir().unwrap();
        let cov_of = |places: &[&str]| {
            let recipes: Vec<Recipe> = places
                .iter()
                .enumerate()
                .map(|(i, p)| Recipe {
                    id: format!("r{i}"),
                    name: format!("R{i}"),
                    outline: vec![format!("place:{p}")],
                })
                .collect();
            Coverage::fixture(&recipes, None, d.path()).unwrap()
        };
        let reykjavik = cov_of(&["-21.9,64.13,20"]);
        let redrawn = cov_of(&["-21.9,64.13,20.5", "-21.9,64.13,5"]);
        let grown = cov_of(&["-21.9,64.13,30"]);
        let (middle, east, further) =
            ([-219_000_000, 641_300_000], [-213_860_000, 641_300_000], [-213_000_000, 641_400_000]);
        let reach = reach();
        let u = TileId { z: 6, x: 28, y: 16 };
        let t = u.slash();
        let r = reach.get(u).unwrap();
        let fine = inputs::dem::spacing::Fine::default();
        let inputs = BTreeMap::new();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut tiles = TerrainTiles::default();
        let line = |c: &Coverage, m: &BTreeMap<String, String>, tiles: &TerrainTiles| {
            idents::ways(&t, &KeyCtx::new(c, "d", m, &inputs, Some(&reach), tiles)).unwrap()[0].clone()
        };
        let geo = r.coverage_key(&reykjavik, u, &fine);
        assert_eq!(line(&reykjavik, &m, &tiles), format!("coverage {geo}"));
        // Its run: a way from the middle out east (in), one further east (out).
        let l = target_line(&reykjavik, &geo, None, &|_| None);
        let a = Asking::new(&reykjavik);
        assert!(a.touches(&[east, middle]) && !a.touches(&[east, further]));
        let content = format!("{}.7777777777777777.json.zst", target_logical("unit", &t));
        m.insert(target_logical("unit", &t), content.clone());
        tiles.hold_asked(&content, Record::read_as(&reykjavik, geo, a.asked(), Vec::new(), l.clone()));
        let ran = format!("coverage {l}");
        assert_eq!(line(&reykjavik, &m, &tiles), ran);
        assert_ne!(r.coverage_key(&redrawn, u, &fine), r.coverage_key(&reykjavik, u, &fine));
        assert_eq!(line(&redrawn, &m, &tiles), ran);
        assert_ne!(line(&grown, &m, &tiles), ran);
    }

    /// Task #1474: a lake-depth z6 tile keys on the terrain's z12 tiles its small lakes' slope read,
    /// as its run recorded them, by their XXH3; not on its tile's and its ring's hi packs whole.
    /// Dispatched with no record, it keys by those packs (the line it ran under, its key after the
    /// run: one run); then a tile changed outside what it read, in its own pack and in a
    /// neighbour's, keeps its key, and one it read changes it.
    #[test]
    fn lake_depth_keys_on_the_hi_tiles_its_lakes_read() {
        use buildstore::asked::{target_line, target_logical, Record};
        use terrain::depth::lakes::{ring, tile_answer, tile_question};
        let c = Coverage::default();
        let (u, t) = ((33u32, 22u32), "6/33/22");
        let inputs = BTreeMap::new();
        // Its ring's hi packs, each holding its 4096 z12 tiles, their XXH3 `h`'s; named by them.
        let hold = |m: &mut BTreeMap<String, String>, tiles: &mut TerrainTiles, h: &dyn Fn(u32, u32) -> u64| {
            for (a, b) in ring(u) {
                let all: Vec<Tile> = (0..64 * 64)
                    .map(|i| (a * 64 + i % 64, b * 64 + i / 64))
                    .map(|(x, y)| (12, x, y, h(x, y)))
                    .collect();
                let l = format!("layers/terrain/hi/6-{a}-{b}");
                let named = store::naming::hash16(format!("{all:?}").as_bytes());
                let content = format!("{l}.{named}.pack");
                tiles.hold(&content, all);
                m.insert(l, content);
            }
        };
        let key = |m: &BTreeMap<String, String>, tiles: &TerrainTiles| {
            crate::agent::steps::key("lake-depth", t, &KeyCtx::new(&c, "d", m, &inputs, None, tiles)).unwrap()
        };
        let base = |x: u32, y: u32| u64::from(x) * 10_000 + u64::from(y);
        let (mut m, mut tiles) = (BTreeMap::new(), TerrainTiles::default());
        hold(&mut m, &mut tiles, &base);
        let dispatched = key(&m, &tiles);
        // Its run read a tile of its own and one of its western neighbour's.
        let read = [(33 * 64 + 5, 22 * 64 + 5), (33 * 64 - 1, 22 * 64 + 3)];
        let geo = crate::agent::idents::lake_ring_geo(&m, u);
        let line = target_line(&c, &geo, None, &|_| None);
        let answers = read.iter().map(|&(x, y)| (tile_question((x, y)), tile_answer(Some(base(x, y))))).collect();
        let rec = Record::read_as(&c, geo, Default::default(), answers, line);
        let content = format!("{}.5555555555555555.json.zst", target_logical("lake-depth", t));
        m.insert(target_logical("lake-depth", t), content.clone());
        tiles.hold_asked(&content, rec);
        assert_eq!(key(&m, &tiles), dispatched, "the key it ran under is the plan's after it");
        // A tile it didn't read changed in its own pack and in that neighbour's: both packs made
        // again, the key kept.
        let outside = |x: u32, y: u32| {
            if [(33 * 64 + 6, 22 * 64 + 5), (33 * 64 - 2, 22 * 64 + 3)].contains(&(x, y)) {
                7
            } else {
                base(x, y)
            }
        };
        let (mut m2, mut tiles2) = (m.clone(), tiles.clone());
        hold(&mut m2, &mut tiles2, &outside);
        assert_ne!(m2.get("layers/terrain/hi/6-32-22"), m.get("layers/terrain/hi/6-32-22"));
        assert_ne!(m2.get("layers/terrain/hi/6-33-22"), m.get("layers/terrain/hi/6-33-22"));
        assert_eq!(key(&m2, &tiles2), dispatched, "a change outside the tiles it read keeps its key");
        // One it read (the neighbour's) changed: the key moves.
        let inside = |x: u32, y: u32| if (x, y) == read[1] { 7 } else { base(x, y) };
        let (mut m3, mut tiles3) = (m.clone(), tiles.clone());
        hold(&mut m3, &mut tiles3, &inside);
        assert_ne!(key(&m3, &tiles3), dispatched, "a change in a tile it read changes its key");
        // (Its record gone, as before its first run: its packs' line, so the change outside moves it.)
        m2.remove(&target_logical("lake-depth", t));
        assert_ne!(key(&m2, &tiles2), dispatched);
    }

    /// Task #1474 review: a lake-depth run's record as the run puts it (buildstore::asked::Run over
    /// an `Out`, its answers read by terrain::depth::lakes::HiPacks from the packs' own indexes)
    /// keys as the plan works it out after it, every time: one run per change. Its key waits while
    /// a ring pack's index isn't read; a change to a tile it didn't read keeps the key, through the
    /// plan's warm pass too (`warm_lakes`); one to a tile it read moves it.
    #[test]
    fn a_lake_depth_runs_record_keys_as_the_plan_works_out_after_it() {
        use buildstore::asked::{target_logical, Record, Run};
        use buildstore::out::Out;
        use terrain::depth::lakes::{question_tile, ring, tile_answer, HiPacks};
        let d = tempfile::tempdir().unwrap();
        let root = store::nasfs::NasRoot::local_for_test(d.path().join("nas"));
        let mut out = Out::unbound(&root, &d.path().join("s")).unwrap();
        let c = Coverage::default();
        let (u, t) = ((33u32, 22u32), "6/33/22");
        let inputs = BTreeMap::new();
        // (What its run reads: a tile of its own pack and one of its western neighbour's.)
        let read: BTreeSet<(u32, u32)> = [(33 * 64 + 5, 22 * 64 + 5), (33 * 64 - 1, 22 * 64 + 3)].into();
        // Its ring's hi packs, three z12 tiles each, put and their indexes held for the plan.
        let put = |out: &mut Out, tiles: &mut TerrainTiles, blob: &dyn Fn(u32, u32) -> Vec<u8>| {
            for (a, b) in ring(u) {
                let p = d.path().join(format!("p-{a}-{b}.pack"));
                let mut w = store::pack::PackWriter::create(&p, serde_json::json!({}), false).unwrap();
                let mut held = Vec::new();
                for (x, y) in [(a * 64 + 5, b * 64 + 5), (a * 64 + 63, b * 64 + 3), (a * 64 + 6, b * 64 + 5)] {
                    let bl = blob(x, y);
                    w.add(12, x, y, &bl, bl.len() as u32).unwrap();
                    held.push((12, x, y, store::naming::xxh3(&bl)));
                }
                w.finish().unwrap();
                let l = format!("layers/terrain/hi/6-{a}-{b}");
                out.put_bytes(&l, "pack", &std::fs::read(&p).unwrap()).unwrap();
                tiles.hold(out.get(&l).unwrap(), held);
            }
            out.save().unwrap();
        };
        let run = |out: &mut Out, tiles: &mut TerrainTiles| {
            let hi = HiPacks::new(out.root(), &out.manifest);
            let reask = |q: &str| question_tile(q).map(|(x, y)| tile_answer(hi.hash(x, y).unwrap()));
            let geo = crate::agent::idents::lake_ring_geo(&out.manifest, u);
            let r = Run::start_target(out, "lake-depth", t, &c, geo, &reask).unwrap();
            r.put(out, hi.answers(&read).unwrap()).unwrap();
            out.save().unwrap();
            let content = out.get(&target_logical("lake-depth", t)).unwrap().to_string();
            tiles.hold_asked(&content, Record::from_bytes(&root.join(&content).read().unwrap()).unwrap());
        };
        let key = |out: &Out, tiles: &TerrainTiles| {
            let x = KeyCtx::new(&c, "d", &out.manifest, &inputs, None, tiles);
            crate::agent::idents::warm_lakes(&x);
            crate::agent::steps::key("lake-depth", t, &x)
        };
        let first = |x: u32, y: u32| format!("{x} {y}").into_bytes();
        let mut tiles = TerrainTiles::default();
        put(&mut out, &mut tiles, &first);
        assert_eq!(key(&out, &TerrainTiles::default()), None, "it waits while its ring's indexes aren't read");
        let dispatched = key(&out, &tiles).unwrap();
        run(&mut out, &mut tiles);
        assert_eq!(key(&out, &tiles).unwrap(), dispatched, "the key it ran under is the plan's after it");
        // A tile it didn't read changed in every ring pack: the key kept, and kept by its run again.
        let outside = |x: u32, y: u32| if x % 64 == 6 { b"changed".to_vec() } else { first(x, y) };
        put(&mut out, &mut tiles, &outside);
        assert_eq!(key(&out, &tiles).unwrap(), dispatched, "a change outside what it read keeps the key");
        run(&mut out, &mut tiles);
        assert_eq!(key(&out, &tiles).unwrap(), dispatched);
        // One it read changed: a new key, and its run's record keys as the plan worked it out.
        let inside =
            |x: u32, y: u32| if (x, y) == (33 * 64 - 1, 22 * 64 + 3) { b"changed".to_vec() } else { outside(x, y) };
        put(&mut out, &mut tiles, &inside);
        let moved = key(&out, &tiles).unwrap();
        assert_ne!(moved, dispatched, "a change in a tile it read moves the key");
        run(&mut out, &mut tiles);
        assert_eq!(key(&out, &tiles).unwrap(), moved, "one run per change");
    }

    /// Task #1475: a peaks z6 tile's key reads the terrain's lo packs by the z8 tiles its run read
    /// (buildstore::asked::Run over an `Out`, answered by roads::peaks::z8::Z8 from the packs' own
    /// indexes), with those behind the z8 heights of the summits it read there, and the summits by
    /// content (task #1556: the pass's set alone, no terrain). With no record, its lo lines are
    /// every lo pack by content, and its first record keeps them: a change to z8 tiles it didn't
    /// read keeps the key, through the plan's warm pass too (`warm_peaks`); a change to the
    /// summits, or to a tile it read, moves it, once. It waits for the lo packs its record names
    /// (`idents::peaks_lo_packs`), every lo pack while it has none.
    #[test]
    fn a_peaks_key_moves_only_with_the_z8_tiles_and_summits_its_run_read() {
        use crate::agent::idents::{peaks_geo, peaks_lines, peaks_lo_packs};
        use buildstore::asked::{target_logical, Record, Run};
        use buildstore::out::Out;
        use roads::peaks::z8::{question_tile, tile_answer, tile_question, Z8};
        let d = tempfile::tempdir().unwrap();
        let root = store::nasfs::NasRoot::local_for_test(d.path().join("nas"));
        let mut out = Out::unbound(&root, &d.path().join("s")).unwrap();
        let c = Coverage::default();
        let t = "6/33/22";
        let inputs = BTreeMap::new();
        // (The summits made from the pass's set.)
        let summits = |out: &mut Out, made: &str| {
            out.put_bytes("work/summits/d", "jsonl.zst", made.as_bytes()).unwrap();
            out.save().unwrap();
        };
        summits(&mut out, "summits 1");
        // (Two lo packs, three z8 tiles each; its run read two of the first's.)
        let packs = [(4u32, 2u32), (5, 2)];
        let read: BTreeSet<(u32, u32)> = [(133, 89), (134, 89)].into();
        let put = |out: &mut Out, tiles: &mut TerrainTiles, blob: &dyn Fn(u32, u32) -> Vec<u8>| {
            let mut local = Vec::new();
            for (a, b) in packs {
                let p = d.path().join(format!("lo-{a}-{b}.pack"));
                let mut w = store::pack::PackWriter::create(&p, serde_json::json!({}), false).unwrap();
                let mut held = Vec::new();
                for (x, y) in [(a * 32 + 5, b * 32 + 25), (a * 32 + 6, b * 32 + 25), (a * 32, b * 32 + 26)] {
                    let bl = blob(x, y);
                    w.add(8, x, y, &bl, bl.len() as u32).unwrap();
                    held.push((8, x, y, store::naming::xxh3(&bl)));
                }
                w.finish().unwrap();
                let l = format!("layers/terrain/lo/3-{a}-{b}");
                out.put_bytes(&l, "pack", &std::fs::read(&p).unwrap()).unwrap();
                tiles.hold(out.get(&l).unwrap(), held);
                local.push(((a, b), p));
            }
            out.save().unwrap();
            local
        };
        // (Its run as scenic-build's peaks_from makes it.)
        let run = |out: &mut Out, tiles: &mut TerrainTiles, local: &[((u32, u32), std::path::PathBuf)]| {
            let z8 = Z8::open(local, 16).unwrap();
            let reask = |q: &str| question_tile(q).map(|(x, y)| tile_answer(z8.hash(x, y)));
            let (geo, lines) = peaks_geo(&out.manifest);
            let r = Run::start_target(out, "peaks", t, &c, geo.clone(), &reask)
                .unwrap()
                .spelled(|l| peaks_lines(&l, &geo, &lines).join("\n"));
            r.put(out, read.iter().map(|&q| (tile_question(q), tile_answer(z8.hash(q.0, q.1)))).collect()).unwrap();
            out.save().unwrap();
            let content = out.get(&target_logical("peaks", t)).unwrap().to_string();
            tiles.hold_asked(&content, Record::from_bytes(&root.join(&content).read().unwrap()).unwrap());
        };
        // Its key's lo and summits lines, and the lo packs it waits for. (`moved`: its record's lo
        // packs not the manifest's: the warm pass worked its line out.)
        let lo = |out: &Out, tiles: &TerrainTiles, moved: bool| -> (Vec<String>, Vec<String>) {
            let x = KeyCtx::new(&c, "d", &out.manifest, &inputs, None, tiles);
            crate::agent::idents::warm_peaks(&x);
            if moved {
                let rc = out.get(&target_logical("peaks", t)).unwrap();
                let geo = peaks_geo(&out.manifest).0;
                assert!(tiles.memo_found(&format!("asked peaks {t}"), &format!("{rc} {geo}")).is_some(), "warmed");
            }
            let lines = crate::agent::steps::key_lines("peaks", t, &x).unwrap();
            let lines = lines.into_iter().filter(|l| l.starts_with("t terrain-lo ") || l.starts_with("w summits "));
            (lines.collect(), peaks_lo_packs(t, &x))
        };
        let first = |x: u32, y: u32| format!("{x} {y}").into_bytes();
        let mut tiles = TerrainTiles::default();
        let local = put(&mut out, &mut tiles, &first);
        let unread = TerrainTiles::default();
        let x = KeyCtx::new(&c, "d", &out.manifest, &inputs, None, &unread);
        assert_eq!(crate::agent::steps::key_lines("peaks", t, &x), None, "it waits while a lo pack's index isn't read");
        let before = lo(&out, &tiles, false);
        let whole = std::iter::once(format!("w summits work/summits/d={}", out.get("work/summits/d").unwrap()))
            .chain(
                packs
                    .iter()
                    .map(|(a, b)| format!("layers/terrain/lo/3-{a}-{b}"))
                    .map(|l| format!("t terrain-lo {l}={}", out.get(&l).unwrap())),
            )
            .collect::<BTreeSet<_>>();
        assert_eq!(
            before.0.iter().cloned().collect::<BTreeSet<_>>(),
            whole,
            "no record: the summits and every lo pack by content"
        );
        assert_eq!(before.1, ["3/4/2", "3/5/2"], "no record: it waits for every lo pack");
        run(&mut out, &mut tiles, &local);
        let recorded = lo(&out, &tiles, false);
        assert_eq!(recorded.0, before.0, "its first record moves no key");
        assert_eq!(recorded.1, ["3/4/2"], "it waits for the lo pack its record names alone");
        // Tiles it didn't read changed in both packs: the key kept, and kept by its run again.
        let outside = |x: u32, y: u32| if !read.contains(&(x, y)) { b"changed".to_vec() } else { first(x, y) };
        let local = put(&mut out, &mut tiles, &outside);
        assert_eq!(lo(&out, &tiles, true), recorded, "a change outside what it read keeps the key");
        run(&mut out, &mut tiles, &local);
        assert_eq!(lo(&out, &tiles, false), recorded);
        // The summits made again (a new pass's set): a new key, once.
        summits(&mut out, "summits 2");
        let moved = lo(&out, &tiles, false);
        assert_ne!(moved.0, recorded.0, "a change in the summits moves the key");
        run(&mut out, &mut tiles, &local);
        assert_eq!(lo(&out, &tiles, false), moved, "one run per change");
        // One it read changed: a new key, and its run's record keys as the plan worked it out.
        let inside = |x: u32, y: u32| if (x, y) == (134, 89) { b"changed again".to_vec() } else { outside(x, y) };
        let local = put(&mut out, &mut tiles, &inside);
        let moved2 = lo(&out, &tiles, true);
        assert_ne!(moved2.0, moved.0, "a change in a tile it read moves the key");
        run(&mut out, &mut tiles, &local);
        assert_eq!(lo(&out, &tiles, false), moved2, "one run per change");
    }

    /// Task #1130: a worldwide step keyed on what its run asked of the coverage (timetables-todo:
    /// its lines' points) keeps its key through a region change far from every point it asked, and
    /// not through one under a point; and the key its run is recorded done under is the one the plan
    /// works out after it (one run). The heritage jobs, keyed on the cover, keep theirs through a
    /// region change that leaves the cover as it was.
    #[test]
    fn a_region_change_reruns_a_worldwide_step_only_where_it_changes_an_answer() {
        let d = tempfile::tempdir().unwrap();
        let cov_of = |places: &[&str]| {
            let recipes: Vec<Recipe> = places
                .iter()
                .enumerate()
                .map(|(i, p)| Recipe {
                    id: format!("r{i}"),
                    name: format!("R{i}"),
                    outline: vec![format!("place:{p}")],
                })
                .collect();
            Coverage::fixture(&recipes, None, d.path()).unwrap()
        };
        let reykjavik = cov_of(&["-21.9,64.13,20"]);
        // A region in Greenland added, far from every point asked; Reykjavik's grown past one.
        let far = cov_of(&["-21.9,64.13,20", "-45,70,100"]);
        let near = cov_of(&["-21.9,64.13,30"]);
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for l in [inputs::inputs::gtfs::RAIL_LINES, inputs::inputs::gtfs::FERRY_LINES] {
            m.insert(l.into(), format!("{l}.1111111111111111.json"));
        }
        let inputs = BTreeMap::new();
        let key = |c: &Coverage, m: &BTreeMap<String, String>, tiles: &TerrainTiles| {
            crate::agent::steps::key(
                "timetables-todo",
                "timetables-todo",
                &KeyCtx::new(c, "d", m, &inputs, None, tiles),
            )
            .unwrap()
        };
        // Its first run: dispatched with no record, it asks of Reykjavik and of a point 25 km east.
        let dispatched = key(&reykjavik, &m, &TerrainTiles::default());
        let asking = buildstore::coverage::Asking::new(&reykjavik);
        assert!(asking.contains([-219_000_000, 641_300_000]));
        assert!(!asking.contains([-213_860_000, 641_300_000]));
        let line = buildstore::asked::line(&reykjavik, None, &buildstore::asked::no_questions).unwrap();
        let rec = buildstore::asked::Record::new(&reykjavik, asking.asked(), Vec::new(), line);
        let content = "work/asked/timetables-todo.2222222222222222.json";
        m.insert(buildstore::asked::logical("timetables-todo"), content.into());
        let mut tiles = TerrainTiles::default();
        tiles.hold_asked(content, rec);
        assert_eq!(key(&reykjavik, &m, &tiles), dispatched, "the key it ran under is the plan's after it");
        assert_eq!(key(&far, &m, &tiles), dispatched, "a change far from every point asked keeps it");
        assert_ne!(key(&near, &m, &tiles), dispatched, "one under a point asked changes it");
        // The cover: the same through a region whose cover is the same, not through one that grew it.
        let cover = |c: &Coverage| {
            crate::agent::idents::coverage_cover("heritage", &KeyCtx::new(c, "d", &m, &inputs, None, &tiles))
        };
        let same = cov_of(&["-21.9,64.13,20", "-21.9,64.13,5"]);
        assert_eq!(cover(&same), cover(&reykjavik));
        assert_ne!(cover(&near), cover(&reykjavik));
        // rail-feeds' countries, asked of outlines its pass no longer names: kept while the coverage
        // is the version it asked; another version can't ask them again (GONE), and it reruns.
        let q = inputs::rail::countries_question("sources/osm/d0/outlines.3333333333333333", &Default::default());
        let rec = buildstore::asked::Record::new(&reykjavik, Default::default(), vec![(q, "IS".into())], "l".into());
        let content = "work/asked/rail-feeds.4444444444444444.json.zst";
        m.insert(buildstore::asked::logical("rail-feeds"), content.into());
        tiles.hold_asked(content, rec);
        let asked = |c: &Coverage| {
            crate::agent::idents::coverage_asked("rail-feeds", &KeyCtx::new(c, "d", &m, &inputs, None, &tiles)).unwrap()
        };
        assert_eq!(asked(&reykjavik), ["l"]);
        assert_ne!(asked(&far), ["l"]);
    }

    /// The z6 tiles whose change made a tile stale: its owners whose base pack or road values aren't
    /// the served catalogue's; one rebuilt the same made none.
    #[test]
    fn a_tile_is_restaled_by_its_owners_that_changed() {
        let m: BTreeMap<String, String> = [
            ("base/6-28-16", "b1"),
            ("global/roads/6-28-16", "r1"),
            ("base/6-40-20", "b2"),
            ("global/roads/6-40-20", "r2"),
            ("base/6-28-17", "b3"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        // (6-40-20 as served; 6-28-16's roads new; 6-28-17 not served yet.)
        let served: BTreeMap<String, String> = [
            ("base/6-28-16", "b1"),
            ("global/roads/6-28-16", "r0"),
            ("base/6-40-20", "b2"),
            ("global/roads/6-40-20", "r2"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let r = restaled_by(&m, None, &served, &["6/28/16".into(), "6/40/20".into(), "6/28/17".into(), "6/0/0".into()]);
        assert_eq!(r.get("6/28/16").unwrap(), &["6/28/16", "6/28/17"]);
        assert_eq!(r.get("6/28/17").unwrap(), &["6/28/16", "6/28/17"]);
        assert!(!r.contains_key("6/40/20"));
        // The same as served: none.
        let same: BTreeMap<String, String> = m.clone();
        assert!(restaled_by(&m, None, &same, &["6/28/16".into()]).is_empty());
    }

    /// The targets a target of `step` reads of other steps' (crate::agent::steps::read_targets),
    /// its whole reads aside.
    fn reads_of(step: &str, t: &str) -> Vec<(&'static str, String)> {
        crate::agent::steps::read_targets(step, t, None)
            .into_iter()
            .filter_map(|r| match r {
                agentcore::agent::forecast::ReadTarget::One(s, u) => Some((s, u)),
                agentcore::agent::forecast::ReadTarget::Whole(_) => None,
            })
            .collect()
    }

    /// The landmarks' view of the terrain (`landmarks_work`'s `left`): all built, or some left.
    fn terrain_left(built: bool) -> Left {
        let mut l = Left::default();
        l.world("terrain-hi", !built);
        l
    }

    pub(crate) fn e7box(w: f64, s: f64, e: f64, n: f64) -> [i32; 4] {
        [(w * 1e7) as i32, (s * 1e7) as i32, (e * 1e7) as i32, (n * 1e7) as i32]
    }

    /// The tests' reaches: 6/28/16's roads around Reykjavik (where `cov` is), 6/40/20's far away.
    fn reach() -> Reaches {
        let mut r = Reaches { fmt: 1, date: "d".into(), ..Default::default() };
        r.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-22.0, 64.0, -21.7, 64.16)), long: vec![] },
        );
        r.units.insert(
            "6/40/20".into(),
            Reach { cells: vec![], owned: Some(e7box(45.0, 40.0, 46.0, 41.0)), long: vec![] },
        );
        r
    }

    /// The planner's inputs `inputs`, with the declared datasets' spacing read (the agent's: inputs::dem::spacing)
    /// where they don't say.
    pub(crate) fn spaced(inputs: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut i = inputs.clone();
        i.entry(inputs::dem::spacing::INPUT.into()).or_insert_with(|| "5858585858585858".into());
        i
    }

    // The planner with the tests' reaches, nothing on the map yet: its work.
    fn plan(
        c: &Coverage,
        date: &str,
        m: &BTreeMap<String, String>,
        done: &Keys,
        inputs: &BTreeMap<String, String>,
    ) -> Vec<Work> {
        plan_with(c, date, m, done, inputs, &BTreeMap::new(), None).work
    }
    fn plan_with(
        c: &Coverage,
        date: &str,
        m: &BTreeMap<String, String>,
        done: &Keys,
        inputs: &BTreeMap<String, String>,
        on_map: &BTreeMap<String, bool>,
        since_publish: Option<u64>,
    ) -> Planned {
        let each = c.by_region();
        super::plan(
            c,
            date,
            m,
            done,
            &spaced(inputs),
            Some(&reach()),
            &tiles_for(m),
            Publish {
                each: &each,
                on_map,
                served: &BTreeMap::new(),
                since_catalogue: since_publish,
                held_for: None,
                held: false,
                way: Default::default(),
            },
        )
    }
    /// `plan`'s work once the publishing chain's and catalogues listed first are done (as their jobs
    /// do them): the regions' work after them.
    fn past_publishing(c: &Coverage, date: &str, m: &mut BTreeMap<String, String>, done: &mut Keys) -> Vec<Work> {
        loop {
            let w = plan(c, date, m, done, &BTreeMap::new());
            // (The built set, worldwide, taken as done: `built_did`.)
            if w.iter().any(|x| x.step == "available-built") {
                built_did(done, &w);
                continue;
            }
            match w.first() {
                Some(x) if CHAIN.contains(&x.step.as_str()) || x.step == "catalog" => did(m, done, x),
                _ => return w,
            }
        }
    }
    fn unit_keys(c: &Coverage, date: &str, m: &BTreeMap<String, String>) -> Vec<(TileId, String)> {
        ukeys(c, date, m, Some(&reach()))
    }
    /// The checklist's lines as the plan makes them, folded by stage (as the agent's status has
    /// them); each time checked against the checklist made alone, every key worked out again (no
    /// memo): the plan's keys are the same.
    fn checklist(
        c: &Coverage,
        date: &str,
        m: &BTreeMap<String, String>,
        done: &Keys,
        inputs: &BTreeMap<String, String>,
        held: bool,
    ) -> Vec<Line> {
        let inputs = &spaced(inputs);
        let (r, tiles, each) = (reach(), tiles_for(m), c.by_region());
        let p = super::plan(
            c,
            date,
            m,
            done,
            inputs,
            Some(&r),
            &tiles,
            Publish {
                each: &each,
                on_map: &BTreeMap::new(),
                served: &BTreeMap::new(),
                since_catalogue: None,
                held_for: None,
                held,
                way: Default::default(),
            },
        );
        let x = KeyCtx::new(c, date, m, inputs, Some(&r), &tiles);
        assert_eq!(
            p.checklist,
            super::checklist(&x, done, held, &p.ready),
            "the plan's checklist is the one made alone"
        );
        fold(&p.checklist.0, &p.checklist.1, &BTreeMap::new())
    }

    /// The indexes of the terrain packs `m` names, each a whole pyramid (a hi pack's z9–12 under
    /// its z6 tile, a lo pack's z3–8 under its z3 tile, the root's z0–2), every tile's XXH3 made from
    /// its pack's content name: a pack made again with other bytes changes all its tiles.
    pub(crate) fn tiles_for(m: &BTreeMap<String, String>) -> TerrainTiles {
        let mut t = TerrainTiles::new(None);
        for (l, c) in TerrainTiles::packs(m) {
            let Some(root) = l.rsplit('/').next().and_then(TileId::parse) else { continue };
            let (z0, z1) = match l.split('/').nth(2) {
                Some("hi") => (9, 12),
                Some("lo") => (3, 8),
                // (A deep pack: its z13 tiles.)
                Some("deep") => (terrain::terrain_deep::FIRST_Z, terrain::terrain_deep::FIRST_Z),
                _ => (0, 2),
            };
            let mut tiles = Vec::new();
            for z in z0..=z1 {
                let d = z - root.z;
                for x in root.x << d..(root.x + 1) << d {
                    for y in root.y << d..(root.y + 1) << d {
                        tiles.push((z, x, y, store::naming::xxh3(format!("{c} {z}/{x}/{y}").as_bytes())));
                    }
                }
            }
            t.hold(c, tiles);
        }
        // (The declared elevation datasets `elevation_inputs` names: one, the world's.)
        if let Some(i) = m.get(&inputs::inputs::logical(inputs::inputs::elevation::UNIT)) {
            t.hold_elevation(i, vec![dataset("world", "w1", None)]);
        }
        t
    }

    /// The declared elevation datasets switched to, as the z6 tiles need them (inputs::inputs::elevation).
    pub(crate) fn elevation_inputs(m: &mut BTreeMap<String, String>) {
        m.insert(
            inputs::inputs::logical(inputs::inputs::elevation::UNIT),
            "sources/inputs/elevation/@index.5656565656565656.json".into(),
        );
        m.insert(
            inputs::inputs::switched_logical(inputs::inputs::elevation::UNIT),
            "sources/inputs/elevation/@switched.5757575757575757.json".into(),
        );
    }

    #[test]
    fn the_steps_reading_a_spacing_file_key_on_its_digest() {
        let d = tempfile::tempdir().unwrap();
        let c = Coverage::fixture(
            &[buildstore::recipes::Recipe {
                id: "r".into(),
                name: "R".into(),
                outline: vec!["place:-21.9,64.1,20".into()],
            }],
            None,
            d.path(),
        )
        .unwrap();
        let mut m = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".to_string(), "p1".to_string());
        elevation_inputs(&mut m);
        let with =
            |d: &str| -> BTreeMap<String, String> { [(inputs::dem::spacing::INPUT.to_string(), d.to_string())].into() };
        let pois = pois_keys(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &with("aaaa"),
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ))
        .unwrap();
        assert_eq!(pois.len(), 1);
        assert_eq!(
            pois_keys(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &with("aaaa"),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .unwrap(),
            pois,
            "the same spacing: the same keys"
        );
        assert_ne!(
            pois_keys(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &with("bbbb"),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .unwrap()[0]
                .1,
            pois[0].1
        );
        // The accepted index unreadable (here: not on disk): "?", and the candidates wait.
        assert!(inputs::dem::spacing::digest_read(&store::nasfs::NasRoot::local_for_test(d.path()), &m).is_err());
        assert!(pois_keys(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &with("?"),
            None,
            &crate::agent::tiles::TerrainTiles::default()
        ))
        .is_none());
        assert!(pois_keys(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &BTreeMap::new(),
            None,
            &crate::agent::tiles::TerrainTiles::default()
        ))
        .is_none());
        m.insert("work/trailends/d".into(), "work/trailends/d.1111111111111111.zst".into());
        assert!(
            landmarks_chain(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &with("?"),
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                &Keys::default()
            )
            .is_none(),
            "nothing scheduled"
        );
        assert_eq!(
            landmarks_chain(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &with("aaaa"),
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                &Keys::default()
            )
            .unwrap()
            .step,
            "pois"
        );
    }

    /// `unit_keys` with `tiles_for(m)` (every z6 tile's key known; the declared elevation datasets
    /// switched to when `m` doesn't say).
    pub(crate) fn ukeys(
        c: &Coverage,
        date: &str,
        m: &BTreeMap<String, String>,
        reach: Option<&Reaches>,
    ) -> Vec<(TileId, String)> {
        let mut m = m.clone();
        if !m.contains_key(&inputs::inputs::switched_logical(inputs::inputs::elevation::UNIT)) {
            elevation_inputs(&mut m);
        }
        super::unit_keys(&crate::agent::build::KeyCtx::new(
            c,
            date,
            &m,
            &std::collections::BTreeMap::new(),
            reach,
            &tiles_for(&m),
        ))
        .into_iter()
        .map(|(u, k)| (u, k.expect("its key")))
        .collect()
    }

    fn cov() -> Coverage {
        let d = tempfile::tempdir().unwrap();
        Coverage::fixture(
            &[Recipe { id: "r".into(), name: "R".into(), outline: vec!["place:-21.9,64.13,20".into()] }],
            None,
            d.path(),
        )
        .unwrap()
    }

    /// What the z6 tiles wait for besides terrain and slope: the heritage-sites job's inputs (the
    /// pass's areas set, the heritage registers' accepted version), and the release's roadside
    /// buildings.
    pub(crate) fn unit_inputs(m: &mut BTreeMap<String, String>, date: &str) {
        m.insert(
            inputs::osmpass::set_name(date, "areas"),
            format!("sources/osm/{date}/sets/areas.1212121212121212.osm.pbf"),
        );
        m.insert(
            inputs::inputs::logical(inputs::inputs::heritage::UNIT),
            "sources/inputs/heritage/@index.3434343434343434.json".into(),
        );
        m.insert(
            bld::buildtiles::index_logical(bld::buildtiles::TEST_RELEASE),
            format!("{}.6767676767676767.json", bld::buildtiles::index_logical(bld::buildtiles::TEST_RELEASE)),
        );
        elevation_inputs(m);
        // (The pass's coastline's land, which the data-available layers are cut to.)
        let land = inputs::inputs::regions::land::logical(date);
        m.insert(land.clone(), format!("{land}.1313131313131313.bin"));
    }

    /// The heritage-sites job done: its key recorded, its outputs in the manifest.
    pub(crate) fn heritage_done(m: &mut BTreeMap<String, String>, done: &mut Keys, date: &str, w: &Work) {
        assert_eq!(w.step, "heritage-sites");
        done.record(&w.step, &w.targets);
        m.insert(
            landmarks::heritage::base_logical(date, "heritage-sources"),
            format!("work/heritage/{date}/base/heritage-sources.5656565656565656.json"),
        );
        m.insert(
            inputs::osmpass::set_name(date, "whs"),
            format!("sources/osm/{date}/sets/whs.7878787878787878.osm.pbf"),
        );
    }

    /// The rest of the heritage chain done too (it runs beside the regions' work from the start:
    /// the tests of the regions' order leave it out).
    pub(crate) fn heritage_chain_done(c: &Coverage, m: &BTreeMap<String, String>, done: &mut Keys, date: &str) {
        let k = heritage_key(&crate::agent::build::KeyCtx::new(
            c,
            date,
            m,
            &std::collections::BTreeMap::new(),
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ))
        .unwrap();
        done.record("heritage", &[("heritage".to_string(), k)]);
    }

    /// Work done as its job does it: its targets recorded, and a tree cover, terrain or slope
    /// z6 tile's mid in the manifest (named by its key), or dropped for one of "none".
    pub(crate) fn did(m: &mut BTreeMap<String, String>, done: &mut Keys, w: &Work) {
        done.record(&w.step, &w.targets);
        // (A root its z0–2 pack, named by its key.)
        if let Some(layer) = w.step.strip_suffix("-root").filter(|l| ["terrain", "slope"].contains(l)) {
            let l = format!("layers/{layer}/root/0-0-0");
            m.insert(l.clone(), format!("{l}.{}.pack", w.targets[0].1));
        }
        // (Terrain's and slope's z6 tiles: their mids, named by their keys; a "none" z6 tile's hi pack
        // and mid dropped. Slope-deep's z10 tiles their deep mids likewise.)
        let step = crate::agent::steps::current(&w.step);
        if step == "terrain-hi" || step == "slope-hi" || step == "slope-deep" {
            for (t, k) in &w.targets {
                let Some(u) = TileId::parse(t) else { continue };
                let (l, none) = match step {
                    "terrain-hi" if u.z == 6 => {
                        (terrain::terrain_pack::mid_logical(u.x, u.y), crate::agent::steps::none_key(step, t).unwrap())
                    }
                    "slope-hi" if u.z == 6 => {
                        (terrain::slope_pack::mid_logical(u.x, u.y), crate::agent::steps::none_key(step, t).unwrap())
                    }
                    "slope-deep" => (
                        terrain::slope_pack::deep_mid_logical(u.x, u.y),
                        crate::agent::steps::none_key(step, t).unwrap(),
                    ),
                    _ => continue,
                };
                if *k == none {
                    m.remove(&l);
                    if u.z == 6 {
                        m.remove(&format!("layers/{}/hi/{}", step.trim_end_matches("-hi"), u.dash()));
                    }
                } else {
                    m.insert(l.clone(), format!("{l}.{k}.sect"));
                }
            }
        }
        if w.step == "trees" {
            for (t, k) in &w.targets {
                let Some(u) = TileId::parse(t).filter(|u| u.z == 6) else { continue };
                let l = trees::treepacks::mid_logical(u.x, u.y);
                if *k == crate::agent::steps::none_key("trees", t).unwrap() {
                    m.remove(&l);
                } else {
                    m.insert(l.clone(), format!("{l}.{k}.sect"));
                }
            }
        }
    }

    /// Terrain's or slope's work done as its job does it (`did`), with the packs it writes: a
    /// z6 tile's hi pack, an assembly's lo pack (named by its key).
    pub(crate) fn terrain_did(m: &mut BTreeMap<String, String>, done: &mut Keys, w: &Work) {
        did(m, done, w);
        let step = crate::agent::steps::current(&w.step);
        let layer = step.split('-').next().unwrap_or(step);
        for (t, k) in &w.targets {
            let Some(u) = TileId::parse(t) else { continue };
            let (l, none) = match u.z {
                6 => (format!("layers/{layer}/hi/{}", u.dash()), crate::agent::steps::none_key(step, t).unwrap()),
                z if z == terrain::terrain_deep::PACK_Z => {
                    (format!("layers/{layer}/deep/{}", u.dash()), crate::agent::steps::none_key(step, t).unwrap())
                }
                _ => (
                    format!("layers/{layer}/lo/{}", u.dash()),
                    crate::agent::steps::none_key(&format!("{layer}-lo"), t).unwrap(),
                ),
            };
            // (A terrain-deep target's mid, which its z6 tile's terrain-hi takes in.)
            let mid = (step == "terrain-deep").then(|| terrain::terrain_deep::mid_logical(u.x, u.y));
            if *k == none {
                // (A "none" z6 tile's hi pack `did` dropped.)
                m.remove(&l);
                if let Some(mid) = &mid {
                    m.remove(mid);
                }
                continue;
            }
            m.insert(l.clone(), format!("{l}.{k}.pack"));
            if let Some(mid) = mid {
                m.insert(mid.clone(), format!("{mid}.{k}.sect"));
            }
        }
    }

    #[test]
    fn a_slope_pieces_key_reads_its_neighbours_edges_alone() {
        // Z6 tile 6/28/16 (its z9 tiles, no finer) beside 6/29/16, in z3 tile 3/3/2: its z9 tiles on
        // the east edge read 6/29/16's west column of z9 tiles, not its others.
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for (l, c) in
            [("layers/terrain/hi/6-28-16", "a"), ("layers/terrain/hi/6-29-16", "b"), ("layers/terrain/lo/3-3-2", "l")]
        {
            m.insert(l.into(), c.into());
        }
        let key = |edge: u64, inside: u64, own: u64| {
            let mut t = TerrainTiles::new(None);
            t.hold("a", (224..232u32).flat_map(|x| (128..136u32).map(move |y| (9, x, y, own))));
            t.hold(
                "b",
                (232..240u32).flat_map(|x| (128..136u32).map(move |y| (9, x, y, if x == 232 { edge } else { inside }))),
            );
            t.hold(
                "l",
                (3..=8u8).flat_map(|z| {
                    let s = 1u32 << (z - 3);
                    (3 * s..4 * s).flat_map(move |x| (2 * s..3 * s).map(move |y| (z, x, y, 7)))
                }),
            );
            slope_tile_lines((6, 28, 16), &m, &t).unwrap()
        };
        let k = key(1, 1, 1);
        assert_eq!(key(1, 2, 1), k, "the neighbour's inside: not read");
        assert_ne!(key(2, 1, 1), k, "its edge: read");
        assert_ne!(key(1, 1, 2), k, "its own");
        // The tiles it reads: its own z9 tiles and z6–8 (from the lo pack), the neighbours' edges.
        let mut t = TerrainTiles::new(None);
        t.hold("a", (224..232u32).flat_map(|x| (128..136u32).map(move |y| (9, x, y, 1))));
        t.hold("b", (232..240u32).flat_map(|x| (128..136u32).map(move |y| (9, x, y, 1))));
        assert!(
            slope_reads((6, 28, 16), &m, &t, &BTreeSet::new()).is_err(),
            "the lo pack's index not read yet: can't be told"
        );
        t.hold("l", [(6, 28, 16, 6)]);
        let reads = slope_reads((6, 28, 16), &m, &t, &BTreeSet::new()).unwrap();
        assert!(reads.contains(&Some((9, 232, 130, 1))) && !reads.contains(&Some((9, 233, 130, 1))), "{reads:?}");
        // (Its z6–8 tiles are each covered whole by their children: worked out from them, their
        // terrain unread. Its other edges' neighbours have no tile: read as none.)
        assert!(!reads.contains(&Some((6, 28, 16, 6))) && reads.contains(&None), "{reads:?}");
    }

    /// Task #952: a slope-deep z10 tile's key reads its deep tiles (z13 on) and their edge
    /// neighbours', a missing one resolved within the deep packs alone, never a hi tile; its z6
    /// tile's slope-hi reads its z10–12 tiles over the z13 tiles taken in from its deep mid, none of
    /// those z13 tiles' subtrees.
    #[test]
    fn a_slope_deep_key_reads_the_deep_packs_alone() {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for (l, c) in [
            ("layers/terrain/deep/10-448-256", "d0"),
            ("layers/terrain/deep/10-449-256", "d1"),
            ("layers/terrain/hi/6-28-16", "a"),
            ("layers/terrain/lo/3-3-2", "l"),
        ] {
            m.insert(l.into(), c.into());
        }
        let mut t = TerrainTiles::new(None);
        t.hold("d0", [(13, 3584, 2048, 1), (13, 3585, 2048, 1), (13, 3591, 2048, 1), (14, 7168, 4096, 1)]);
        t.hold("d1", [(13, 3592, 2048, 2), (13, 3593, 2048, 2)]);
        t.hold("a", (1792..1800u32).map(|x| (12, x, 1024, 3)));
        t.hold("l", [(6, 28, 16, 4)]);
        let reads = slope_reads((10, 448, 256), &m, &t, &BTreeSet::new()).unwrap();
        assert!(reads.contains(&Some((13, 3592, 2048, 2))), "its east neighbour's edge: {reads:?}");
        assert!(!reads.contains(&Some((13, 3593, 2048, 2))), "not its inside: {reads:?}");
        assert!(reads.contains(&Some((13, 3584, 2048, 1))) && reads.contains(&None), "{reads:?}");
        assert!(reads.iter().flatten().all(|r| r.0 >= 13), "no hi, lo or root tile: {reads:?}");
        let skip: BTreeSet<(u32, u32)> = [(448, 256)].into();
        let reads = slope_reads((6, 28, 16), &m, &t, &skip).unwrap();
        assert!(reads.contains(&Some((12, 1792, 1024, 3))), "a z12 tile its z13 tiles don't cover: {reads:?}");
        assert!(reads.iter().flatten().all(|r| r.0 <= 12), "none of the z13 tiles' subtrees: {reads:?}");
    }

    /// Task #864: a slope-deep z10 target waits for what it reads alone (its own and its edge
    /// neighbours' terrain-deep; task #952: no terrain-hi or terrain-lo): it's offered while other
    /// terrain of its z3 tile (another z10 tile's deep levels, its z6 tile's terrain-hi) is left;
    /// that one waits.
    #[test]
    fn terrain_targets_whose_keys_cant_be_told_say_what_they_wait_for() {
        // Task #965: terrain-deep targets keyed `UNKNOWN` (their water digests not made) are offered
        // to no one; the plan's held notes say so.
        let tt = TerrainTargets {
            terrain_deep: vec![("10/400/300".into(), UNKNOWN.into()), ("10/400/301".into(), UNKNOWN.into())],
            ..Default::default()
        };
        let tiles = crate::agent::tiles::TerrainTiles::default();
        let (cov, m, inputs) = (buildstore::coverage::Coverage::default(), BTreeMap::new(), BTreeMap::new());
        let w = terrain_work(&tt, &KeyCtx::new(&cov, "d", &m, &inputs, None, &tiles), &Keys::default());
        assert!(w.terrain_deep.is_empty());
        assert!(
            w.held.iter().any(|(s, n)| *s == "terrain-deep" && n.starts_with("2 wait for what their keys read")),
            "{:?}",
            w.held
        );
    }

    #[test]
    fn a_slope_deep_target_waits_only_for_what_it_reads() {
        let k = |s: &str| (s.to_string(), "k".to_string());
        let (a, b) = ("10/400/300", "10/500/370");
        assert_eq!((z3_of(a), z3_of(b)), (Some("3/3/2".into()), Some("3/3/2".into())));
        let near: Vec<String> = std::iter::once((400, 300))
            .chain(edge_neighbours(10, 400, 300))
            .map(|(x, y)| format!("10/{x}/{y}"))
            .collect();
        let tt = TerrainTargets {
            terrain: vec![k("6/25/18"), k("6/31/23")],
            terrain_lo: vec![k("3/3/2")],
            terrain_deep: near.iter().map(|t| k(t)).chain([k(b)]).collect(),
            slope_deep: [a, b].iter().map(|t| (t.to_string(), Some("s".to_string()))).collect(),
            ..Default::default()
        };
        let mut done = Keys::default();
        done.record("terrain-hi", &tt.terrain);
        done.record("terrain-lo", &tt.terrain_lo);
        done.record("terrain-deep", &near.iter().map(|t| k(t)).collect::<Vec<_>>());
        let w = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &BTreeMap::new(),
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
        );
        assert!(w.terrain_left.contains("3/3/2"), "its z3 tile still has terrain left (10/500/370's deep)");
        assert_eq!(w.slope_deep, vec![(a.to_string(), "s".to_string())], "{w:?}");
        assert!(w.held.iter().any(|(s, n)| *s == "slope-deep" && n.contains("terrain-deep")), "{:?}", w.held);
        // A neighbour's deep levels left: it waits too.
        let mut done2 = Keys::default();
        done2.record("terrain-hi", &tt.terrain);
        done2.record("terrain-lo", &tt.terrain_lo);
        done2.record("terrain-deep", &near[..4].iter().map(|t| k(t)).collect::<Vec<_>>());
        assert!(terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &BTreeMap::new(),
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &done2
        )
        .slope_deep
        .is_empty());
        // Its z6 tile's terrain-hi and its z3 tile's terrain-lo left: it doesn't wait.
        let mut done3 = Keys::default();
        done3.record("terrain-hi", &[k("6/31/23")]);
        done3.record("terrain-deep", &near.iter().map(|t| k(t)).collect::<Vec<_>>());
        let w3 = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &BTreeMap::new(),
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done3,
        );
        assert_eq!(w3.slope_deep, vec![(a.to_string(), "s".to_string())], "{w3:?}");
    }

    /// Task #842: a deep target with no data past z12 (`TerrainTargets::deep_hollow`) is run by no
    /// job, its slope-deep with it, and nothing waits for it: neither its z6 tile's terrain-hi nor a
    /// neighbour's slope-deep; the checklist counts it done, with no data, not run.
    #[test]
    fn a_hollow_deep_target_runs_no_job_and_holds_nothing() {
        let k = |s: &str| (s.to_string(), "k".to_string());
        let (a, b) = ("10/400/300", "10/401/300");
        let tt = TerrainTargets {
            terrain: vec![k("6/25/18")],
            terrain_lo: vec![k("3/3/2")],
            terrain_deep: vec![k(a), k(b)],
            slope_deep: [a, b].iter().map(|t| (t.to_string(), Some("s".to_string()))).collect(),
            deep_hollow: [a.to_string()].into(),
            ..Default::default()
        };
        let tiles = crate::agent::tiles::TerrainTiles::default();
        let (cov, m, inputs) = (buildstore::coverage::Coverage::default(), BTreeMap::new(), BTreeMap::new());
        let x = KeyCtx::new(&cov, "d", &m, &inputs, None, &tiles);
        let mut done = Keys::default();
        let w = terrain_work(&tt, &x, &done);
        assert_eq!(w.terrain_deep, vec![k(b)], "the one with data alone runs");
        assert!(!w.terrain_deep_left.contains(a) && !w.slope_deep_left.contains(a), "{w:?}");
        assert!(w.slope_deep.is_empty(), "b's slope waits for b, a's runs never");
        // (b built: its slope-deep runs, not waiting on a, its edge neighbour.)
        done.record("terrain-deep", &[k(b)]);
        done.record("terrain-hi", &tt.terrain);
        done.record("terrain-lo", &tt.terrain_lo);
        let w = terrain_work(&tt, &x, &done);
        assert!(w.terrain_deep.is_empty() && w.terrain_deep_left.is_empty(), "{w:?}");
        assert_eq!(w.slope_deep, vec![(b.to_string(), "s".to_string())]);
    }

    /// Task #842 review: a deep target is settled unrun only with none of its outputs named: an
    /// earlier run's deep or slope deep pack, or its mid alone (an empty run's), each of which its
    /// z6 tile's runs read and check by version.
    #[test]
    fn a_deep_target_with_an_output_named_isnt_settled_unrun() {
        let t = (300, 400);
        assert!(!deep_outputs_named(&BTreeMap::new(), t));
        for l in [
            terrain::terrain_deep::mid_logical(t.0, t.1),
            terrain::slope_pack::deep_logical(t.0, t.1),
            terrain::slope_pack::deep_mid_logical(t.0, t.1),
            format!("{}10-{}-{}", terrain::terrain_deep::PREFIX, t.0, t.1),
        ] {
            let m: BTreeMap<String, String> = [(l.clone(), "c".to_string())].into();
            assert!(deep_outputs_named(&m, t), "{l}");
            assert!(!deep_outputs_named(&m, (t.0 + 1, t.1)), "{l}: its neighbour's none");
        }
    }

    /// Task #864: slope-hi's and slope-deep's declared reads (crate::agent::steps::read_targets) are
    /// exactly the packs their tile reads' memos are worked out from (`slope_piece_from`,
    /// `slope_deep_from`): every pack near a target is changed in turn, and its memo's key changes
    /// just when that pack is one of a declared target's (the root aside: read, never waited on).
    #[test]
    fn declared_reads_cover_the_keys() {
        // (The logical names a declared read stands for, as the slope keys name them.)
        let names = |step: &str, t: &str| -> Vec<String> {
            let u = TileId::parse(t).unwrap();
            match step {
                "terrain-hi" => vec![format!("layers/terrain/hi/6-{}-{}", u.x, u.y)],
                "terrain-lo" => vec![format!("layers/terrain/lo/3-{}-{}", u.x, u.y)],
                "terrain-deep" => vec![terrain::terrain_deep::pack_logical(u.x, u.y)],
                "slope-deep" => vec![terrain::slope_pack::deep_mid_logical(u.x, u.y)],
                "slope-hi" => vec![terrain::slope_pack::mid_logical(u.x, u.y)],
                s => panic!("an undeclared read's step {s}"),
            }
        };
        // (Every pack in a window around a tile: the candidates.)
        let window = |z: u8, x: u32, y: u32, r: u32| -> Vec<(u32, u32)> {
            (x - r..=x + r).flat_map(|a| (y - r..=y + r).map(move |b| (a, b))).filter(|_| z > 0).collect()
        };
        // (`of`: the declared reads' step the key checked names; None, all.)
        let check = |step: &str,
                     target: &str,
                     of: Option<&str>,
                     cands: Vec<String>,
                     key: &dyn Fn(&BTreeMap<String, String>) -> String| {
            let declared: BTreeSet<String> = reads_of(step, target)
                .iter()
                .filter(|(s, _)| of.is_none_or(|o| o == *s))
                .flat_map(|(s, t)| names(s, t))
                .collect();
            assert!(!declared.is_empty(), "{step} declares its reads");
            let base: BTreeMap<String, String> = cands.iter().map(|l| (l.clone(), "a".to_string())).collect();
            let k0 = key(&base);
            for l in &cands {
                let mut m = base.clone();
                m.insert(l.clone(), "b".into());
                let changed = key(&m) != k0;
                assert_eq!(changed, declared.contains(l), "{step} {target}: {l} (changed {changed})");
            }
            for l in &declared {
                assert!(cands.contains(l), "{step} {target}: {l} declared, not among the candidates");
            }
        };
        // Slope-deep 10/400/300.
        let mut c: Vec<String> = Vec::new();
        for (x, y) in window(10, 400, 300, 2) {
            c.push(terrain::terrain_deep::pack_logical(x, y));
        }
        for (x, y) in window(6, 25, 18, 1) {
            c.push(format!("layers/terrain/hi/6-{x}-{y}"));
        }
        for (x, y) in window(3, 3, 2, 1) {
            c.push(format!("layers/terrain/lo/3-{x}-{y}"));
        }
        check("slope-deep", "10/400/300", None, c.clone(), &|m| slope_deep_from((400, 300), m));
        // Slope-deep at its z6 tile's corner: 10/400/288 (6/25/18's top row), its north neighbour in 6/25/17.
        let mut c2: Vec<String> = Vec::new();
        for (x, y) in window(10, 400, 288, 2) {
            c2.push(terrain::terrain_deep::pack_logical(x, y));
        }
        for (x, y) in window(6, 25, 18, 1) {
            c2.push(format!("layers/terrain/hi/6-{x}-{y}"));
        }
        for (x, y) in window(3, 3, 2, 1) {
            c2.push(format!("layers/terrain/lo/3-{x}-{y}"));
        }
        check("slope-deep", "10/400/288", None, c2, &|m| slope_deep_from((400, 288), m));
        // Slope-hi 6/24/16 (its z3 tile's corner: neighbours in three z3 tiles).
        let mut c: Vec<String> = Vec::new();
        for (x, y) in window(6, 24, 16, 2) {
            c.push(format!("layers/terrain/hi/6-{x}-{y}"));
        }
        for (x, y) in window(3, 3, 2, 1) {
            c.push(format!("layers/terrain/lo/3-{x}-{y}"));
        }
        for x in 24 * 16 - 1..=25 * 16 {
            for y in 16 * 16 - 1..=17 * 16 {
                c.push(terrain::slope_pack::deep_mid_logical(x, y));
                c.push(terrain::terrain_deep::pack_logical(x, y));
            }
        }
        check("slope-hi", "6/24/16", None, c, &|m| slope_piece_from((24, 16), m));
    }

    /// Slope reads the terrain's root only where an edge neighbour's ancestor is one of its tiles
    /// (`TerrainTargets::reads_root`, `idents::root_tiles`): such a slope tile waits while the root
    /// is stale; the rest don't wait for it at all.
    #[test]
    fn only_slope_reading_the_root_waits_for_it() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("layers/terrain/lo/3-3-2".into(), "layers/terrain/lo/3-3-2.1111111111111111.pack".into());
        let mut tt = terrain_slope_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles_for(&m),
        ));
        let mut done = Keys::default();
        done.record("terrain-hi", &tt.terrain);
        done.record("terrain-lo", &tt.terrain_lo);
        let reads = tt.slope[0].0.clone();
        tt.reads_root = [reads.clone()].into();
        let tw = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
        );
        assert_eq!(tw.terrain_root.len(), 1, "the root stale");
        assert_eq!(
            tw.left.unknown_for["root-tiles"].until,
            ("terrain-root", "terrain-root".to_string()),
            "what works it out"
        );
        assert_eq!(super::super::steps::input_readers("root-tiles").collect::<Vec<_>>(), ["slope-hi"]);
        let offered: Vec<&str> = tw.slope.iter().map(|t| t.0.as_str()).collect();
        let keyed = tt.slope.iter().filter(|t| t.1.is_some()).count();
        assert!(!offered.contains(&reads.as_str()) && offered.len() + 1 == keyed, "{offered:?}");
        done.record("terrain-root", &tw.terrain_root);
        let tw = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
        );
        assert!(tw.terrain_root.is_empty() && tw.slope.iter().any(|t| t.0 == reads));
    }

    /// A step whose stale targets wait for another step's (slope for the terrain of its z3 tile and its
    /// neighbours', the terrain assemblies for their z6 tiles) reports a waiting note saying so
    /// (`TerrainWork::held`, `Planned::held`); once the terrain is built the slope's note is gone. A z6
    /// tile made again for its mid alone holds its assembly, not its slope.
    #[test]
    fn steps_held_for_other_steps_targets_report_a_note() {
        let c = cov();
        let m: BTreeMap<String, String> = BTreeMap::new();
        let tt = terrain_slope_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles_for(&m),
        ));
        let tw = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &Keys::default(),
        );
        assert!(tw.slope.is_empty() && !tw.terrain.is_empty(), "slope offered none, terrain some: {tw:?}");
        let held = |tw: &TerrainWork, s: &str| tw.held.iter().find(|(h, _)| *h == s).map(|(_, w)| w.clone());
        assert!(held(&tw, "slope-hi").is_some_and(|n| n.contains("terrain-hi")), "{:?}", tw.held);
        assert!(held(&tw, "terrain-lo").is_some_and(|n| n.starts_with("wait for terrain-hi")), "{:?}", tw.held);
        assert!(held(&tw, "slope-lo").is_some());
        // The terrain all built: slope's hi tiles are offered, and say nothing.
        let mut done = Keys::default();
        done.record("terrain-hi", &tt.terrain);
        done.record("terrain-lo", &tt.terrain_lo);
        let tw = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
        );
        assert!(!tw.slope.is_empty(), "{tw:?}");
        assert_eq!(held(&tw, "slope-hi"), None);
        assert_eq!(held(&tw, "terrain-lo"), None);
        // One z6 tile stale (no mid anywhere): its z3 tile's others are made again for their mids
        // alone, which their assembly waits for (`Read::Mids`) and what reads their packs doesn't.
        let p = tt.terrain[0].0.clone();
        done.terrain_hi.insert(p.clone(), "stale".into());
        let tw = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
        );
        let q = z3_of(&p);
        let u = TileId::parse(&p).unwrap();
        let near: Vec<String> = edge_neighbours(6, u.x, u.y).into_iter().map(|(x, y)| format!("6/{x}/{y}")).collect();
        let t = tw
            .terrain
            .iter()
            .map(|t| t.0.clone())
            .find(|t| *t != p && z3_of(t) == q && !near.contains(t))
            .expect("a z6 tile made again for its mid");
        assert!(!tw.left.left("terrain-hi", &t) && tw.left.mid_left("terrain-hi", &t), "{t}");
        assert!(tw.left.left("terrain-hi", &p));
        let waits = |s: &str, x: &str| match readiness(s, x, &tw.left) {
            Ready::Waits(w) => w,
            _ => Vec::new(),
        };
        assert!(waits("slope-hi", &t).iter().all(|(s, _)| *s != "terrain-hi"), "{:?}", waits("slope-hi", &t));
        assert!(waits("terrain-lo", q.as_deref().unwrap()).contains(&("terrain-hi", t.clone())));
    }

    /// The terrain and slope hi packs and mids of z6 tiles the coverage has left are "none" z6 tiles,
    /// run whenever (no assembly waits for them), their z3 tiles left until they are: the z6 tiles
    /// reading them wait. Their runs drop them, and then they're gone from the targets. A z6 tile
    /// near the coverage that makes no hi tile is keyed apart: a record from before isn't current.
    #[test]
    fn packs_the_coverage_has_left_are_dropped_by_none_pieces() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let pieces: Vec<(u32, u32)> = coverage_tiles(&c).into_values().flatten().collect();
        // Everything built: the coverage's z6 tiles and assembly, and two z6 tiles it has left, one
        // in its z3 tile (6/24/23), one in another (6/40/20, terrain alone, its slope mid alone).
        for &(x, y) in &pieces {
            for l in [format!("layers/terrain/hi/6-{x}-{y}"), format!("layers/slope/hi/6-{x}-{y}")] {
                m.insert(l.clone(), format!("{l}.1111111111111111.pack"));
            }
            for l in [terrain::terrain_pack::mid_logical(x, y), terrain::slope_pack::mid_logical(x, y)] {
                m.insert(l.clone(), format!("{l}.1111111111111111.sect"));
            }
        }
        for l in [
            "layers/terrain/lo/3-3-2",
            "layers/slope/lo/3-3-2",
            "layers/terrain/hi/6-24-23",
            "layers/slope/hi/6-24-23",
            "layers/terrain/hi/6-40-20",
        ] {
            m.insert(l.into(), format!("{l}.2222222222222222.pack"));
        }
        for l in [terrain::terrain_pack::mid_logical(24, 23), terrain::slope_pack::mid_logical(40, 20)] {
            m.insert(l.clone(), format!("{l}.2222222222222222.sect"));
        }
        // And 3/5/2's lo packs, a z3 tile the coverage has left: "none" assemblies.
        for l in ["layers/terrain/lo/3-5-2", "layers/slope/lo/3-5-2"] {
            m.insert(l.into(), format!("{l}.3333333333333333.pack"));
        }
        let tt = terrain_slope_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles_for(&m),
        ));
        assert_eq!(
            tt.terrain_lo_none,
            vec![("3/5/2".to_string(), crate::agent::steps::none_key("terrain-lo", "3/5/2").unwrap())]
        );
        assert_eq!(
            tt.slope_lo_none,
            vec![("3/5/2".to_string(), crate::agent::steps::none_key("slope-lo", "3/5/2").unwrap())]
        );
        assert!(!tt.terrain_lo.iter().any(|(q, _)| q == "3/5/2"));
        assert!(!pieces.contains(&(24, 23)) && !pieces.contains(&(40, 20)));
        assert_eq!(
            tt.terrain_none,
            vec![
                ("6/24/23".to_string(), crate::agent::steps::none_key("terrain-hi", "6/24/23").unwrap()),
                ("6/40/20".to_string(), crate::agent::steps::none_key("terrain-hi", "6/40/20").unwrap())
            ]
        );
        assert_eq!(
            tt.slope_none,
            vec![
                ("6/24/23".to_string(), crate::agent::steps::none_key("slope-hi", "6/24/23").unwrap()),
                ("6/40/20".to_string(), crate::agent::steps::none_key("slope-hi", "6/40/20").unwrap())
            ]
        );
        assert!(!tt.terrain.iter().any(|(t, _)| t == "6/24/23" || t == "6/40/20"), "not pieces");
        let mut done = Keys::default();
        done.record("terrain-hi", &tt.terrain);
        done.record("terrain-lo", &tt.terrain_lo);
        done.record("slope-hi", &tt.slope.iter().map(|(t, k)| (t.clone(), k.clone().unwrap())).collect::<Vec<_>>());
        done.record("slope-lo", &tt.slope_lo);
        let tw = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
        );
        assert_eq!(tw.terrain, tt.terrain_none, "the none pieces alone");
        assert_eq!(tw.slope, tt.slope_none, "slope's whenever: they read no terrain");
        assert_eq!(tw.terrain_lo, tt.terrain_lo_none, "the none assembly alone, whenever");
        assert_eq!(tw.slope_lo, tt.slope_lo_none, "3/3/2's slope assembly waits for its none piece");
        assert_eq!(
            tw.terrain_left,
            ["3/3/2", "3/5/2"].map(String::from).into(),
            "their z3 tiles left until they've run"
        );
        assert!(tw.terrain_pieces_left.contains("6/24/23") && tw.slope_pieces_left.contains("6/40/20"));
        // Run: their packs and mids dropped, gone from the targets.
        terrain_did(&mut m, &mut done, &Work { step: "terrain-hi".into(), targets: tw.terrain.clone() });
        terrain_did(&mut m, &mut done, &Work { step: "slope-hi".into(), targets: tw.slope.clone() });
        terrain_did(&mut m, &mut done, &Work { step: "terrain-lo".into(), targets: tw.terrain_lo.clone() });
        terrain_did(&mut m, &mut done, &Work { step: "slope-lo".into(), targets: tw.slope_lo.clone() });
        assert!(!m.keys().any(|l| l.ends_with("6-24-23") || l.ends_with("6-40-20") || l.ends_with("3-5-2")), "{m:?}");
        let tt = terrain_slope_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles_for(&m),
        ));
        assert!(
            tt.terrain_none.is_empty()
                && tt.slope_none.is_empty()
                && tt.terrain_lo_none.is_empty()
                && tt.slope_lo_none.is_empty()
        );
        let tw = terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
        );
        assert!(tw.terrain.is_empty() && tw.terrain_left.is_empty(), "{tw:?}");
        // A run's hand-off waiting to be merged (its record on top, the manifest not yet changed):
        // not run again.
        m.insert("layers/terrain/hi/6-40-20".into(), "layers/terrain/hi/6-40-20.2222222222222222.pack".into());
        let tt = terrain_slope_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles_for(&m),
        ));
        assert_eq!(tt.terrain_none.len(), 1);
        assert!(terrain_work(
            &tt,
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &done
        )
        .terrain
        .is_empty());
        // A z6 tile making no hi tile (terrain::terrain_pack::makes_hi): keyed apart from one that does.
        let d = tempfile::tempdir().unwrap();
        let near = terrain::terrain_pack::testkit::near_without_hi(d.path());
        let (e, tiles) = (BTreeMap::new(), TerrainTiles::new(None));
        let x = KeyCtx::new(&near, "d", &e, &e, None, &tiles);
        let tt = terrain_slope_targets(&x);
        let key = |t: &str| tt.terrain.iter().find(|(u, _)| u == t).unwrap().1.clone();
        let lines = |t: &str| crate::agent::steps::key_lines("terrain-hi", t, &x).unwrap();
        assert_eq!(Some(key("6/21/18")), crate::agent::steps::key("terrain-hi", "6/21/18", &x));
        assert!(lines("6/21/18").contains(&"in makes-hi no hi tiles".to_string()), "{:?}", lines("6/21/18"));
        assert!(!lines("6/22/18").iter().any(|l| l.starts_with("in makes-hi")), "one making hi tiles");
    }

    /// Every step of the plan done as its job does it (`did`, `terrain_did`), a z6 tile's candidates in
    /// the manifest once they're made; the steps run, in order, until nothing's left.
    /// Docs/readiness.md §7: the plan holds nothing undeclared. Each target left of a step that
    /// declares its reads (`Planned::left`) is offered just when its readiness there is `Yes`, but for
    /// what's held by no read: a time gate (`GATED`), a key not known yet. And one `Worked` over the
    /// plan's view, asked of every target in turn, answers each as `readiness` alone does.
    fn waits_are_reads(p: &Planned) {
        use crate::agent::steps::{readiness, row, Worked};
        let mut shared = Worked::new(&p.left);
        let offered: BTreeSet<(&str, &str)> =
            p.work.iter().flat_map(|w| w.targets.iter().map(move |t| (w.step.as_str(), t.0.as_str()))).collect();
        // (A drop reads nothing: its packs go whenever, docs/readiness.md §4's "none" targets.)
        let drops: BTreeSet<(&str, &str)> = p
            .work
            .iter()
            .flat_map(|w| {
                w.targets
                    .iter()
                    .filter(|t| is_none_key(&w.step, &t.0, &t.1))
                    .map(move |t| (w.step.as_str(), t.0.as_str()))
            })
            .collect();
        for (step, ts) in &p.left.targets {
            if row(step).is_none_or(|r| r.reads.is_empty()) || GATED.contains(step) {
                continue;
            }
            for t in ts {
                let r = readiness(step, t, &p.left);
                assert_eq!(shared.readiness(step, t), r, "{step} {t}: its readiness after the others' asked");
                let on = offered.contains(&(*step, t.as_str()));
                if drops.contains(&(*step, t.as_str())) {
                    continue;
                }
                assert!(!on || r == Ready::Yes, "{step} {t} offered, its readiness {r:?}");
                let unknown = p.unknown.contains(t) && *step == "unit";
                assert!(on || r != Ready::Yes || unknown, "{step} {t} ready, not offered: {:?}", p.work);
            }
        }
    }

    /// Docs/readiness.md §7: every target the plan holds waits for one of its declared reads, and
    /// every one ready is offered (`waits_are_reads`, which every `run_all` checks at each plan):
    /// the regions' terrain, slope and z6 tiles, and the landmarks' chain, built from nothing.
    #[test]
    fn every_wait_is_a_read() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        for l in ["work/trailends/d", "work/summits/d"] {
            m.insert(l.into(), format!("{l}.6161616161616161.bin"));
        }
        let mut done = Keys::default();
        let ran = run_all(&c, &reach(), &mut m, &mut done);
        for s in ["terrain-hi", "terrain-lo", "slope-hi", "slope-lo", "unit", "pois", "peaks"] {
            assert!(ran.iter().any(|r| r.starts_with(&format!("{s} "))), "{s} ran: {ran:?}");
        }
    }

    /// Docs/readiness.md §7: every key the plan offers a target under is crate::agent::steps::key's
    /// with the full context (a "none" target's, `steps::none_key`), byte for byte, for every step
    /// whose keys are derived (`steps::derived`). The steps whose keys it checked.
    fn keys_are_derived(p: &Planned, x: &KeyCtx) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        for w in p.work.iter().filter(|w| crate::agent::steps::derived(&w.step)) {
            for (t, k) in &w.targets {
                let derived = match crate::agent::steps::none_key(&w.step, t) {
                    Some(n) if n == *k => Some(n),
                    _ => crate::agent::steps::key(&w.step, t, x),
                };
                assert_eq!(derived.as_deref(), Some(k.as_str()), "{} {t}: the derived key", w.step);
            }
            seen.insert(w.step.clone());
        }
        seen
    }

    /// A key memo serves only the context it was first given with (task #880 step 2): a context
    /// read again the same takes it; one of another pass or manifest doesn't, its keys worked out
    /// afresh. (The terrain's state: tiles::tests::a_damaged_kept_index_is_read_again_and_one_unread_is_said.)
    #[test]
    fn a_key_memo_serves_only_its_own_context() {
        let (c, inputs, tiles) = (Coverage::default(), BTreeMap::new(), TerrainTiles::new(None));
        let m: BTreeMap<String, String> = BTreeMap::new();
        let other_m = BTreeMap::from([("a".to_string(), "b".to_string())]);
        let memo = KeyMemo::default();
        assert!(KeyCtx::new(&c, "d", &m, &inputs, None, &tiles).memo(&memo).memo.is_some());
        assert_eq!(memo.get_or("unit", "6/1/1", || Some("k".into())), Some("k".into()));
        let again = KeyCtx::new(&c, "d", &m, &inputs, None, &tiles);
        assert!(memo.serves(&again) && again.memo(&memo).memo.is_some());
        for other in
            [KeyCtx::new(&c, "e", &m, &inputs, None, &tiles), KeyCtx::new(&c, "d", &other_m, &inputs, None, &tiles)]
        {
            assert!(!memo.serves(&other) && other.memo(&memo).memo.is_none());
        }
        assert!(memo.serves(&again), "still its first context's");
    }

    /// The pass's steps (`PASS_STEPS`) are keyed alike in `PassCtx`'s context and with the coverage,
    /// the reaches, the terrain packs and the planner's inputs, in every fixture build: their keys
    /// read none of those.
    #[test]
    fn the_pass_steps_read_no_coverage() {
        let cx = PassCtx::default();
        for f in fixtures() {
            let tiles = (f.tiles)(&f.m);
            let full = KeyCtx::new(&f.c, "d", &f.m, &f.inputs, f.reach.as_ref(), &tiles);
            for s in PASS_STEPS {
                assert!(crate::agent::steps::derived(s), "{s}");
                let lines = |x: &KeyCtx| crate::agent::steps::key_lines(s, s, x);
                assert_eq!(lines(&cx.ctx("d", &f.m)), lines(&full), "{} {s}", f.name);
            }
        }
    }

    /// `pass_work`'s holds and waits, apart from its works: what a held step leaves out of the jobs
    /// the checklist still counts left (`PassWork::left`), and what's read only as far as it's asked.
    #[test]
    fn pass_work_holds_stay_apart_from_its_works() {
        let date = "d";
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for st in inputs::osmpass::SETS {
            let l = inputs::osmpass::set_name(date, st.0);
            m.insert(l.clone(), format!("{l}.1111111111111111.osm.pbf"));
        }
        for l in [
            format!("sources/osm/{date}/outlines"),
            format!("sources/osm/{date}/pieces/6-28-16"),
            format!("layers/basemap/world-{date}"),
            format!("work/summits/{date}"),
            inputs::inputs::logical(inputs::inputs::languages::UNIT),
            inputs::inputs::logical(inputs::inputs::heritage::UNIT),
            inputs::inputs::logical(inputs::inputs::translations::UNIT),
            inputs::inputs::logical(inputs::inputs::descriptions::UNIT),
        ] {
            m.insert(l.clone(), format!("{l}.2222222222222222.bin"));
        }
        let run = |m: &BTreeMap<String, String>,
                   keys: &Keys,
                   lakefill: Result<Option<String>, String>,
                   reach: Option<fn() -> roads::reach::LoadError>,
                   failures: u32,
                   names: Option<&dyn Fn() -> NamesTodo>| {
            let reads = PassReads {
                release: Some("r".into()),
                lakefill,
                reach: &|| reach.map(|e| e()),
                failures: &|_| failures,
            };
            pass_work(Some(date), m, keys, reads, names)
        };
        let source = || Ok(Some("a.zip 1".to_string()));
        let ids = |w: &PassWork| w.jobs.iter().map(|j| j.step).collect::<Vec<_>>();
        let left_of = |w: &PassWork, s: &str| w.left[WORLDWIDE_STEPS.iter().position(|x| *x == s).unwrap()];
        let no_names = || -> NamesTodo { panic!("names-to-do's gate asked under the outlines' hold") };

        // The outlines have work: nothing else planned, names-to-do's gate not asked; all counted left.
        let none = Keys::default();
        let w = run(&m, &none, source(), None, 2, Some(&no_names));
        assert!(w.outlines_hold);
        assert_eq!(ids(&w), ["outlines"]);
        assert!(w.waits.len() == 1 && w.waits[0].why.contains("outlines job"), "{:?}", w.waits);
        assert!(!w.lakefill_held && !w.buildings_made);
        for s in ["outlines", "trailends", "reach", "buildings", "labels", "lakefill", "water"] {
            assert!(left_of(&w, s), "{s}");
        }

        // Failed enough with outlines to go on with: the rest planned, said; the summits apart.
        let w = run(&m, &none, source(), None, 3, None);
        assert!(!w.outlines_hold);
        assert_eq!(
            ids(&w),
            ["outlines", "trailends", "regions-land", "reach", "buildings", "labels", "spoken", "lakefill", "water"]
        );
        assert!(w.waits.iter().any(|x| x.step.as_deref() == Some("outlines") && x.why.contains("failed 3 times")));
        assert!(w.summits.is_some() && left_of(&w, "summits"));
        assert!(w.waits.iter().any(|x| x.step.as_deref() == Some("lakefill")), "{:?}", w.waits);
        assert!(!w.lakefill_held, "failed enough: the water goes without it");

        // None to go on with: held, however often it failed.
        let mut bare = m.clone();
        bare.remove(&format!("sources/osm/{date}/outlines"));
        let w = run(&bare, &none, source(), None, 3, None);
        assert!(w.outlines_hold && left_of(&w, "outlines"));

        // The outlines done: the lake fill holds the water, its job planned; unreadable, no job, held
        // and left.
        let mut keys = Keys::default();
        let cx = PassCtx::default();
        let o = outlines_work(&cx.ctx(date, &m), &keys).unwrap();
        keys.record(&o.step, &o.targets);
        let w = run(&m, &keys, source(), None, 0, None);
        assert!(w.lakefill_held && ids(&w).contains(&"lakefill") && !w.outlines_hold);
        let w = run(&m, &keys, Err("no folder".into()), None, 0, None);
        assert!(w.lakefill_held && !ids(&w).contains(&"lakefill") && left_of(&w, "lakefill"));
        assert!(w.waits.iter().any(|x| x.step.as_deref() == Some("lakefill") && x.why == "no folder"));
        let w = run(&m, &keys, Ok(None), None, 0, None);
        assert!(!w.lakefill_held && !left_of(&w, "lakefill"), "no source, no fill");

        // The reaches made: asked only then; damaged, made again; unreadable, said alone.
        m.insert(roads::reach::logical(date), "made".into());
        let r = reach_work(&cx.ctx(date, &m), &keys).unwrap();
        keys.record(&r.step, &r.targets);
        let w = run(&m, &keys, source(), Some(|| roads::reach::LoadError::Bad("x".into())), 0, None);
        assert!(ids(&w).contains(&"reach") && !left_of(&w, "reach"), "made, as the checklist counts it");
        let w =
            run(&m, &keys, source(), Some(|| roads::reach::LoadError::Io(std::io::ErrorKind::Other.into())), 0, None);
        assert!(!ids(&w).contains(&"reach"));
        assert!(w.waits.iter().any(|x| x.why.contains("can't be read now")), "{:?}", w.waits);

        // The buildings' release: made, or none declared, its scan's parts may go.
        let w = run(&m, &keys, source(), None, 0, None);
        assert!(ids(&w).contains(&"buildings") && !w.buildings_made && left_of(&w, "buildings"));
        let reads = |release| PassReads { release, lakefill: Ok(None), reach: &|| None, failures: &|_| 0 };
        let w = pass_work(Some(date), &m, &keys, reads(None), None);
        assert!(w.buildings_made && left_of(&w, "buildings"), "none readable: counted left, no job");
        m.insert(bld::buildtiles::index_logical("r"), "made".into());
        let w = pass_work(Some(date), &m, &keys, reads(Some("r".into())), None);
        assert!(w.buildings_made && !left_of(&w, "buildings"));

        // Names-to-do, pass or none: due, gated by time, or waiting for the inputs it reads.
        let names = |since| move || NamesTodo { key: Some("map 7".into()), since, idle: false };
        let step_is = |w: &PassWork| w.jobs.iter().any(|j| j.step == "names-todo" && j.args.len() == 4);
        assert!(step_is(&pass_work(None, &m, &keys, reads(None), Some(&names(None)))));
        let shut = pass_work(None, &m, &keys, reads(None), Some(&names(Some(60))));
        assert!(shut.jobs.is_empty() && shut.waits.is_empty(), "{:?}", shut.jobs);
        let due = pass_work(None, &m, &keys, reads(None), Some(&names(Some(NAMES_TODO_EVERY_S))));
        assert!(step_is(&due));
        m.remove(&inputs::inputs::logical(inputs::inputs::translations::UNIT));
        let w = pass_work(None, &m, &keys, reads(None), Some(&names(None)));
        assert!(w.jobs.is_empty() && w.waits[0].step.as_deref() == Some("names-todo"), "{:?}", w.waits);
        // (Without its key, nothing said: no map yet.)
        let w = pass_work(None, &m, &keys, reads(None), Some(&|| NamesTodo { key: None, since: None, idle: true }));
        assert!(w.jobs.is_empty() && w.waits.is_empty());
    }

    /// From nothing to built, every target the plan offers (and so records) is keyed as
    /// crate::agent::steps::key derives it (`keys_are_derived`), for every step it offers whose keys
    /// are derived.
    #[test]
    fn offered_keys_are_derived() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        for l in ["work/trailends/d", "work/summits/d"] {
            m.insert(l.into(), format!("{l}.6161616161616161.bin"));
        }
        let mut done = Keys::default();
        run_all(&c, &reach(), &mut m, &mut done);
        let seen = KEYS_SEEN.with(|s| s.borrow().clone());
        eprintln!("every offered key derived byte for byte, of {seen:?}");
        for s in
            ["heritage-sites", "terrain-hi", "terrain-lo", "slope-hi", "slope-lo", "unit", "pois", "peaks", "items"]
        {
            assert!(seen.contains(s), "{s}'s key checked: {seen:?}");
        }
        // And the 3D buildings', depth's and the polar caps' chains, as their tests' plans offer them.
        let inputs = bld_inputs(&c, "a");
        let tiles = tiles_for(&m);
        let x = KeyCtx::new(&c, "d", &m, &inputs, None, &tiles);
        let w = bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &Keys::default(),
            &|_| (0, (0, 0, 0, 0)),
        );
        let p = Planned { work: w, ..Default::default() };
        assert!(keys_are_derived(&p, &x).contains("bldprep"));
    }

    /// Every target of `step` with its key as the planner's enumerations key it (`key_now`),
    /// `UNKNOWN` for one whose key can't be worked out now: what the step lists as its targets; None
    /// for a step whose key isn't derived (`steps::derived`).
    pub(crate) fn step_keys_all(step: &str, x: &KeyCtx) -> Option<Vec<(String, String)>> {
        let none = Keys::default();
        let (cov, date, m, inputs) = (x.cov, x.date, x.m.whole(), x.inputs.whole());
        let world = |k: Option<String>| Some(k.map(|k| vec![(step.to_string(), k)]).unwrap_or_default());
        let of_work = |w: Option<Work>| Some(w.map(|w| w.targets).unwrap_or_default());
        let tt = || terrain_slope_targets(x);
        let known =
            |v: Vec<(String, Option<String>)>| v.into_iter().filter_map(|(t, k)| Some((t, k?))).collect::<Vec<_>>();
        let tiled = |v: Vec<(TileId, String)>| Some(v.into_iter().map(|(u, k)| (u.slash(), k)).collect());
        let trees = || trees_targets(x);
        match crate::agent::steps::current(step) {
            "outlines" => world(outlines_key(x)),
            "regions-land" => of_work(regions_land_work(x, &none)),
            "trailends" => of_work(trailends_work(x, &none)),
            "reach" => world(reach_key(x)),
            "labels" => of_work(labels_work(x, &none)),
            "polar-points" => of_work(polar_points_work(x, &none)),
            "spoken" => of_work(spoken_work(x, &none)),
            "summits" => of_work(summits_work(x, &none)),
            "water" => of_work(water_work(x, &none)),
            "timetables-todo" => of_work(timetables_todo_work(x, &none)),
            "heritage-sites" => world(heritage_sites_key(x)),
            "terrain-water" => of_work(terrain_water_work(x, &none)),
            "pyramids-fill" => pyramids_targets(x),
            "terrain-hi" => {
                let t = tt();
                Some(t.terrain.into_iter().chain(t.terrain_none).collect())
            }
            "terrain-lo" => {
                let t = tt();
                Some(t.terrain_lo.into_iter().chain(t.terrain_lo_none).collect())
            }
            "terrain-deep" => {
                let t = tt();
                Some(t.terrain_deep.into_iter().chain(t.terrain_deep_none).collect())
            }
            "slope-hi" => {
                let t = tt();
                Some(known(t.slope).into_iter().chain(t.slope_none).collect())
            }
            "slope-lo" => {
                let t = tt();
                Some(t.slope_lo.into_iter().chain(t.slope_lo_none).collect())
            }
            "slope-deep" => {
                let t = tt();
                Some(known(t.slope_deep).into_iter().chain(t.slope_deep_none).collect())
            }
            "trees" => Some(trees().pieces.into_iter().map(|(t, k, _)| (t, k)).collect()),
            "trees-lo" => Some(trees().lo.into_iter().map(|(t, k, _)| (t, k)).collect()),
            "unit" => Some(super::unit_keys(x).into_iter().filter_map(|(u, k)| Some((u.slash(), k?))).collect()),
            "pois" => tiled(pois_keys(x)?),
            "peaks" => tiled(peaks_keys(x)),
            "items" => {
                let now = current_pois(cov, date, m);
                world((!now.is_empty()).then(|| items_key(x)))
            }
            "heritage" => world(heritage_key(x)),
            "marks" => {
                pois_keys(x)?;
                world(Some(marks_key(x)))
            }
            "overlays" => world(overlays_key(x)),
            "roadunits" => world(roadunits_key(x)),
            "stations" | "ferries" => world(transit_key(step, x)),
            "terrain-root" => world(root_key("terrain", x)),
            "slope-root" => world(root_key("slope", x)),
            "lake-depth" => depth_targets(x).map(|d| d.lakes),
            "depth" => depth_targets(x).map(|d| d.hi),
            "depth-lo" => depth_targets(x).map(|d| d.lo),
            "depth-root" => world(depth_root_key(x)),
            "available" => Some(available_targets(x)),
            "available-built" => Some(available_built_target(x).into_iter().collect()),
            "region-tiles" => Some(region_tiles_target(x).into_iter().collect()),
            "polar-terrain" => polar_targets(x).map(|p| p.terrain),
            "polar-slope" => polar_targets(x).map(|p| p.slope),
            "polar-root" => polar_targets(x).map(|p| p.root),
            "bld-fetch" => bld_sources(inputs).map(|_| vec![(step.to_string(), bld_fetch_key(x))]),

            "bldprep" => bld_sources(inputs).map(|_| bld_targets(x).prep),
            "bldtiles" => bld_sources(inputs).map(|_| bld_targets(x).tiles),
            "bldfield-lo" => {
                bld_sources(inputs).map(|_| bld_targets(x).lo.into_iter().map(|(q, k, _)| (q, k)).collect())
            }
            "rail-feeds" | "rail" => {
                // (The chain's first stale step as if each before it succeeded: rail's once its feeds'
                // is recorded.)
                let mut d = Keys::default();
                let feeds = rail_next(x, &d)??;
                if step == "rail-feeds" {
                    return Some(feeds.targets);
                }
                d.record(&feeds.step, &feeds.targets);
                of_work(rail_next(x, &d)?)
            }
            _ => None,
        }
    }

    /// A build the scheme-2 keys' tests key steps in: the coverage, the manifest, the planner's
    /// inputs, the reaches, and the terrain packs' indexes and declared sources it holds for a
    /// manifest (`tiles`).
    pub(crate) struct Fixture {
        pub name: &'static str,
        pub c: Coverage,
        pub m: BTreeMap<String, String>,
        pub inputs: BTreeMap<String, String>,
        pub reach: Option<Reaches>,
        pub tiles: Box<dyn Fn(&BTreeMap<String, String>) -> TerrainTiles + Sync>,
    }

    impl Fixture {
        /// For each of `steps`, every target whose key is known (`step_keys_all`) with its key
        /// lines, in this build with manifest `m` and `inputs`: one context for them all, as a plan
        /// has (its terrain tiles held once, its keys and the terrain's and slope's targets worked
        /// out once, `KeyMemo`; #969: each step's own context and tiles made
        /// a_key_names_exactly_its_reads 581 s on the test Mac).
        fn keys<'s>(
            &self,
            steps: &[&'s str],
            m: &BTreeMap<String, String>,
            inputs: &BTreeMap<String, String>,
        ) -> BTreeMap<&'s str, BTreeMap<String, Option<Vec<String>>>> {
            let tiles = (self.tiles)(m);
            let memo = KeyMemo::default();
            let x = KeyCtx::new(&self.c, "d", m, inputs, self.reach.as_ref(), &tiles).memo(&memo);
            steps
                .iter()
                .map(|&step| {
                    let keys = step_keys_all(step, &x)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|(_, k)| k != UNKNOWN)
                        .map(|(t, _)| {
                            let lines = crate::agent::steps::key_lines(step, &t, &x);
                            (t, lines)
                        })
                        .collect();
                    (step, keys)
                })
                .collect()
        }

        /// The manifest entries the tests over every change change (#1539): before a publish
        /// (`every_entry`) every one; otherwise every `SAMPLE`th in their order, the first
        /// included, so each fixture still has some of each part of the build (its sources, its
        /// terrain and slope, its work files): a fixture's 64 entries changed, removed and added
        /// back were most of those tests' 9-16 s alone on the M4, up to the 3 min of nextest's
        /// bound on it loaded.
        fn entries(&self) -> Vec<&String> {
            let every = every_entry();
            self.m.keys().enumerate().filter(|(i, _)| every || i % SAMPLE == 0).map(|(_, l)| l).collect()
        }

        /// Each manifest entry of `entries` and each input changed alone (its content or value with
        /// a mark added): what changed, and the manifest and inputs with it.
        fn one_changed(&self) -> Vec<(String, BTreeMap<String, String>, BTreeMap<String, String>)> {
            let mut out = Vec::new();
            for l in self.entries() {
                let mut m2 = self.m.clone();
                m2.insert(l.clone(), format!("{}~", self.m[l]));
                out.push((l.clone(), m2, self.inputs.clone()));
            }
            for (n, v) in &self.inputs {
                let mut i2 = self.inputs.clone();
                i2.insert(n.clone(), format!("{v}~"));
                out.push((format!("input {n}"), self.m.clone(), i2));
            }
            out
        }

        /// For each of `steps`, every target's key (`step_keys_all`; None: unknown) in this build
        /// with manifest `m`, `inputs`, reaches `reach` and terrain `tiles`, derived with one memo
        /// as a plan's (`keys`), after the plan's warm passes (`plan_with`: their memos in `tiles`
        /// the keys find), recording (a shadow plan's, `KeyMemo::after`) or not: by (step, target), with what
        /// each read when recorded, and the terrain's load state then (`TerrainTiles::load_state`).
        #[allow(clippy::too_many_arguments)]
        fn derived(
            &self,
            steps: &[&str],
            m: &BTreeMap<String, String>,
            inputs: &BTreeMap<String, String>,
            reach: Option<&Reaches>,
            tiles: &TerrainTiles,
            recording: bool,
        ) -> (BTreeMap<(String, String), Option<String>>, Option<ReadSets>, u64) {
            let memo = if recording { KeyMemo::after(None, &Default::default(), false).0 } else { KeyMemo::default() };
            let x = KeyCtx::new(&self.c, "d", m, inputs, reach, tiles).memo(&memo);
            crate::agent::idents::warm_asked(&x);
            crate::agent::idents::warm_lakes(&x);
            crate::agent::idents::warm_peaks(&x);
            let mut keys = BTreeMap::new();
            for &step in steps {
                for (t, _) in step_keys_all(step, &x).unwrap_or_default() {
                    let k = crate::agent::steps::derived_key(step, &t, &x);
                    keys.insert((step.to_string(), t), k);
                }
            }
            let load = tiles.load_state();
            (keys, memo.read_sets(), load)
        }
    }

    /// Of the manifest entries, the tests over every change take one in this many (`Fixture::entries`)
    /// but before a publish.
    const SAMPLE: usize = 6;

    /// Whether the tests over every change take every manifest entry: in publish's run, which sets
    /// SCENIC_PUBLISH (tools/app/publish.sh), the gate every change passes; a sample in every other
    /// (check.sh's, an agent's). By hand: SCENIC_PUBLISH=1 in the run's command.
    fn every_entry() -> bool {
        std::env::var_os("SCENIC_PUBLISH").is_some()
    }

    /// The threads a test working through its cases takes: a test's own share of its run's cores,
    /// RAYON_NUM_THREADS as tools/app/remote-tests.sh sets it (#1563: the run's cores over its test
    /// threads, 2 at least), as rayon's own pools in the code under test take it; else 4 at most. nextest runs as
    /// many tests at once as the run has test threads, so a test of a thread per core took them from
    /// the others (#1539: 14 a test on the M4 beside two other runs; #1563: in publish's run, 14
    /// tests at once of 14 threads each put the M4's load at 64-147 with nothing else on it).
    fn case_threads() -> usize {
        std::env::var("RAYON_NUM_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()).min(4))
    }

    /// `f` of each of `cases` on `case_threads` threads, each taking the next case left as it
    /// finishes one (#1560: cut into a run of cases a thread, the threads given the costlier cases,
    /// an entry removed and added back, ran twice as long as the rest: 7 s and 13.6 s of one test),
    /// so a caller orders them costliest first; what each gave, in no order.
    fn on_case_threads<C: Sync, R: Send>(cases: &[C], f: impl Fn(&C) -> R + Sync) -> Vec<R> {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let (next, f) = (&next, &f);
        std::thread::scope(|s| {
            let hs: Vec<_> = (0..case_threads().min(cases.len()))
                .map(|_| {
                    s.spawn(move || {
                        let mut out = Vec::new();
                        while let Some(c) = cases.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                            out.push(f(c));
                        }
                        out
                    })
                })
                .collect();
            hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
        })
    }

    /// A test's part of its cases (#1560): of `of` parts, those whose place in the cases is `k`
    /// more than a multiple of `of`, so each part holds some of each kind; `of` tests, one a part,
    /// take every case. A test over every change of a big fixture is cut in parts so each runs
    /// within the budget alone (tools/dev/testing.md, "Every test bounded") with every entry.
    #[derive(Clone, Copy)]
    struct Part {
        k: usize,
        of: usize,
    }

    const WHOLE: Part = Part { k: 0, of: 1 };

    impl Part {
        fn take<C>(self, cases: Vec<C>) -> Vec<C> {
            cases.into_iter().enumerate().filter(|(i, _)| i % self.of == self.k).map(|(_, c)| c).collect()
        }
    }

    /// The builds the scheme-2 keys' tests key steps in (`Fixture`): the tests' plans run to the end
    /// (with the pass's files the steps' keys read, the spacing and the 3D buildings' release); with
    /// a water source; with a pyramid read tile by tile; at a pole; with depth sources.
    pub(crate) fn fixtures() -> Vec<Fixture> {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        for l in ["work/trailends/d", "work/summits/d"] {
            m.insert(l.into(), format!("{l}.6161616161616161.bin"));
        }
        run_plans(&c, &reach(), &mut m, &mut Keys::default(), false);
        for kind in ["outlines", "coastline", "hikes", "summits", "named", "whs", "labels", "ferries"] {
            let l = inputs::osmpass::set_name("d", kind);
            m.entry(l.clone()).or_insert_with(|| format!("{l}.7a7a7a7a7a7a7a7a.osm.pbf"));
        }
        // (The pass's and the chains' other files the steps' keys read, made.)
        let src = landmarks::markconv::heritage_source("d");
        let made = [
            "sources/osm/c/outlines".to_string(),
            "sources/osm/d/outlines".to_string(),
            inputs::inputs::logical(inputs::inputs::languages::UNIT),
            inputs::lakefill::logical("d"),
            inputs::inputs::gtfs::RAIL_LINES.to_string(),
            inputs::inputs::gtfs::FERRY_LINES.to_string(),
            "sources/items/d/facts".to_string(),
            "sources/items/d/views".to_string(),
            landmarks::markconv::HERITAGE_DOTS.to_string(),
            format!("{src}/layer-heritage"),
            format!("{src}/details-heritage"),
            format!("{src}/props-heritage"),
            format!("{src}/layer-summary"),
            inputs::inputs::logical(inputs::inputs::feeds::UNIT),
            inputs::inputs::logical(inputs::inputs::gtfs::UNIT),
            inputs::rail::FEEDS.to_string(),
            inputs::rail::FERRY_FEEDS.to_string(),
            "base/6-28-16".to_string(),
            "global/roads/6-28-16".to_string(),
            inputs::osmpass::set_name("d", "rail"),
            "sources/osm/d/filtered".to_string(),
            inputs::inputs::regions::land::logical("d"),
        ];
        for l in made {
            m.entry(l.clone()).or_insert_with(|| format!("{l}.7b7b7b7b7b7b7b7b.bin"));
        }
        // (The source extents accepted, the terrain's pieces as the planner reads them from its
        // index: theplan::extents_lines.)
        m.insert(
            inputs::inputs::logical(inputs::inputs::extents::UNIT),
            "sources/inputs/extents/@index.3535353535353535.json".into(),
        );
        let mut inputs = spaced(&bld_inputs(&c, "d"));
        inputs.insert("extents:terrain".into(), "terrain/a.geojson 3636363636363636\n".into());
        // (The regions accepted, their stored geometry as the planner reads it from their index:
        // theplan::geometry_lines.)
        m.insert(
            inputs::inputs::logical(inputs::inputs::regions::UNIT),
            "sources/inputs/regions/@index.3737373737373737.json".into(),
        );
        inputs.insert("regions:geometry".into(), "europe/france.json 3838383838383838\n".into());
        let plain = |m: &BTreeMap<String, String>| tiles_for(m);
        // (With the pass's basemap the depth reads its water from: its digests not made yet.)
        let mut water = m.clone();
        water.insert("layers/basemap/world-d".into(), "layers/basemap/world-d.7c7c7c7c7c7c7c7c.pmtiles".into());
        // (A pyramid read tile by tile over the coverage, and the world's dataset.)
        let mut pm = BTreeMap::new();
        elevation_inputs(&mut pm);
        let index = pm[&inputs::inputs::logical(inputs::inputs::elevation::UNIT)].clone();
        let pyramids = move |_: &BTreeMap<String, String>| {
            let (mut a, cover) = dataset("gsi", "g1", Some(vec![[-22.0, 64.0, -21.0, 65.0]]));
            a.declaration.data = inputs::dem::declared::Data::Tiles {
                url: "https://g.org/{z}/{x}/{y}.png".into(),
                zoom: 15,
                encoding: "gsi-png".into(),
                every_zoom: false,
            };
            let mut t = TerrainTiles::new(None);
            t.hold_elevation(&index, vec![(a, cover), dataset("world", "w1", None)]);
            t
        };
        let d = tempfile::tempdir().unwrap();
        let pole = Coverage::fixture(
            &[Recipe { id: "p".into(), name: "P".into(), outline: vec!["place:0,-89.99,30".into()] }],
            None,
            d.path(),
        )
        .unwrap();
        // (The depth's sources, and the water source its targets read, all sea, their digests made.)
        struct Sea;
        impl codecs::terrain_water::WaterSource for Sea {
            fn polys(&self, _: u8, _: u32, _: u32) -> anyhow::Result<Vec<codecs::terrain_water::Poly>> {
                Ok(vec![codecs::terrain_water::tests::square(
                    codecs::terrain_water::Kind::Sea,
                    0,
                    0.0,
                    0.0,
                    256.0,
                    10.0,
                )])
            }
            fn pin(&self) -> String {
                "w".into()
            }
        }
        let mut dm: BTreeMap<String, String> = BTreeMap::new();
        dm.insert(
            inputs::inputs::logical(inputs::inputs::sources::UNIT),
            "sources/inputs/sources/@index.7d7d7d7d7d7d7d7d.json".into(),
        );
        dm.insert("layers/basemap/world-d".into(), "layers/basemap/world-d.7c7c7c7c7c7c7c7c.pmtiles".into());
        // (An assembly made: the depth's root has a pack to read.)
        let lo = terrain::depth::build::lo_logical(terrain::depth::LAYER, 3, 2);
        dm.insert(lo.clone(), format!("{lo}.7e7e7e7e7e7e7e7e.pack"));
        // (A source the lake-depth step makes, one pack of it made, in a z6 tile of the fine source's.)
        let lakes = terrain::depth::lakes::logical("globathy", (28, 16));
        dm.insert(lakes.clone(), format!("{lakes}.7b7b7b7b7b7b7b7b.tar"));
        let mut sources = depth_sources();
        let mut est = sources[1].clone();
        (est.id, est.code, est.lake, est.estimated, est.grids, est.pin) =
            ("globathy".into(), 14, true, true, Vec::new(), "globathy g".into());
        est.made = Some(terrain::depth::lakes::Method::Globathy);
        sources.push(est);
        let held =
            terrain::depth::grids::with_estimates(sources.clone(), &store::nasfs::NasRoot::local_for_test("/r"), &dm);
        let pin = terrain::terrain_pack::water_source_pin(&dm).unwrap();
        let mut idx = codecs::terrain_water::make_idx(&Sea, None, &depth_water_reads(&c, &held), &|_, _| {}).unwrap();
        idx.pin = pin.clone();
        // (But one: the terrain-water job has that one's digest to make, so it's keyed here.)
        idx.digests.pop_last();
        let name = format!("{}.0202020202020202.json", codecs::terrain_water::idx_logical(&pin));
        dm.insert(codecs::terrain_water::idx_logical(&pin), name.clone());
        let depth = move |m: &BTreeMap<String, String>| {
            let mut t = TerrainTiles::new(None);
            t.hold_depth_in(m, sources.clone());
            t.hold_water(&name, idx.clone());
            t
        };
        // (A fine dataset past the base's zoom everywhere: terrain-deep and slope-deep targets.)
        let deep = |m: &BTreeMap<String, String>| {
            let mut t = tiles_for(m);
            t.hold_zoom_sets(
                m,
                vec![terrain::terrain_zoom::Set {
                    id: "lidar".into(),
                    line: "lidar k".into(),
                    cover: inputs::dem::declared::Cover::of(None),
                    detail: terrain::terrain_zoom::Detail::Pyramid(14),
                    cut: None,
                    every_zoom: false,
                    presence: None,
                }],
            );
            t
        };
        vec![
            Fixture {
                name: "deep",
                c: c.clone(),
                m: m.clone(),
                inputs: inputs.clone(),
                reach: Some(reach()),
                tiles: Box::new(deep),
            },
            Fixture {
                name: "built",
                c: c.clone(),
                m,
                inputs: inputs.clone(),
                reach: Some(reach()),
                tiles: Box::new(plain),
            },
            Fixture {
                name: "water",
                c: c.clone(),
                m: water,
                inputs: inputs.clone(),
                reach: Some(reach()),
                tiles: Box::new(plain),
            },
            Fixture {
                name: "pyramids",
                c: c.clone(),
                m: pm,
                inputs: inputs.clone(),
                reach: None,
                tiles: Box::new(pyramids),
            },
            Fixture {
                name: "pole",
                c: pole,
                m: BTreeMap::new(),
                inputs: BTreeMap::new(),
                reach: None,
                tiles: Box::new(plain),
            },
            Fixture { name: "depth", c, m: dm, inputs, reach: None, tiles: Box::new(depth) },
        ]
    }

    /// The tests' plans' build (`fixtures`' "built") with its declarations held as a load holds
    /// them (`TerrainTiles::load`), each by the entry it's read from, so its keys run the
    /// derivations' own branches, not the tests' stand-ins for holding none: the geoid sources and
    /// the keys' sources by the accepted sources, the elevation datasets by their index with their
    /// heights converted by that geoid (`declared::line` names the conversion), the depth sources,
    /// the declared sets, the enclosed seas; and the coverage records of a z6 tile's roads and
    /// candidates and of its lake depth (`hold_asked`), which the plan's warm passes read.
    pub(crate) fn held_fixture() -> Fixture {
        use buildstore::asked::{target_line, target_logical, Record};
        use inputs::inputs::{elevation, logical, sources};
        let built = fixtures().into_iter().find(|f| f.name == "built").unwrap();
        let (c, mut m) = (built.c, built.m);
        let su = logical(sources::UNIT);
        m.insert(su.clone(), "sources/inputs/sources/@index.7d7d7d7d7d7d7d7d.json".into());
        m.insert(inputs::water::ENCLOSED.into(), format!("{}.7171717171717171.bin", inputs::water::ENCLOSED));
        let declared = move |m: &BTreeMap<String, String>| {
            let mut t = tiles_for(m);
            let Some(s) = m.get(&su) else { return t };
            t.hold_geoid(s, Vec::new());
            if let Some(i) = m.get(&logical(elevation::UNIT)) {
                let (mut a, cover) = dataset("world", "w1", None);
                a.convert = Some(inputs::dem::geoid::Conversion {
                    hops: Vec::new(),
                    digest: store::naming::hash16(format!("geoid of {s}").as_bytes()),
                });
                t.hold_elevation(i, vec![(a, cover)]);
            }
            t.hold_keyed(
                s,
                crate::agent::tiles::KeyedSources {
                    release: bld::buildtiles::TEST_RELEASE.into(),
                    unit: Some(format!("unit of {s}")),
                    trees: Some(format!("trees of {s}")),
                },
            );
            t.hold_depth(s, depth_sources());
            t.hold_zoom_sets(m, terrain::terrain_zoom::test_world(12));
            if let Some(e) = m.get(inputs::water::ENCLOSED) {
                t.hold_enclosed(e, inputs::water::Enclosed::default());
            }
            t
        };
        // (The records, put as their runs put them against this build, held while it names them.)
        let (u, reach) = (TileId { z: 6, x: 28, y: 16 }, reach());
        let t = u.slash();
        let fine = declared(&m).spacing(&m);
        // (The candidates' run asked a point inside; the roads' asked nothing.)
        let a = buildstore::coverage::Asking::new(&c);
        a.contains([-219_000_000, 641_300_000]);
        let unit_geo = reach.get(u).unwrap().coverage_key(&c, u, &*fine);
        let pois_geo = crate::agent::idents::clip_geo(&c, u);
        let lake_geo = crate::agent::idents::lake_ring_geo(&m, (u.x, u.y));
        let hi = &m["layers/terrain/hi/6-28-16"];
        let read = (28 * 64 + 5, 16 * 64 + 5);
        let h = store::naming::xxh3(format!("{hi} 12/{}/{}", read.0, read.1).as_bytes());
        let answers = vec![(terrain::depth::lakes::tile_question(read), terrain::depth::lakes::tile_answer(Some(h)))];
        let records = [
            ("unit", unit_geo, buildstore::coverage::Asking::new(&c).asked(), Vec::new()),
            ("pois", pois_geo, a.asked(), Vec::new()),
            ("lake-depth", lake_geo, Default::default(), answers),
        ];
        let mut held = Vec::new();
        for (step, geo, asked, also) in records {
            let line = target_line(&c, &geo, None, &|_| None);
            let content = format!("{}.6262626262626262.json.zst", target_logical(step, &t));
            m.insert(target_logical(step, &t), content.clone());
            held.push((content, Record::read_as(&c, geo, asked, also, line)));
        }
        let tiles = move |m: &BTreeMap<String, String>| {
            let mut t = declared(m);
            for (content, r) in &held {
                if m.values().any(|v| v == content) {
                    t.hold_asked(content, r.clone());
                }
            }
            t
        };
        Fixture { name: "held", c, m, inputs: built.inputs, reach: Some(reach), tiles: Box::new(tiles) }
    }

    /// The steps whose keys scheme 2 derives (a version declared: crate::agent::steps::key_lines).
    fn derived_steps() -> Vec<&'static str> {
        crate::agent::steps::TABLE.iter().filter(|r| !r.versions.is_empty()).map(|r| r.name).collect()
    }

    /// docs/readiness.md §7: a scheme-2 key names exactly its reads. For each step it derives, keyed
    /// in some fixture build, every target it lists has lines, and changing a manifest entry
    /// changes a target's key just when its key lines name that entry (by its logical name or its
    /// content), or the terrain tiles it reads inside the entry (a `Grain::Tiles` read's lines)
    /// changed. Of a sample of the entries but before a publish (`Fixture::entries`).
    #[test]
    fn a_key_names_exactly_its_reads() {
        let fixtures = fixtures();
        let mut keyed: BTreeSet<&str> = BTreeSet::new();
        for f in &fixtures {
            let mut all = f.keys(&derived_steps(), &f.m, &f.inputs);
            all.retain(|_, base| !base.is_empty());
            let steps: Vec<&str> = all.keys().copied().collect();
            for (step, base) in &all {
                keyed.insert(*step);
                for (t, lines) in base {
                    assert!(lines.is_some(), "{} {step} {t}: its scheme-2 key is worked out", f.name);
                }
            }
            // (Each change's keys worked out on threads of their own, #1112: a whole context's keys
            // a change, some 190 changes, were most of the test's time.)
            let changes: Vec<_> = f.one_changed().into_iter().filter(|c| !c.0.starts_with("input ")).collect();
            on_case_threads(&changes, |(l, m2, _)| {
                let moved = f.keys(&steps, m2, &f.inputs);
                let (own, content) = (format!("{l}="), f.m[l].as_str());
                for (step, base) in &all {
                    let after = &moved[step];
                    for (t, lines) in base {
                        let lines = lines.as_ref().unwrap();
                        let named = lines.iter().any(|s| s.contains(&own) || s.contains(content));
                        // (A key that can't be worked out after the change, its input unread: no
                        // key to compare.)
                        let Some(a) = after.get(t).and_then(|k| k.as_ref()) else { continue };
                        let changed = a != lines;
                        // (What changed besides the entry's own line: the tiles read inside it. Its
                        // lines looked up in a set, #1112: a slope target's thousands of tile lines
                        // searched one by one were half the test's 21 s.)
                        let tiles_only = changed && {
                            let was: std::collections::HashSet<&String> = lines.iter().collect();
                            a.iter().filter(|s| !was.contains(s)).all(|s| s.contains(" tile ") || s.contains(&own))
                        };
                        assert!(
                            changed == named || (changed && tiles_only),
                            "{} {step} {t}: {l} changed (named in its lines: {named}, key changed: {changed}) {lines:#?}",
                            f.name
                        );
                    }
                }
            });
        }
        let unkeyed: Vec<&str> = derived_steps().into_iter().filter(|s| !keyed.contains(s)).collect();
        assert!(unkeyed.is_empty(), "no fixture keys a target of {unkeyed:?}");
    }

    /// What a key's derivation records reading (docs/incremental-planning.md §4.1, task #880 step 3)
    /// sees every change that moves the key: in each fixture, and in one holding its declarations
    /// and coverage records as a load does (`held_fixture`), each manifest entry changed, removed
    /// and added (to the build without it) alone, each input changed, and the reaches gone with
    /// their entry the same (the reach job due again: the context's rest, `context_rest`, of the
    /// reaches the keys read), every key that comes out otherwise after it is one the diff of what
    /// it read moves (buildstore::reads::Graph::moved). In the held build, each change again with
    /// the keys before it derived on terrain whose memos a plan before filled (one `TerrainTiles`
    /// for both: the warm passes' and the terrain's memos hit). The other way, a key moved that
    /// comes out the same (a read that changed under it, the key not naming it so), is the diff's
    /// imprecision: not a stale key, so counted, not failed. Of a sample of the entries but before a
    /// publish (`Fixture::entries`); the held build in a test of its own (#1539: each sets up its
    /// fixtures, 3.6 s of building a plan to the end; the two together were 15-21 s alone).
    #[test]
    fn the_recorded_reads_see_every_change_that_moves_a_key() {
        recorded_reads_see_every_change(fixtures(), WHOLE, if every_entry() { 30_000 } else { 3_000 });
    }

    #[test]
    fn the_recorded_reads_see_every_change_in_the_held_build() {
        recorded_reads_see_every_change(vec![held_fixture()], WHOLE, if every_entry() { 10_000 } else { 1_000 });
    }

    /// `the_recorded_reads_see_every_change_that_moves_a_key` in fixtures `all`, of the cases
    /// `part` takes: at least `least` keys checked.
    fn recorded_reads_see_every_change(all: Vec<Fixture>, part: Part, least: usize) {
        use buildstore::reads::{Changes, Diff};
        // (A build's manifest, inputs, and whether the keys read its reaches.)
        type State = (BTreeMap<String, String>, BTreeMap<String, String>, bool);
        struct Case {
            what: String,
            before: State,
            after: State,
            // (The keys before derived on terrain a plan of the same state filled the memos of.)
            warmed: bool,
        }
        let steps = derived_steps();
        let (mut checked, mut imprecise, mut by_fixture) = (0usize, 0usize, Vec::new());
        for f in &all {
            let reach = f.reach.is_some();
            let base: State = (f.m.clone(), f.inputs.clone(), reach);
            let case = |what: String, before: State, after: State| Case { what, before, after, warmed: false };
            let mut cases: Vec<Case> =
                f.one_changed().into_iter().map(|(l, m, i)| case(l, base.clone(), (m, i, reach))).collect();
            for l in f.entries() {
                let mut less = f.m.clone();
                less.remove(l);
                cases.push(case(format!("{l} removed"), base.clone(), (less.clone(), f.inputs.clone(), reach)));
                cases.push(case(format!("{l} added"), (less, f.inputs.clone(), reach), base.clone()));
            }
            if reach {
                cases.push(case("the reaches gone".into(), base.clone(), (f.m.clone(), f.inputs.clone(), false)));
            }
            if f.name == "held" {
                let warmed: Vec<Case> = cases
                    .iter()
                    .map(|c| Case {
                        what: format!("{} (warmed)", c.what),
                        before: c.before.clone(),
                        after: c.after.clone(),
                        warmed: true,
                    })
                    .collect();
                cases.extend(warmed);
            }
            let mut cases = part.take(cases);
            let reaches = |on: bool| f.reach.as_ref().filter(|_| on);
            // (The reaches by their entry, as the plan's by what they're read from.)
            let rest = |m: &BTreeMap<String, String>, on: bool| {
                let r = reaches(on).map(|_| m.get(&roads::reach::logical("d")).map_or("", String::as_str));
                context_rest(&f.c, "d", r)
            };
            // (A state's keys, recording what they read or not, on terrain of its own, warmed first
            // by a derivation of the same state or not.)
            let derive = |(m, i, r): &State, recording: bool, warmed: bool| {
                let tiles = (f.tiles)(m);
                if warmed {
                    f.derived(&steps, m, i, reaches(*r), &tiles, false);
                }
                f.derived(&steps, m, i, reaches(*r), &tiles, recording)
            };
            // (The base build's derived once, #1560: every case is from it but an entry's adding,
            // which is to it; each case had derived it again, the same keys and reads.)
            let from_base = derive(&base, true, false);
            let from_warmed = (f.name == "held").then(|| derive(&base, true, true));
            let to_base = derive(&base, false, false);
            // (The costliest first: those deriving two states, an adding's before warmed.)
            cases.sort_by_key(|c| !(c.warmed && c.before != base));
            let counts = on_case_threads(&cases, |Case { what, before, after, warmed }| {
                let (own_before, own_after);
                let (keys, sets, load1) = match (before == &base, *warmed) {
                    (true, false) => &from_base,
                    (true, true) => from_warmed.as_ref().unwrap(),
                    (false, w) => {
                        own_before = derive(before, true, w);
                        &own_before
                    }
                };
                let (keyed_after, _, load2) = if after == &base {
                    &to_base
                } else {
                    own_after = derive(after, false, false);
                    &own_after
                };
                let ((m1, i1, r1), (m2, i2, r2)) = (before, after);
                let sets = sets.as_ref().unwrap();
                let d = Diff { manifest: Changes::of(m1, m2), inputs: Changes::of(i1, i2), load: load1 != load2 };
                let every = rest(m1, *r1) != rest(m2, *r2);
                let moved = sets.graph.moved(&d, &[]);
                let (mut checked, mut imprecise) = (0usize, 0usize);
                for (id, k) in keys {
                    // (A key unknown after: changed too, as the plan's diff has it; a target no
                    // longer listed: none to compare.)
                    let (Some(k), Some(a)) = (k, keyed_after.get(id)) else { continue };
                    let (same, mv) = (a.as_ref() == Some(k), every || moved[sets.keys[id].1 as usize]);
                    assert!(
                        same || mv,
                        "{} {} {}: {what} changed its key, not what it read: {k} became {a:?}",
                        f.name,
                        id.0,
                        id.1,
                    );
                    checked += 1;
                    imprecise += usize::from(same && mv);
                }
                (checked, imprecise)
            })
            .into_iter()
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
            checked += counts.0;
            imprecise += counts.1;
            by_fixture.push(format!("{} {}", f.name, counts.0));
        }
        eprintln!(
            "{checked} keys over the changes ({}), {imprecise} moved though they came out the same",
            by_fixture.join(", ")
        );
        assert!(checked > least, "{checked}");
    }

    /// docs/incremental-planning.md §6 (task #880 step 4): a plan made incrementally after a change
    /// (a shadow plan's memo, `KeyMemo::after`, holding the keys of the shadow plan before that the
    /// diff doesn't move) is the full plan of the changed state, key by key and `Planned` whole: in
    /// fixture `f`, each manifest entry (of a sample but before a publish, `Fixture::entries`) changed, removed and added alone, each input changed, and
    /// the reaches gone with their entry the same. Each plan on terrain of its own (no memo of
    /// another's found: the incremental plan works out the terrain's targets from its keys); or
    /// `as_on_the_lead`, the incremental plan after the full one on the same terrain (the warm
    /// passes' memos and the terrain's targets found: the terrain's and slope's keys they serve
    /// aren't derived, so not compared). Of the cases `part` takes: how many, and how many keys the
    /// incremental plans kept in all.
    fn incremental_is_full(f: &Fixture, as_on_the_lead: bool, part: Part) -> (usize, usize) {
        use buildstore::reads::{Changes, Diff};
        type State = (BTreeMap<String, String>, BTreeMap<String, String>, bool);
        let c = &f.c;
        let each = c.by_region();
        let reached = f.reach.is_some();
        let reaches = |on: bool| f.reach.as_ref().filter(|_| on);
        let rest = |(m, _, on): &State| {
            context_rest(c, "d", reaches(*on).map(|_| m.get(&roads::reach::logical("d")).map_or("", String::as_str)))
        };
        let (on_map, served) = (BTreeMap::new(), BTreeMap::new());
        let publish = Publish {
            each: &each,
            on_map: &on_map,
            served: &served,
            since_catalogue: None,
            held_for: None,
            held: false,
            way: Default::default(),
        };
        let plan = |memo: &KeyMemo, (m, i, on): &State, tiles: &TerrainTiles| {
            super::plan_with(memo, c, "d", m, &Keys::default(), i, reaches(*on), tiles, publish)
        };
        // (A shadow plan of `s` going on from `kept`: its result and keys, what they read, and how
        // many it kept.)
        let shadow = |kept: Option<(ReadSets, &State)>, s: &State, tiles: &TerrainTiles| {
            let (d, every, kept) = match kept {
                Some((sets, before)) => {
                    let d = Diff {
                        manifest: Changes::of(&before.0, &s.0),
                        inputs: Changes::of(&before.1, &s.1),
                        load: (f.tiles)(&before.0).load_state() != tiles.load_state(),
                    };
                    (d, rest(before) != rest(s), Some(sets))
                }
                None => (Diff::default(), false, None),
            };
            let (memo, _) = KeyMemo::after(kept, &d, every);
            let p = plan(&memo, s, tiles);
            let mut kept = 0;
            memo.each(|_, _, was_kept| kept += usize::from(was_kept));
            (p, memo.keys(), memo.read_sets().unwrap(), kept)
        };
        let full = |s: &State, tiles: &TerrainTiles| {
            let memo = KeyMemo::default();
            let p = plan(&memo, s, tiles);
            (p, memo.keys())
        };
        let base: State = (f.m.clone(), f.inputs.clone(), reached);
        let (_, _, base_sets, _) = shadow(None, &base, &(f.tiles)(&base.0));
        let base_full = full(&base, &(f.tiles)(&base.0));
        // (A change: what, the state before and after; whether `after` is the build without an
        // entry, whose first shadow plan derives every key as a full plan does and is taken for
        // its full plan, and is the state before its entry's adding.)
        let mut cases: Vec<(String, State, State, bool)> = Vec::new();
        for (l, m, i) in f.one_changed() {
            cases.push((l, base.clone(), (m, i, reached), false));
        }
        for l in f.entries() {
            let mut less = f.m.clone();
            less.remove(l);
            cases.push((format!("{l} removed, then added"), base.clone(), (less, f.inputs.clone(), reached), true));
        }
        if reached {
            cases.push(("the reaches gone".into(), base.clone(), (f.m.clone(), f.inputs.clone(), false), false));
        }
        let mut cases = part.take(cases);
        // (An entry removed and added back first: its three plans, or five on the lead, a change's two.)
        cases.sort_by_key(|c| !c.3);
        let kept: usize = on_case_threads(&cases, |(what, before, after, less)| {
            let base = &base;
            let mut kept = 0;
            // (Each change, and for an entry removed its adding back after.)
            let less_first = less.then(|| shadow(None, after, &(f.tiles)(&after.0)));
            let mut steps = vec![(before, after, base_sets.clone())];
            if let Some((_, _, sets, _)) = &less_first {
                steps.push((after, base, sets.clone()));
            }
            for (before, after, sets) in steps {
                let ((ours, our_keys, _, held), (theirs, their_keys)) = if as_on_the_lead {
                    let tiles = (f.tiles)(&after.0);
                    let theirs = full(after, &tiles);
                    (shadow(Some((sets, before)), after, &tiles), theirs)
                } else {
                    let theirs = match &less_first {
                        _ if after == base => base_full.clone(),
                        Some((p, keys, _, _)) => (p.clone(), keys.clone()),
                        None => full(after, &(f.tiles)(&after.0)),
                    };
                    (shadow(Some((sets, before)), after, &(f.tiles)(&after.0)), theirs)
                };
                for (id, k) in &their_keys {
                    let ok = match our_keys.get(id) {
                        Some(ours) => ours == k,
                        None => as_on_the_lead,
                    };
                    assert!(
                        ok,
                        "{} {} {}: {what}: the incremental plan's key {:?} isn't the full plan's {k:?}",
                        f.name,
                        id.0,
                        id.1,
                        our_keys.get(id)
                    );
                }
                if ours != theirs {
                    let (a, b) = (format!("{ours:#?}"), format!("{theirs:#?}"));
                    let at = a.lines().zip(b.lines()).position(|(x, y)| x != y);
                    let line = |s: &str| at.and_then(|i| s.lines().nth(i)).unwrap_or("").to_string();
                    panic!(
                        "{}: {what}: the incremental plan isn't the full plan, from {:?} against {:?}",
                        f.name,
                        line(&a),
                        line(&b)
                    );
                }
                kept += held;
            }
            kept
        })
        .into_iter()
        .sum();
        (cases.len(), kept)
    }

    /// `incremental_is_full` in the fixtures named `names` (`as_on_the_lead` or not), of the cases
    /// `part` takes: at least `least` keys kept in all (a tenth of it of a sample of the entries,
    /// `Fixture::entries`; its share of it of a part), so the plans were made incrementally.
    fn incremental_is_full_in(names: &[&str], as_on_the_lead: bool, part: Part, least: usize) {
        let least = if every_entry() { least } else { least / 10 } / part.of;
        let all = if names == ["held"] { vec![held_fixture()] } else { fixtures() };
        let mut kept = 0;
        for f in all.iter().filter(|f| names.contains(&f.name)) {
            let t = std::time::Instant::now();
            let (n, k) = incremental_is_full(f, as_on_the_lead, part);
            eprintln!("{}: {n} changes, {k} keys kept, in {:.1} s", f.name, t.elapsed().as_secs_f64());
            kept += k;
        }
        assert!(kept >= least, "{kept} keys kept: the plans were made incrementally");
    }

    /// `incremental_is_full`, a test per fixture or two, each in parts (`Part`, #1560: a fixture's
    /// 140-150 changes with every entry are 120-140 s of plans on one thread, 11-17 s of a test
    /// alone on the M4's cores; a part of two, 6-8 s, of three on the lead).
    #[test]
    fn an_incremental_plan_is_the_full_plan_1_of_2() {
        incremental_is_full_in(&["deep"], false, Part { k: 0, of: 2 }, 10_000);
    }

    #[test]
    fn an_incremental_plan_is_the_full_plan_2_of_2() {
        incremental_is_full_in(&["deep"], false, Part { k: 1, of: 2 }, 10_000);
    }

    #[test]
    fn an_incremental_plan_is_the_full_plan_built_1_of_2() {
        incremental_is_full_in(&["built", "pole"], false, Part { k: 0, of: 2 }, 5_000);
    }

    #[test]
    fn an_incremental_plan_is_the_full_plan_built_2_of_2() {
        incremental_is_full_in(&["built", "pole"], false, Part { k: 1, of: 2 }, 5_000);
    }

    #[test]
    fn an_incremental_plan_is_the_full_plan_on_water_1_of_2() {
        incremental_is_full_in(&["water", "pyramids", "depth"], false, Part { k: 0, of: 2 }, 5_000);
    }

    #[test]
    fn an_incremental_plan_is_the_full_plan_on_water_2_of_2() {
        incremental_is_full_in(&["water", "pyramids", "depth"], false, Part { k: 1, of: 2 }, 5_000);
    }

    /// In the build holding its declarations and coverage records as a load does
    /// (`held_fixture`): each plan on terrain of its own, then as on the lead.
    #[test]
    fn an_incremental_plan_on_held_terrain_is_the_full_plan_1_of_2() {
        incremental_is_full_in(&["held"], false, Part { k: 0, of: 2 }, 5_000);
    }

    #[test]
    fn an_incremental_plan_on_held_terrain_is_the_full_plan_2_of_2() {
        incremental_is_full_in(&["held"], false, Part { k: 1, of: 2 }, 5_000);
    }

    #[test]
    fn an_incremental_plan_on_the_lead_is_the_full_plan_1_of_3() {
        incremental_is_full_in(&["held"], true, Part { k: 0, of: 3 }, 5_000);
    }

    #[test]
    fn an_incremental_plan_on_the_lead_is_the_full_plan_2_of_3() {
        incremental_is_full_in(&["held"], true, Part { k: 1, of: 3 }, 5_000);
    }

    #[test]
    fn an_incremental_plan_on_the_lead_is_the_full_plan_3_of_3() {
        incremental_is_full_in(&["held"], true, Part { k: 2, of: 3 }, 5_000);
    }

    /// Keys kept twice (task #1077 review): shadow plans chained over two changes in a row, each
    /// going on from the one before's memo (`KeyMemo::after` of its `read_sets`), are the full
    /// plans, key by key and whole; the second keeps more keys than the first derived, so some
    /// were kept through both.
    #[test]
    fn keys_kept_twice_are_the_full_plans() {
        use buildstore::reads::{Changes, Diff};
        let f = fixtures().into_iter().find(|f| f.name == "built").unwrap();
        let each = f.c.by_region();
        let (on_map, served) = (BTreeMap::new(), BTreeMap::new());
        let publish = Publish {
            each: &each,
            on_map: &on_map,
            served: &served,
            since_catalogue: None,
            held_for: None,
            held: false,
            way: Default::default(),
        };
        let plan = |memo: &KeyMemo, m: &BTreeMap<String, String>| {
            super::plan_with(memo, &f.c, "d", m, &Keys::default(), &f.inputs, f.reach.as_ref(), &(f.tiles)(m), publish)
        };
        let reach = roads::reach::logical("d");
        let names: Vec<&String> = f.m.keys().filter(|l| **l != reach).collect();
        let changed = |m: &BTreeMap<String, String>, l: &String| {
            let mut m = m.clone();
            m.insert(l.clone(), format!("{}~", m[l]));
            m
        };
        let m1 = changed(&f.m, names[0]);
        let m2 = changed(&m1, names[names.len() / 2]);
        let memo = KeyMemo::after(None, &Diff::default(), false).0;
        plan(&memo, &f.m);
        let (mut sets, mut was) = (memo.read_sets().unwrap(), &f.m);
        let mut counts = Vec::new();
        for m in [&m1, &m2] {
            let d = Diff {
                manifest: Changes::of(was, m),
                inputs: Changes::default(),
                load: (f.tiles)(was).load_state() != (f.tiles)(m).load_state(),
            };
            let memo = KeyMemo::after(Some(sets), &d, false).0;
            let ours = plan(&memo, m);
            let full = KeyMemo::default();
            assert!(ours == plan(&full, m), "the plan after {} changes isn't the full plan", counts.len() + 1);
            let mine = memo.keys();
            for (id, k) in full.keys() {
                assert_eq!(mine.get(&id), Some(&k), "{} {}", id.0, id.1);
            }
            let (mut kept, mut derived) = (0, 0);
            memo.each(|_, _, was_kept| if was_kept { kept += 1 } else { derived += 1 });
            counts.push((kept, derived));
            (sets, was) = (memo.read_sets().unwrap(), m);
        }
        assert!(counts[0].0 > 0 && counts[1].0 > counts[0].1, "kept and derived: {counts:?}");
    }

    /// A coverage changed in a shape's country alone (which the 3D buildings' keys read, its
    /// version not) changes what every key reads besides its entries (`context_rest`: a shadow
    /// plan keeps none) and a memo's context (`KeyCtx::stamp`: its keys not served), task #1077.
    #[test]
    fn a_country_change_keeps_no_key() {
        let c = cov();
        let mut c2 = c.clone();
        c2.shapes[0].country = format!("{}~", c2.shapes[0].country);
        assert_eq!(c.version(), c2.version(), "the country isn't in the version");
        assert_ne!(context_rest(&c, "d", None), context_rest(&c2, "d", None));
        let (m, tiles) = (BTreeMap::new(), TerrainTiles::default());
        let stamp = |c: &Coverage| KeyCtx::new(c, "d", &m, &m, None, &tiles).stamp();
        assert_ne!(stamp(&c), stamp(&c2));
        // (A source alike; the coverage the same, the same.)
        let mut c3 = c.clone();
        c3.shapes[0].source = format!("{}~", c3.shapes[0].source);
        assert_ne!(context_rest(&c, "d", None), context_rest(&c3, "d", None));
        assert_ne!(stamp(&c), stamp(&c3));
        assert_eq!(context_rest(&c, "d", None), context_rest(&c.clone(), "d", None));
    }

    /// The declared elevation datasets are held by the geoid sources too, which converted their
    /// heights (`TerrainTiles::load_elevation`): reading them reads the accepted sources, so a key
    /// naming a converted dataset moves when only the sources' entry changes (task #1076 review).
    #[test]
    fn the_elevation_datasets_are_read_with_their_geoid_sources() {
        use buildstore::reads::{Changes, Diff, Reads, Recorder};
        let su = inputs::inputs::logical(inputs::inputs::sources::UNIT);
        let mut m = BTreeMap::new();
        elevation_inputs(&mut m);
        m.insert(su.clone(), "sources/inputs/sources/@index.7d7d7d7d7d7d7d7d.json".into());
        let mut tiles = TerrainTiles::new(None);
        tiles.hold_geoid(&m[&su], Vec::new());
        let (mut a, cover) = dataset("world", "w1", None);
        a.convert = Some(inputs::dem::geoid::Conversion { hops: Vec::new(), digest: "g1".into() });
        tiles.hold_elevation(&m[&inputs::inputs::logical(inputs::inputs::elevation::UNIT)], vec![(a, cover)]);
        let rec = Recorder::default();
        rec.begin();
        let line = tiles.terrain_datasets(Reads::plain(&m).recording(&rec), [-22.0, 64.0, -21.0, 65.0]);
        assert!(line.is_some_and(|l| l.contains("g1")), "the conversion named");
        let n = rec.end() as usize;
        let mut m2 = m.clone();
        m2.insert(su.clone(), "sources/inputs/sources/@index.7e7e7e7e7e7e7e7e.json".into());
        let d = Diff { manifest: Changes::of(&m, &m2), ..Default::default() };
        assert!(rec.renumbered().0.moved(&d, &[])[n], "a change of the sources alone moves it");
    }

    /// Task #668: the polar caps' points (`polar-points`) are a step of their own, keyed by the
    /// filtered planet alone, and they change no other target's key: in every fixture build, every
    /// other step's targets and key lines are the same with the points' files made (each pole's
    /// `global/polar/<n|s>` in the manifest) as without, and its own two targets are keyed. (The
    /// steps' rows, each other step's versions and reads, are the table's as before: only the
    /// labels' version moved, by #668's own change to the labels: `LABELS_V`.)
    #[test]
    fn the_polar_points_change_no_other_key() {
        let others: Vec<&str> = derived_steps().into_iter().filter(|s| *s != "polar-points").collect();
        assert!(others.len() > 40, "{others:?}");
        let mut keyed = 0;
        for f in fixtures() {
            let mut with = f.m.clone();
            for p in landmarks::polar::POLES {
                let l = p.points_logical();
                with.insert(l.clone(), format!("{l}.7f7f7f7f7f7f7f7f.json"));
            }
            assert_eq!(f.keys(&others, &with, &f.inputs), f.keys(&others, &f.m, &f.inputs), "{}", f.name);
            let own = &f.keys(&["polar-points"], &with, &f.inputs)["polar-points"];
            if own.is_empty() {
                continue;
            }
            assert_eq!(own.keys().collect::<Vec<_>>(), ["n", "s"], "{}", f.name);
            for (t, lines) in own {
                let lines = lines.as_ref().unwrap();
                assert!(lines.iter().any(|l| l.contains("sources/osm/d/filtered=")), "{} {t}: {lines:#?}", f.name);
                assert!(!lines.iter().any(|l| l.contains("global/polar/")), "{} {t}: not its own output", f.name);
            }
            keyed += 1;
        }
        assert!(keyed > 0, "a fixture keys the points");
    }

    /// Tree cover's "none" targets are drops, as terrain's and slope's are (task #849): a z6 tile
    /// and a z3 tile the coverage has left, with tree packs still named, are offered first under
    /// their "none" keys, byte for byte as before (the trees' own key form, "|"-joined), and listed
    /// in the plan's drops; every key offered is still steps::key's.
    #[test]
    fn tree_covers_left_packs_are_drops() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for l in ["layers/trees-cover/hi/6-40-20", "layers/trees-cover/lo/3-5-2"] {
            m.insert(l.into(), format!("{l}.2222222222222222.pack"));
        }
        let (inputs, tiles) = (spaced(&BTreeMap::new()), tiles_for(&m));
        let p = super::plan(
            &c,
            "d",
            &m,
            &Keys::default(),
            &inputs,
            None,
            &tiles,
            Publish {
                each: &c.by_region(),
                on_map: &BTreeMap::new(),
                served: &BTreeMap::new(),
                since_catalogue: None,
                held_for: None,
                held: false,
                way: Default::default(),
            },
        );
        let none = |s: &str, t: &str| (t.to_string(), crate::agent::steps::none_key(s, t).unwrap());
        let (piece, lo) = (none("trees", "6/40/20"), none("trees-lo", "3/5/2"));
        let offered =
            |s: &str| p.work.iter().filter(|w| w.step == s).flat_map(|w| w.targets.clone()).collect::<Vec<_>>();
        assert!(offered("trees").contains(&piece), "{:?}", offered("trees"));
        assert!(offered("trees-lo").contains(&lo), "{:?}", offered("trees-lo"));
        assert!(is_none_key("trees", &piece.0, &piece.1) && is_none_key("trees-lo", &lo.0, &lo.1));
        for d in [("trees", "6/40/20"), ("trees-lo", "3/5/2")] {
            assert!(p.drops.contains(&(d.0.to_string(), d.1.to_string())), "{d:?} in {:?}", p.drops);
        }
        let x = KeyCtx::new(&c, "d", &m, &inputs, None, &tiles);
        let seen = keys_are_derived(&p, &x);
        assert!(seen.contains("trees") && seen.contains("trees-lo"), "{seen:?}");
    }

    /// `keys_are_derived` of a chain's work `w` on `m` (no reach, no inputs but `inputs`).
    fn chain_keys_derived(
        c: &Coverage,
        m: &BTreeMap<String, String>,
        inputs: &BTreeMap<String, String>,
        tiles: &TerrainTiles,
        w: &[Work],
    ) {
        let x = KeyCtx::new(c, "d", m, inputs, None, tiles);
        let seen = keys_are_derived(&Planned { work: w.to_vec(), ..Default::default() }, &x);
        assert_eq!(seen.len(), w.iter().map(|w| &w.step).collect::<BTreeSet<_>>().len(), "{seen:?}");
    }

    thread_local! {
        /// The steps `run_all`'s plans had their keys checked for (`keys_are_derived`).
        static KEYS_SEEN: std::cell::RefCell<BTreeSet<String>> = Default::default();
    }

    /// The plans run to the end from `m` and `done`, each plan's first work done (its targets, in
    /// order), each plan's waits its reads (`waits_are_reads`) and its offered keys derived
    /// (`keys_are_derived`, into `KEYS_SEEN`).
    fn run_all(c: &Coverage, reach: &Reaches, m: &mut BTreeMap<String, String>, done: &mut Keys) -> Vec<String> {
        run_plans(c, reach, m, done, true)
    }

    /// `run_all`, its plans checked or not (`check`): a fixture's build (`fixtures`) only wants
    /// where they end, and the checks were half of its 2.5-3 s (#1560), which every test of the
    /// fixtures paid before its own work; the tests of the plans' runs (`run_all`'s users) check them.
    fn run_plans(
        c: &Coverage,
        reach: &Reaches,
        m: &mut BTreeMap<String, String>,
        done: &mut Keys,
        check: bool,
    ) -> Vec<String> {
        let mut ran = Vec::new();
        for _ in 0..60 {
            let p = super::plan(
                c,
                "d",
                m,
                done,
                &spaced(&BTreeMap::new()),
                Some(reach),
                &tiles_for(m),
                Publish {
                    each: &c.by_region(),
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            );
            if check {
                waits_are_reads(&p);
                let (inputs, tiles) = (spaced(&BTreeMap::new()), tiles_for(m));
                let x = KeyCtx::new(c, "d", m, &inputs, Some(reach), &tiles);
                let seen = keys_are_derived(&p, &x);
                KEYS_SEEN.with(|s| s.borrow_mut().extend(seen));
            }
            let Some(w) = p.work.into_iter().next() else { return ran };
            ran.extend(w.targets.iter().map(|t| format!("{} {}", w.step, t.0)));
            match w.step.as_str() {
                "heritage-sites" => heritage_done(m, done, "d", &w),
                s if s.starts_with("terrain") || s.starts_with("slope") => terrain_did(m, done, &w),
                "pois" => {
                    did(m, done, &w);
                    for (t, _) in &w.targets {
                        let u = TileId::parse(t).unwrap();
                        m.insert(
                            format!("work/pois/{}", u.dash()),
                            format!("work/pois/{}.5151515151515151.json", u.dash()),
                        );
                    }
                }
                _ => did(m, done, &w),
            }
        }
        panic!("the plan never ran out: {ran:?}");
    }

    /// A terrain and slope hi pack the coverage has left within a z6 tile's 30 km (6/29/16, beside
    /// Reykjavik's 6/28/16), and the lo packs of a z3 tile it has left (3/4/2): their "none" z6 tiles
    /// and assemblies first, the z6 tile and its peaks waiting for them, then built again once each,
    /// and the roots made again once; nothing after.
    #[test]
    fn a_units_terrain_dropped_where_the_coverage_has_left_rebuilds_it_once() {
        let c = cov();
        let mut reach = Reaches { fmt: 1, date: "d".into(), ..Default::default() };
        reach.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-22.0, 64.0, -21.7, 64.16)), long: vec![] },
        );
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        // (The pass's route ends and summits: the candidates and their peaks run.)
        for l in ["work/trailends/d", "work/summits/d"] {
            m.insert(l.into(), format!("{l}.6161616161616161.bin"));
        }
        let mut done = Keys::default();
        let first = run_all(&c, &reach, &mut m, &mut done);
        assert!(
            first.contains(&"unit 6/28/16".to_string()) && first.contains(&"peaks 6/28/16".to_string()),
            "{first:?}"
        );
        assert!(!coverage_tiles(&c).into_values().flatten().any(|t| t == (29, 16)));
        // The stale packs, as an earlier, larger coverage left them, the z6 tile and its peaks built
        // reading them (recorded under the keys that name them).
        for l in
            ["layers/terrain/hi/6-29-16", "layers/slope/hi/6-29-16", "layers/terrain/lo/3-4-2", "layers/slope/lo/3-4-2"]
        {
            m.insert(l.into(), format!("{l}.2222222222222222.pack"));
        }
        for layer in ["terrain", "slope"] {
            done.record(
                &format!("{layer}-root"),
                &[(
                    format!("{layer}-root"),
                    root_key(
                        layer,
                        &crate::agent::build::KeyCtx::new(
                            &buildstore::coverage::Coverage::default(),
                            "d",
                            &m,
                            &std::collections::BTreeMap::new(),
                            None,
                            &crate::agent::tiles::TerrainTiles::default(),
                        ),
                    )
                    .unwrap(),
                )],
            );
        }
        let (uk, pk) = (
            ukeys(&c, "d", &m, Some(&reach)),
            peaks_keys(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            )),
        );
        assert!(uk[0].1 != done.unit["6/28/16"] && pk[0].1 != done.peaks["6/28/16"], "their keys see the packs");
        done.record("unit", &[("6/28/16".to_string(), uk[0].1.clone())]);
        done.record("peaks", &[("6/28/16".to_string(), pk[0].1.clone())]);
        let w = super::plan(
            &c,
            "d",
            &m,
            &done,
            &spaced(&BTreeMap::new()),
            Some(&reach),
            &tiles_for(&m),
            Publish {
                each: &c.by_region(),
                on_map: &BTreeMap::new(),
                served: &BTreeMap::new(),
                since_catalogue: None,
                held_for: None,
                held: false,
                way: Default::default(),
            },
        )
        .work;
        let steps: Vec<String> =
            w.iter().flat_map(|w| w.targets.iter().map(|t| format!("{} {}", w.step, t.0))).collect();
        assert!(
            steps.contains(&"terrain-hi 6/29/16".to_string()) && steps.contains(&"slope-hi 6/29/16".to_string()),
            "{steps:?}"
        );
        assert!(
            !steps.iter().any(|s| s.starts_with("unit ") || s.starts_with("peaks ")),
            "they wait for the terrain: {steps:?}"
        );
        let then = run_all(&c, &reach, &mut m, &mut done);
        let n = |s: &str| then.iter().filter(|t| *t == s).count();
        assert_eq!(
            (n("terrain-hi 6/29/16"), n("slope-hi 6/29/16"), n("unit 6/28/16"), n("peaks 6/28/16")),
            (1, 1, 1, 1),
            "{then:?}"
        );
        assert_eq!(
            (n("terrain-lo 3/4/2"), n("slope-lo 3/4/2"), n("terrain-root terrain-root"), n("slope-root slope-root")),
            (1, 1, 1, 1),
            "{then:?}"
        );
        let at = |s: &str| then.iter().position(|t| t == s).unwrap();
        assert!(
            at("terrain-hi 6/29/16") < at("unit 6/28/16") && at("terrain-hi 6/29/16") < at("peaks 6/28/16"),
            "{then:?}"
        );
        assert!(!m.keys().any(|l| l.ends_with("6-29-16") || l.ends_with("3-4-2")), "{m:?}");
        assert!(run_all(&c, &reach, &mut m, &mut done).is_empty());
    }

    /// A root isn't made while what makes the lo packs it reads is left (an assembly to run, or run
    /// and waiting to be merged: its record not yet there), only once after it.
    #[test]
    fn the_roots_wait_for_their_lo_packs() {
        let c = cov();
        let mut reach = Reaches { fmt: 1, date: "d".into(), ..Default::default() };
        reach.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-22.0, 64.0, -21.7, 64.16)), long: vec![] },
        );
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        let mut done = Keys::default();
        run_all(&c, &reach, &mut m, &mut done);
        let plan = |m: &BTreeMap<String, String>, done: &Keys| -> Vec<Work> {
            super::plan(
                &c,
                "d",
                m,
                done,
                &BTreeMap::new(),
                Some(&reach),
                &tiles_for(m),
                Publish {
                    each: &c.by_region(),
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            )
            .work
        };
        assert!(plan(&m, &done).is_empty());
        // An assembly made again (its version bumped, say): its new lo pack written, its job not
        // yet merged (its record the older key), so its root's key is stale.
        for (step, layer, roots) in [
            ("slope-lo", "slope", vec!["slope-root slope-root"]),
            ("terrain-lo", "terrain", vec!["terrain-root terrain-root", "slope-root slope-root"]),
        ] {
            let mut d2 = done.clone();
            let map = if step == "slope-lo" { &mut d2.slope_lo } else { &mut d2.terrain_lo };
            map.insert("3/3/2".into(), "an older key".into());
            let mut m2 = m.clone();
            let l = format!("layers/{layer}/lo/3-3-2");
            m2.insert(l.clone(), format!("{l}.7777777777777777.pack"));
            let w = plan(&m2, &d2);
            let steps: Vec<&str> = w.iter().map(|w| w.step.as_str()).collect();
            assert!(steps.contains(&step) && !steps.iter().any(|s| s.ends_with("-root")), "{step}: {steps:?}");
            // Merged: the roots its lo pack feeds, once each.
            let w = w.into_iter().find(|w| w.step == step).unwrap();
            d2.record(&w.step, &w.targets);
            let after = run_all(&c, &reach, &mut m2, &mut d2);
            let made: Vec<&str> = after.iter().map(String::as_str).filter(|s| s.ends_with("-root")).collect();
            assert_eq!(made, roots, "{step}: {after:?}");
        }
    }

    /// The coverage leaving a z6 tile, coming back, and leaving again: a z6 tile, then a "none"
    /// z6 tile, then a z6 tile, then "none" again, each run once, its records never taken for another's.
    #[test]
    fn a_z6_tile_the_coverage_leaves_and_comes_back_to() {
        let d = tempfile::tempdir().unwrap();
        let small = cov();
        let big = Coverage::fixture(
            &[Recipe {
                id: "r".into(),
                name: "R".into(),
                outline: vec!["place:-21.9,64.13,20".into(), "place:47.8,54.2,5".into()],
            }],
            None,
            d.path(),
        )
        .unwrap();
        assert!(coverage_tiles(&big).into_values().flatten().any(|t| t == (40, 20)));
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        let step = |c: &Coverage, m: &mut BTreeMap<String, String>, done: &mut Keys| -> Vec<String> {
            let mut ran = Vec::new();
            for _ in 0..10 {
                let tw = terrain_work(
                    &terrain_slope_targets(&crate::agent::build::KeyCtx::new(
                        c,
                        "d",
                        m,
                        &std::collections::BTreeMap::new(),
                        None,
                        &tiles_for(m),
                    )),
                    &crate::agent::build::KeyCtx::new(
                        &buildstore::coverage::Coverage::default(),
                        "d",
                        m,
                        &std::collections::BTreeMap::new(),
                        None,
                        &crate::agent::tiles::TerrainTiles::default(),
                    ),
                    done,
                );
                let works = [
                    ("terrain-hi", tw.terrain),
                    ("terrain-lo", tw.terrain_lo),
                    ("terrain-root", tw.terrain_root),
                    ("slope-hi", tw.slope),
                    ("slope-lo", tw.slope_lo),
                ];
                let Some((s, ts)) = works.into_iter().find(|(_, t)| !t.is_empty()) else { return ran };
                ran.extend(
                    ts.iter().filter(|t| t.0.ends_with("40/20") || t.0 == "3/5/2").map(|t| format!("{s} {}", t.0)),
                );
                terrain_did(m, done, &Work { step: s.into(), targets: ts });
            }
            panic!("never done: {ran:?}");
        };
        assert_eq!(
            step(&big, &mut m, &mut done),
            ["terrain-hi 6/40/20", "terrain-lo 3/5/2", "slope-hi 6/40/20", "slope-lo 3/5/2"]
        );
        assert!(m.contains_key("layers/terrain/hi/6-40-20") && m.contains_key("layers/terrain/lo/3-5-2"));
        assert_eq!(
            step(&small, &mut m, &mut done),
            ["terrain-hi 6/40/20", "terrain-lo 3/5/2", "slope-hi 6/40/20", "slope-lo 3/5/2"],
            "none"
        );
        assert!(!m.keys().any(|l| l.ends_with("6-40-20") || l.ends_with("3-5-2")), "{m:?}");
        assert_eq!(
            step(&big, &mut m, &mut done),
            ["terrain-hi 6/40/20", "terrain-lo 3/5/2", "slope-hi 6/40/20", "slope-lo 3/5/2"],
            "a piece again"
        );
        assert_eq!(
            step(&small, &mut m, &mut done),
            ["terrain-hi 6/40/20", "terrain-lo 3/5/2", "slope-hi 6/40/20", "slope-lo 3/5/2"],
            "none again"
        );
        assert!(step(&small, &mut m, &mut done).is_empty());
    }

    /// A "none" z6 tile's or assembly's hand-off removes files and writes none: the lead's merge
    /// check (agent::membership::check) and the steps table's write-sets take it.
    #[test]
    fn a_removal_only_hand_off_is_taken() {
        use agentcore::pool::journal::Entry;
        for (step, t, ls) in [
            ("terrain-hi", "6/40/20", vec!["layers/terrain/hi/6-40-20", "work/terrain-mid/6-40-20"]),
            ("slope-hi", "6/40/20", vec!["layers/slope/hi/6-40-20", "work/slope-mid/6-40-20"]),
            ("terrain-lo", "3/5/2", vec!["layers/terrain/lo/3-5-2"]),
            ("slope-lo", "3/5/2", vec!["layers/slope/lo/3-5-2"]),
        ] {
            let mut h = buildstore::handoff::Handoff::default();
            for l in &ls {
                h.changes.insert(l.to_string(), None);
            }
            let k = crate::agent::steps::none_key(step, t).unwrap();
            h.done = Some((step.to_string(), vec![(t.to_string(), k)]));
            let e = Entry {
                member: "m-0000000000000001".into(),
                job: jobrt::jobid::JobId { epoch: 1, n: 1 },
                step: step.into(),
                handoff: h,
                at: 1_791_500_000,
            };
            assert_eq!(
                agentcore::agent::membership::check(
                    crate::agent::theplan::the_plan(),
                    &e,
                    &agentcore::pool::records::Records::default()
                ),
                Ok(()),
                "{step}"
            );
            assert_eq!(crate::agent::steps::outside(&e), None, "{step}");
        }
    }

    /// A terrain z6 tile's key names what its deep levels read (terrain::terrain_deep): a fine dataset
    /// meeting it re-keys it (its run makes them with its terrain), one far from it doesn't.
    #[test]
    fn a_terrain_key_names_its_deep_levels() {
        use terrain::terrain_zoom::{Detail, Set as FineSet};
        let c = cov();
        let m: BTreeMap<String, String> =
            [(inputs::inputs::logical(inputs::inputs::elevation::UNIT), "elevation-index".to_string())].into();
        let with = |sets: Vec<FineSet>| {
            let mut t = TerrainTiles::new(None);
            t.hold_zoom_sets(&m, sets);
            terrain_slope_targets(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &t,
            ))
            .terrain
        };
        let lidar = |cover: Option<Vec<[f64; 4]>>| FineSet {
            id: "lidar".into(),
            line: "lidar k".into(),
            cover: inputs::dem::declared::Cover::of(cover.as_deref()),
            detail: Detail::Pyramid(14),
            cut: None,
            every_zoom: false,
            presence: None,
        };
        let none = with(terrain::terrain_zoom::test_world(12));
        assert!(!none.is_empty() && none.iter().all(|(_, k)| k != UNKNOWN));
        let here = with(vec![lidar(None)]);
        assert!(none.iter().zip(&here).all(|(a, b)| a.0 == b.0 && a.1 != b.1), "re-keyed where it meets");
        let far = vec![lidar(Some(vec![[100.0, -10.0, 101.0, -9.0]])), terrain::terrain_zoom::test_world(12).remove(0)];
        assert_eq!(with(far), none, "not where it doesn't");
    }

    /// The deep levels: a terrain-deep target per z10 tile whose places reach past z12, keyed on what
    /// it reads, never a built tile: it runs from the start; the terrain-hi z6 tile over it waits for
    /// it (task #929, B), slope-deep for it, slope-hi for slope-deep; once no place reaches past
    /// z12, its "none" targets drop the packs.
    #[test]
    fn the_deep_levels_run_from_the_start_and_what_reads_them_waits() {
        use terrain::terrain_zoom::{Detail, Set as FineSet};
        let (c, reach, mut m, mut done) = three();
        let each = c.by_region();
        let lidar = FineSet {
            id: "lidar".into(),
            line: "lidar k".into(),
            cover: inputs::dem::declared::Cover::of(None),
            detail: Detail::Pyramid(14),
            cut: None,
            every_zoom: false,
            presence: None,
        };
        let tiles = |m: &BTreeMap<String, String>, sets: &[FineSet]| {
            let mut t = tiles_for(m);
            t.hold_zoom_sets(m, sets.to_vec());
            t
        };
        let plan = |m: &BTreeMap<String, String>, done: &Keys, sets: &[FineSet]| {
            super::plan(
                &c,
                "d",
                m,
                done,
                &BTreeMap::new(),
                Some(&reach),
                &tiles(m, sets),
                Publish {
                    each: &each,
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            )
        };
        let of = |p: &Planned, step: &str| -> Vec<(String, String)> {
            p.work.iter().filter(|w| w.step == step).flat_map(|w| w.targets.clone()).collect()
        };
        let sets = vec![lidar];
        let world = terrain::terrain_zoom::test_world(12);
        assert_eq!(of(&plan(&m, &done, &world), "unit").len(), 4);
        // The deep targets from the start; a terrain-hi z6 tile over one waits for it (its z12 tiles
        // there its deep mid's means), the others don't (task #929, B).
        let p = plan(&m, &done, &sets);
        let deep = of(&p, "terrain-deep");
        assert!(!deep.is_empty() && deep.iter().all(|(t, _)| t.starts_with("10/")), "{deep:?}");
        let k = terrain::terrain_deep::PACK_Z - 6;
        let under = |t: &str, d: &str| {
            let (a, b) = (TileId::parse(t).unwrap(), TileId::parse(d).unwrap());
            (b.x >> k, b.y >> k) == (a.x, a.y)
        };
        assert!(
            of(&p, "terrain-hi").iter().all(|(t, _)| !deep.iter().any(|(d, _)| under(t, d))),
            "a terrain-hi z6 tile waits for its z10 tiles' terrain-deep"
        );
        terrain_did(&mut m, &mut done, &Work { step: "terrain-deep".into(), targets: deep.clone() });
        assert!(deep.iter().all(|(d, _)| {
            let u = TileId::parse(d).unwrap();
            m.contains_key(&terrain::terrain_deep::mid_logical(u.x, u.y))
        }));
        for step in ["terrain-hi", "terrain-lo", "terrain-root"] {
            loop {
                let w = of(&plan(&m, &done, &sets), step);
                if w.is_empty() {
                    break;
                }
                terrain_did(&mut m, &mut done, &Work { step: step.into(), targets: w });
            }
        }
        assert_eq!(of(&plan(&m, &done, &sets), "terrain-deep"), Vec::new(), "its deep targets as they were");
        let p = plan(&m, &done, &sets);
        assert_eq!(of(&p, "unit").len(), 4);
        let sdeep = of(&p, "slope-deep");
        assert_eq!(sdeep.len(), deep.len());
        let k = terrain::terrain_deep::PACK_Z - 6;
        let under = |t: &str, d: &str| {
            let (a, b) = (TileId::parse(t).unwrap(), TileId::parse(d).unwrap());
            (b.x >> k, b.y >> k) == (a.x, a.y)
        };
        assert!(
            of(&p, "slope-hi").iter().all(|(t, _)| !sdeep.iter().any(|(d, _)| under(t, d))),
            "a slope-hi z6 tile waits for its z10 tiles' slope-deep"
        );
        terrain_did(&mut m, &mut done, &Work { step: "slope-deep".into(), targets: sdeep.clone() });
        assert!(sdeep.iter().all(|(d, _)| {
            let u = TileId::parse(d).unwrap();
            m.contains_key(&terrain::slope_pack::deep_mid_logical(u.x, u.y))
        }));
        let p = plan(&m, &done, &sets);
        assert!(of(&p, "slope-deep").is_empty());
        assert!(of(&p, "slope-hi").iter().any(|(t, _)| sdeep.iter().any(|(d, _)| under(t, d))));
        // The dataset cut to one z10 tile's cell: the deep targets elsewhere are drops, first of the
        // step's work, the forecast's own (`Planned::drops`), no region's.
        let u = TileId::parse(&deep[0].0).unwrap();
        let b = roadcore::geo::tile_box(u.z, u.x, u.y);
        let cell = [b[0].floor(), b[1].floor(), b[0].floor() + 1.0, b[1].floor() + 1.0];
        let cut = vec![FineSet { cover: inputs::dem::declared::Cover::of(Some(&[cell])), ..sets[0].clone() }];
        let p = plan(&m, &done, &cut);
        let mixed = of(&p, "terrain-deep");
        let is_drop = |(t, k): &(String, String)| is_none_key("terrain-deep", t, k);
        let n = mixed.iter().filter(|t| is_drop(t)).count();
        assert!(n > 0 && n < mixed.len(), "{n} of {}", mixed.len());
        assert!(mixed[..n].iter().all(is_drop), "the drops first: {mixed:?}");
        let dropped = |step: &str| p.drops.iter().filter(|d| d.0 == step).map(|d| d.1.clone()).collect::<Vec<_>>();
        assert_eq!(dropped("terrain-deep"), mixed[..n].iter().map(|t| t.0.clone()).collect::<Vec<_>>());
        // (Slope-deep's alike, through the same split: every step's none targets are drops.)
        let sd = of(&p, "slope-deep");
        let m_sd = sd.iter().filter(|(t, k)| is_none_key("slope-deep", t, k)).count();
        assert!(m_sd > 0 && sd[..m_sd].iter().all(|(t, k)| is_none_key("slope-deep", t, k)), "{sd:?}");
        assert_eq!(dropped("slope-deep").len(), m_sd);
        assert!(p.regions.iter().all(|r| r.own_terrain_deep.iter().all(|t| !dropped("terrain-deep").contains(t))));
        assert!(
            p.regions.iter().any(|r| r.terrain_deep.iter().any(|t| dropped("terrain-deep").contains(t))),
            "a region waits on them"
        );
        // No dataset past z12 any more: the deep packs and deep mids go with "none" targets.
        let p = plan(&m, &done, &world);
        let gone = of(&p, "terrain-deep");
        assert_eq!(gone.len(), deep.len());
        assert!(gone.iter().all(|(t, k)| *k == crate::agent::steps::none_key("terrain-deep", t).unwrap()));
        assert!(gone.iter().all(|(t, k)| is_none_key("terrain-deep", t, k)));
        terrain_did(&mut m, &mut done, &Work { step: "terrain-deep".into(), targets: gone });
        assert!(!m.keys().any(|l| terrain::terrain_deep::pack_tile(l).is_some()), "the deep packs dropped");
    }

    /// Task #1087: a deep target found hollow after it ran (an empty run's outputs named) keeps
    /// them while its keys hold (no key moves by the hollow tiles alone); once they move (as a
    /// version bump moves them) each of its two steps is a drop, not a run, first of the work and
    /// waiting on nothing, while its z6 tile's terrain-hi and slope-hi wait for them; dropped, it's
    /// settled as one never run, and the plan comes to rest with nothing more of it. One of its
    /// drops alone done holds back only what reads the other.
    #[test]
    fn a_hollow_deep_target_with_outputs_is_dropped_not_run() {
        // (`hollow_drops` alone: a key held stays, one moved is a drop, one unknown waits; no key
        // moving, no copy.)
        {
            let ts = ["10/1/1", "10/1/2", "10/1/3", "10/1/4"];
            let tt = TerrainTargets {
                deep_hollow_named: ts[..3].iter().map(|t| t.to_string()).collect(),
                terrain_deep: vec![
                    (ts[0].into(), "k0".into()),
                    (ts[1].into(), "k1".into()),
                    (ts[2].into(), UNKNOWN.into()),
                    (ts[3].into(), "k3".into()),
                ],
                slope_deep: vec![
                    (ts[0].into(), Some("s0".into())),
                    (ts[1].into(), Some("s1".into())),
                    (ts[2].into(), None),
                    (ts[3].into(), Some("s3".into())),
                ],
                ..Default::default()
            };
            let mut done = Keys::default();
            for (t, k, s) in [(ts[0], "k0", "s0"), (ts[1], "k1", "s1"), (ts[3], "older", "older")] {
                done.terrain_deep.insert(t.into(), k.into());
                done.slope_deep.insert(t.into(), s.into());
            }
            assert!(matches!(hollow_drops(&tt, &done), std::borrow::Cow::Borrowed(_)), "no key moves");
            done.terrain_deep.insert(ts[1].into(), "older".into());
            done.slope_deep.insert(ts[1].into(), "older".into());
            let h = hollow_drops(&tt, &done);
            let none = |s: &str, t: &str| crate::agent::steps::none_key(s, t).unwrap();
            assert_eq!(
                h.terrain_deep,
                vec![
                    (ts[0].into(), "k0".into()),
                    (ts[1].into(), none("terrain-deep", ts[1])),
                    (ts[2].into(), UNKNOWN.into()),
                    (ts[3].into(), "k3".into()),
                ]
            );
            assert_eq!(
                h.slope_deep,
                vec![
                    (ts[0].into(), Some("s0".into())),
                    (ts[1].into(), Some(none("slope-deep", ts[1]))),
                    (ts[2].into(), None),
                    (ts[3].into(), Some("s3".into())),
                ]
            );
        }
        use terrain::terrain_zoom::{Detail, Presence, Set as FineSet};
        let (c, reach, mut m, mut done) = three();
        let each = c.by_region();
        let lidar = FineSet {
            id: "lidar".into(),
            line: "lidar k".into(),
            cover: inputs::dem::declared::Cover::of(None),
            detail: Detail::Pyramid(14),
            cut: None,
            every_zoom: false,
            presence: None,
        };
        let plan = |m: &BTreeMap<String, String>, done: &Keys, sets: &[FineSet]| {
            let mut t = tiles_for(m);
            t.hold_zoom_sets(m, sets.to_vec());
            super::plan(
                &c,
                "d",
                m,
                done,
                &BTreeMap::new(),
                Some(&reach),
                &t,
                Publish {
                    each: &each,
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            )
        };
        let of = |p: &Planned, step: &str| -> Vec<(String, String)> {
            p.work.iter().filter(|w| w.step == step).flat_map(|w| w.targets.clone()).collect()
        };
        const STEPS: [&str; 7] =
            ["terrain-deep", "terrain-hi", "terrain-lo", "terrain-root", "slope-deep", "slope-hi", "slope-lo"];
        // (Every terrain and slope step run until none has work: the plan at rest.)
        let settle = |m: &mut BTreeMap<String, String>, done: &mut Keys, sets: &[FineSet]| {
            for _ in 0..20 {
                let p = plan(m, done, sets);
                let Some(w) = STEPS.iter().map(|s| (*s, of(&p, s))).find(|(_, w)| !w.is_empty()) else { return };
                terrain_did(m, done, &Work { step: w.0.into(), targets: w.1 });
            }
            panic!("the plan never comes to rest");
        };
        let sets = vec![lidar.clone()];
        settle(&mut m, &mut done, &sets);
        let deep = done.terrain_deep.clone();
        let a = deep.keys().next().unwrap().clone();
        let u = TileId::parse(&a).unwrap();
        let z6 = format!("6/{}/{}", u.x >> 4, u.y >> 4);
        assert!(deep_outputs_named(&m, (u.x, u.y)), "its run's mids");
        // Its fine data measured hollow there: every z10 tile under the z6 tiles has data but `a`.
        let under: Vec<[u32; 2]> = deep
            .keys()
            .map(|t| TileId::parse(t).unwrap())
            .flat_map(|d| {
                let (x6, y6) = (d.x >> 4, d.y >> 4);
                (0..16u32).flat_map(move |i| (0..16u32).map(move |j| [(x6 << 4) + i, (y6 << 4) + j]))
            })
            .collect();
        let hollow = vec![FineSet {
            presence: Some(std::sync::Arc::new(Presence::of(&under).with_hollow(&[[u.x, u.y]]))),
            ..lidar.clone()
        }];
        let p = plan(&m, &done, &hollow);
        for s in STEPS {
            assert_eq!(of(&p, s), Vec::new(), "{s}: no key moves, its outputs kept as they're current");
        }
        // Its keys moved (a version bump): drops, not runs, waiting on nothing, first of the work;
        // its z6 tile's terrain-hi and slope-hi, stale too, wait for them.
        let mut moved = done.clone();
        for r in [&mut moved.terrain_deep, &mut moved.slope_deep] {
            r.insert(a.clone(), "older".into());
        }
        for r in [&mut moved.terrain_hi, &mut moved.slope_hi] {
            r.insert(z6.clone(), "older".into());
        }
        let p = plan(&m, &moved, &hollow);
        let none = |s: &str| (a.clone(), crate::agent::steps::none_key(s, &a).unwrap());
        assert_eq!(of(&p, "terrain-deep"), vec![none("terrain-deep")]);
        assert_eq!(of(&p, "slope-deep"), vec![none("slope-deep")]);
        for s in ["terrain-deep", "slope-deep"] {
            assert!(p.drops.contains(&(s.to_string(), a.clone())), "{s}: {:?}", p.drops);
        }
        for s in ["terrain-hi", "slope-hi"] {
            assert!(!of(&p, s).iter().any(|(t, _)| *t == z6), "{s} {z6} waits for the drops");
        }
        // Its terrain-deep dropped alone (its slope-deep's drop failed or given back: no record, its
        // outputs as they were): terrain-hi reads no mid of it now and runs; slope-hi still waits.
        let mut done = moved;
        terrain_did(&mut m, &mut done, &Work { step: "terrain-deep".into(), targets: vec![none("terrain-deep")] });
        let p = plan(&m, &done, &hollow);
        assert!(of(&p, "terrain-hi").iter().any(|(t, _)| *t == z6), "terrain-hi {z6} runs");
        // (Every other step run until only slope-deep has work.)
        for _ in 0..20 {
            let p = plan(&m, &done, &hollow);
            let Some(w) =
                STEPS.iter().filter(|s| **s != "slope-deep").map(|s| (*s, of(&p, s))).find(|w| !w.1.is_empty())
            else {
                break;
            };
            terrain_did(&mut m, &mut done, &Work { step: w.0.into(), targets: w.1 });
        }
        let p = plan(&m, &done, &hollow);
        // (Its neighbours' slope-deep too: their keys read its terrain-deep's outputs, which went.)
        assert!(of(&p, "slope-deep").contains(&none("slope-deep")), "{:?}", of(&p, "slope-deep"));
        assert!(done.terrain_hi.get(&z6).is_some_and(|k| k != "older"), "terrain-hi {z6} ran");
        assert!(!of(&p, "slope-hi").iter().any(|(t, _)| *t == z6), "slope-hi {z6} waits for its drop");
        assert_eq!(done.slope_hi.get(&z6).map(String::as_str), Some("older"));
        // Dropped: nothing of it named, settled as one never run ("with no data, not run"); what
        // reads it run once (its mids read as none now), then at rest with no more of it.
        terrain_did(&mut m, &mut done, &Work { step: "slope-deep".into(), targets: vec![none("slope-deep")] });
        assert!(!deep_outputs_named(&m, (u.x, u.y)), "its outputs dropped");
        let p = plan(&m, &done, &hollow);
        let item = |s: &str| p.checklist.0.iter().find(|i| i.step == s).cloned().unwrap();
        assert_eq!((item("terrain-deep").nodata, item("slope-deep").nodata), (1, 1));
        assert_eq!(item("terrain-deep").left, Some(0));
        settle(&mut m, &mut done, &hollow);
        let p = plan(&m, &done, &hollow);
        assert!(STEPS.iter().all(|s| of(&p, s).is_empty()));
        assert!(!deep_outputs_named(&m, (u.x, u.y)), "never made again");
    }

    /// The steps renamed by task #639 (`terrain` → `terrain-hi`, `slope` → `slope-hi`): records an
    /// older app wrote under the old names count as the new steps', so nothing is built again for
    /// the name alone.
    #[test]
    fn records_under_the_old_step_names_count() {
        let old = r#"{"terrain": {"6/1/2": "a"}, "slope": {"6/1/2": "b"}, "terrain_lo": {"3/0/0": "c"}}"#;
        let mut k: Keys = serde_json::from_str(old).unwrap();
        assert_eq!(
            (k.recorded("terrain-hi", "6/1/2"), k.recorded("slope-hi", "6/1/2"), k.recorded("terrain-lo", "3/0/0")),
            (Some("a"), Some("b"), Some("c"))
        );
        // (A hand-off of an older app's job, recorded under its step's old name.)
        k.record("terrain", &[("6/1/3".into(), "d".into())]);
        assert_eq!((k.recorded("terrain-hi", "6/1/3"), k.recorded("terrain", "6/1/3")), (Some("d"), Some("d")));
        let saved = serde_json::to_value(&k).unwrap();
        assert!(saved.get("terrain_hi").is_some() && saved.get("terrain").is_none());
        assert_eq!(serde_json::from_value::<Keys>(saved).unwrap(), k);
        assert_eq!(crate::agent::steps::current("slope"), "slope-hi");
        assert!(crate::agent::steps::row("terrain").is_some_and(|r| r.name == "terrain-hi"));
    }

    /// Task #832: a terrain z6 tile is keyed on what its run reads of the coverage, the tiles it
    /// makes (`Deep::piece`), not the rings near it: an islet added or dropped where it changes no
    /// tile near the coverage leaves every terrain key as it was, though the coverage's fingerprint
    /// there moves; one that brings tiles near the coverage changes the keys of its z6 tile.
    #[test]
    fn an_islet_that_changes_no_tile_changes_no_terrain_key() {
        let d = tempfile::tempdir().unwrap();
        let of = |extra: &[&str]| {
            let mut outline = vec!["place:-21.9,64.13,20".to_string()];
            outline.extend(extra.iter().map(|s| s.to_string()));
            Coverage::fixture(&[Recipe { id: "r".into(), name: "R".into(), outline }], None, d.path()).unwrap()
        };
        let (plain, near, far) = (of(&[]), of(&["place:-21.95,64.15,0.05"]), of(&["place:-20.2,64.4,0.05"]));
        let keys = |c: &Coverage| {
            terrain_slope_targets(&crate::agent::build::KeyCtx::new(
                c,
                "d",
                &BTreeMap::new(),
                &std::collections::BTreeMap::new(),
                None,
                &TerrainTiles::new(None),
            ))
            .terrain
        };
        let t = (28, 17);
        assert_ne!(
            plain.fingerprint(grown_e7(6, t.0, t.1, roadcore::geo::NEAR_COVERAGE_KM)),
            near.fingerprint(grown_e7(6, t.0, t.1, roadcore::geo::NEAR_COVERAGE_KM)),
            "the rings near it differ"
        );
        let world = terrain::terrain_zoom::test_world(12);
        let piece = |c: &Coverage| terrain::terrain_deep::Deep::new(c, std::sync::Arc::new(world.clone())).piece(t);
        assert_eq!(piece(&plain), piece(&near));
        assert_eq!(keys(&plain), keys(&near), "no terrain key moves");
        // (Far from the coverage: tiles near it now that weren't.)
        let (a, b) = (keys(&plain), keys(&far));
        assert_ne!(a, b, "the tiles it makes changed: its z6 tile's key with them");
    }

    /// Task #780: a redo (`scenic redo`, agentcore::agent::redo) forgets one target's key, so the plan
    /// offers that target again under the key it has, alone; nothing else changes; the same redo
    /// again changes nothing. Built again to new content, what reads it follows by content: its z3
    /// tile's assembly and its slope.
    #[test]
    fn a_redo_offers_its_target_again_and_nothing_else() {
        let (c, date) = (cov(), "2026-09-28");
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        unit_inputs(&mut m, date);
        let mut done = Keys::default();
        let w = plan(&c, date, &m, &done, &BTreeMap::new());
        heritage_done(&mut m, &mut done, date, &w[0]);
        heritage_chain_done(&c, &m, &mut done, date);
        let built_out = |m: &mut BTreeMap<String, String>, done: &mut Keys| {
            for _ in 0..200 {
                let w = plan(&c, date, m, done, &BTreeMap::new());
                let Some(x) = w.first() else { return };
                match crate::agent::steps::current(&x.step) {
                    "terrain-hi" | "terrain-lo" | "slope-hi" | "slope-lo" | "terrain-deep" | "slope-deep" => {
                        terrain_did(m, done, x)
                    }
                    _ => did(m, done, x),
                }
            }
            panic!("the plan never ends");
        };
        built_out(&mut m, &mut done);
        let t = "6/28/16";
        let key = done.recorded("terrain-hi", t).expect("built").to_string();
        let (m0, keys0) = (m.clone(), done.clone());
        // (A restore's or the scheme-2 save's done record of before step 4b, a hand-off still
        // waiting: nothing recorded, nothing forgotten.)
        let old = [(format!("terrain-hi {t} {key}"), "0123456789abcdef".to_string())];
        done.record(agentcore::agent::redo::STEP, &old);
        assert_eq!(done, keys0, "an old restore's record changes nothing");
        let redo = [(agentcore::agent::redo::done_target("terrain-hi", t), String::new())];
        done.record(agentcore::agent::redo::STEP, &redo);
        assert_eq!(done.recorded("terrain-hi", t), None);
        let mut back = done.clone();
        back.record("terrain-hi", &[(t.to_string(), key.clone())]);
        assert_eq!(back, keys0, "nothing else forgotten");
        let w = plan(&c, date, &m, &done, &BTreeMap::new());
        assert_eq!(
            w.iter().map(|w| (w.step.as_str(), w.targets.clone())).collect::<Vec<_>>(),
            vec![("terrain-hi", vec![(t.to_string(), key.clone())])],
            "that target alone, under its key"
        );
        assert_eq!(m, m0, "the manifest as it was: its files served until rebuilt");
        let again = done.clone();
        done.record(agentcore::agent::redo::STEP, &redo);
        assert_eq!(done, again, "a second redo changes nothing");
        // Built again, to new content: its assembly and its slope follow.
        done.record("terrain-hi", &[(t.to_string(), key)]);
        m.insert("layers/terrain/hi/6-28-16".into(), "layers/terrain/hi/6-28-16.00000000000000aa.pack".into());
        m.insert("work/terrain-mid/6-28-16".into(), "work/terrain-mid/6-28-16.00000000000000aa.sect".into());
        let w = past_publishing(&c, date, &mut m, &mut done);
        assert_eq!(w.iter().map(|w| w.step.as_str()).collect::<Vec<_>>(), ["terrain-lo"], "the assembly first: {w:?}");
        terrain_did(&mut m, &mut done, &w[0]);
        let w = past_publishing(&c, date, &mut m, &mut done);
        assert!(w.iter().any(|w| w.step == "slope-hi" && w.targets.iter().any(|x| x.0 == t)), "{w:?}");
    }

    #[test]
    fn terrain_first_then_slope_then_catalogue() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        unit_inputs(&mut m, "2026-09-28");
        let mut done = Keys::default();
        let w = plan(&c, "2026-09-28", &m, &done, &BTreeMap::new());
        built_did(&mut done, &w);
        // The heritage sites first (one job: a member's z6 tiles then wait only for the terrain).
        let w = plan(&c, "2026-09-28", &m, &done, &BTreeMap::new());
        assert_eq!(
            w.iter().map(|x| x.step.as_str()).collect::<Vec<_>>(),
            vec!["heritage-sites", "terrain-hi", "trees"]
        );
        heritage_done(&mut m, &mut done, "2026-09-28", &w[0]);
        // (The rest of the heritage chain, from now on, after the regions' work.)
        let w = plan(&c, "2026-09-28", &m, &done, &BTreeMap::new());
        assert_eq!(w.iter().map(|x| x.step.as_str()).collect::<Vec<_>>(), vec!["terrain-hi", "trees", "heritage"]);
        heritage_chain_done(&c, &m, &mut done, "2026-09-28");
        let w = plan(&c, "2026-09-28", &m, &done, &BTreeMap::new());
        assert_eq!(w.len(), 2);
        // The terrain's z6 tiles (its z6 tiles near the coverage), then their z3 tile's assembly from
        // their mids; slope's z6 tiles once that's built, then its assembly.
        assert_eq!(w[0].step, "terrain-hi");
        let pieces: Vec<String> =
            coverage_tiles(&c).into_values().flatten().map(|(x, y)| format!("6/{x}/{y}")).collect();
        assert_eq!(w[0].targets.iter().map(|t| t.0.clone()).collect::<Vec<_>>(), pieces);
        terrain_did(&mut m, &mut done, &w[0]);
        let w = plan(&c, "2026-09-28", &m, &done, &BTreeMap::new());
        assert_eq!(
            (w[0].step.as_str(), w[0].targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>()),
            ("terrain-lo", vec!["3/3/2"])
        );
        assert!(!w.iter().any(|x| x.step == "slope-hi"), "slope once the terrain's assembled");
        terrain_did(&mut m, &mut done, &w[0]);
        // (No z6 tiles here: everything built, so each layer is published as it's made, the terrain's
        // root once its assembly is.)
        assert!(plan(&c, "2026-09-28", &m, &done, &BTreeMap::new()).iter().any(|w| w.step == "terrain-root"));
        let w = past_publishing(&c, "2026-09-28", &mut m, &mut done);
        assert_eq!(w[0].step, "slope-hi");
        assert_eq!(w[0].targets.len(), pieces.len());
        assert!(!w.iter().any(|x| x.step == "slope-lo"), "its pieces first");
        terrain_did(&mut m, &mut done, &w[0]);
        let w = past_publishing(&c, "2026-09-28", &mut m, &mut done);
        assert_eq!((w[0].step.as_str(), w[0].targets[0].0.as_str()), ("slope-lo", "3/3/2"));
        terrain_did(&mut m, &mut done, &w[0]);
        // (The slope's root once its assembly is.)
        assert!(plan(&c, "2026-09-28", &m, &done, &BTreeMap::new()).iter().any(|w| w.step == "slope-root"));
        // The tree cover of the coverage's z6 tiles (z6 tiles), then its z3 tile's assembly from their
        // mids, before the z6 tiles.
        let w = past_publishing(&c, "2026-09-28", &mut m, &mut done);
        assert_eq!(
            (w[0].step.as_str(), w[0].targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>()),
            ("trees", vec!["6/28/16", "6/28/17"])
        );
        assert!(!w.iter().any(|x| x.step == "trees-lo"), "its pieces first");
        did(&mut m, &mut done, &w[0]);
        let w = past_publishing(&c, "2026-09-28", &mut m, &mut done);
        assert_eq!((w[0].step.as_str(), w[0].targets[0].0.as_str()), ("trees-lo", "3/3/2"));
        did(&mut m, &mut done, &w[0]);
        // Then a catalogue with it all.
        let w = plan(&c, "2026-09-28", &m, &done, &BTreeMap::new());
        assert_eq!(w[0].step, "catalog");
        done.record("catalog", &w[0].targets);
        assert!(plan(&c, "2026-09-28", &m, &done, &BTreeMap::new()).is_empty(), "nothing more to do");
        // A region renamed (or drawn inside another): a catalogue that records it, and nothing else.
        let renamed: BTreeMap<String, String> = [("regions".to_string(), "5a5a5a5a5a5a5a5a".to_string())].into();
        let w = plan(&c, "2026-09-28", &m, &done, &renamed);
        assert_eq!(w.iter().map(|w| w.step.as_str()).collect::<Vec<_>>(), vec!["catalog"]);
        // The regions unreadable for now: no catalogue on that.
        let unread: BTreeMap<String, String> = [("regions".to_string(), "?".to_string())].into();
        assert!(plan(&c, "2026-09-28", &m, &done, &unread).is_empty());
        // New terrain content in one z6 tile: the slope of it and of the z6 tiles whose edges read it
        // again, then their assembly.
        m.insert("layers/terrain/hi/6-28-16".into(), "layers/terrain/hi/6-28-16.3333333333333333.pack".into());
        let w = past_publishing(&c, "2026-09-28", &mut m, &mut done);
        assert_eq!(w[0].step, "slope-hi");
        let again: Vec<&str> = w[0].targets.iter().map(|t| t.0.as_str()).collect();
        assert!(again.contains(&"6/28/16") && again.len() < pieces.len(), "{again:?}");
        assert!(
            again
                .iter()
                .all(|t| *t == "6/28/16" || edge_neighbours(6, 28, 16).iter().any(|(x, y)| format!("6/{x}/{y}") == *t)),
            "{again:?}"
        );
    }

    /// Three regions in Iceland, all in z3 tile 3/3/2: a (Reykjavik: z6 tile 6/28/16), b (Akureyri and
    /// Egilsstaðir: 6/29/16 and 6/30/16) and c (Vík: 6/31/16); their extracts and reaches, the z6 tiles'
    /// inputs, and the heritage sites and the terrain done.
    fn three() -> (Coverage, Reaches, BTreeMap<String, String>, Keys) {
        let d = tempfile::tempdir().unwrap();
        let r = |id: &str, places: &[&str]| Recipe {
            id: id.into(),
            name: id.to_uppercase(),
            outline: places.iter().map(|p| format!("place:{p},20")).collect(),
        };
        let c = Coverage::fixture(
            &[r("a", &["-21.9,64.13"]), r("b", &["-18.1,65.68", "-14.4,65.26"]), r("c", &["-19.0,63.42"])],
            None,
            d.path(),
        )
        .unwrap();
        let mut reach = Reaches { fmt: 1, date: "d".into(), ..Default::default() };
        for (u, b) in [
            ("6/28/16", e7box(-22.0, 64.0, -21.7, 64.16)),
            ("6/29/16", e7box(-18.3, 65.6, -17.9, 65.8)),
            ("6/30/16", e7box(-14.6, 65.2, -14.2, 65.35)),
            ("6/31/16", e7box(-19.2, 63.35, -18.8, 63.5)),
        ] {
            reach.units.insert(u.into(), Reach { cells: vec![], owned: Some(b), long: vec![] });
        }
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for u in ["6-28-16", "6-29-16", "6-30-16", "6-31-16"] {
            m.insert(format!("sources/osm/d/pieces/{u}"), format!("sources/osm/d/pieces/{u}.4444444444444444.osm.pbf"));
        }
        unit_inputs(&mut m, "d");
        let mut done = Keys::default();
        loop {
            let w = super::plan(
                &c,
                "d",
                &m,
                &done,
                &BTreeMap::new(),
                Some(&reach),
                &tiles_for(&m),
                Publish {
                    each: &c.by_region(),
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            )
            .work;
            built_did(&mut done, &w);
            match w[0].step.as_str() {
                "heritage-sites" => heritage_done(&mut m, &mut done, "d", &w[0]),
                "terrain-hi" | "terrain-lo" => terrain_did(&mut m, &mut done, &w[0]),
                "terrain-root" => did(&mut m, &mut done, &w[0]),
                _ => break,
            }
        }
        heritage_chain_done(&c, &m, &mut done, "d");
        (c, reach, m, done)
    }

    /// The built set's run in `w` taken as done: a worldwide step beside the regions' work, which
    /// the tests calling it follow.
    fn built_did(done: &mut Keys, w: &[Work]) {
        for x in w.iter().filter(|x| x.step == "available-built") {
            done.record("available-built", &x.targets);
        }
    }

    /// `pplan` with a catalogue held back `held_for` seconds (`Publish::held_for`), nothing on the map.
    fn hplan(
        c: &Coverage,
        reach: &Reaches,
        m: &BTreeMap<String, String>,
        done: &Keys,
        since: Option<u64>,
        held_for: Option<u64>,
    ) -> Planned {
        let each = c.by_region();
        super::plan(
            c,
            "d",
            m,
            done,
            &BTreeMap::new(),
            Some(reach),
            &tiles_for(m),
            Publish {
                each: &each,
                on_map: &BTreeMap::new(),
                served: &BTreeMap::new(),
                since_catalogue: since,
                held_for,
                held: false,
                way: Default::default(),
            },
        )
    }
    /// The tests' plan for `three`'s regions: those `on_map`, the last catalogue `since` seconds ago,
    /// the switches' `way`, catalogues `held` or not, nothing served.
    #[allow(clippy::too_many_arguments)]
    fn pplan(
        c: &Coverage,
        reach: &Reaches,
        m: &BTreeMap<String, String>,
        done: &Keys,
        on_map: &BTreeMap<String, bool>,
        since: Option<u64>,
        way: Publishing,
        held: bool,
    ) -> Planned {
        let each = c.by_region();
        super::plan(
            c,
            "d",
            m,
            done,
            &spaced(&BTreeMap::new()),
            Some(reach),
            &tiles_for(m),
            Publish {
                each: &each,
                on_map,
                served: &BTreeMap::new(),
                since_catalogue: since,
                held_for: None,
                held,
                way,
            },
        )
    }
    /// A z6 tile of theirs built (as `content`).
    fn rbuild(
        c: &Coverage,
        reach: &Reaches,
        m: &mut BTreeMap<String, String>,
        done: &mut Keys,
        u: &str,
        content: &str,
    ) {
        let k = ukeys(c, "d", m, Some(reach)).into_iter().find(|(x, _)| x.slash() == u).unwrap().1;
        done.record("unit", &[(u.to_string(), k)]);
        let d = u.replace('/', "-");
        m.insert(format!("base/{d}"), format!("base/{d}.{content}.base"));
        m.insert(format!("global/roads/{d}"), format!("global/roads/{d}.{content}.roads"));
    }
    /// A plan's steps, a step's works one after another as one (the plan lists a step's by region).
    fn steps(p: &Planned) -> Vec<String> {
        let mut v: Vec<String> = p.work.iter().map(|w| w.step.clone()).collect();
        v.dedup();
        v
    }
    /// The publishing chain's steps.
    const CHAIN: [&str; 8] = ["prune", "pack", "roadunits", "lo", "stations", "ferries", "terrain-root", "slope-root"];
    /// Through the publishing chain to its end, each step done as the plan lists it (a catalogue
    /// listed before the chain's rest kept, not recorded): the chain's steps run, and the plan with
    /// the catalogue first once nothing of the chain is left.
    fn through_the_chain(
        c: &Coverage,
        reach: &Reaches,
        m: &mut BTreeMap<String, String>,
        done: &mut Keys,
        way: Publishing,
        held: bool,
    ) -> (Vec<String>, Planned) {
        let mut ran = Vec::new();
        for _ in 0..30 {
            let p = pplan(c, reach, m, done, &BTreeMap::new(), Some(120), way, held);
            // (The catalogue listed before the chain's rest: that done first, the catalogue kept.)
            let at = usize::from(p.work[0].step == "catalog");
            let w = p.work[at].clone();
            if !CHAIN.contains(&w.step.as_str()) {
                assert_eq!(at, 1, "{:?}", steps(&p));
                return (ran, p);
            }
            did(m, done, &w);
            ran.push(w.step);
        }
        panic!("no catalogue");
    }

    #[test]
    fn while_units_keep_arriving_a_catalogue_goes_out_once_their_tiles_are_drawn() {
        let (c, reach, mut m, mut done) = three();
        let none = BTreeMap::new();
        let plan = |m: &BTreeMap<String, String>, done: &Keys, since: u64| {
            pplan(&c, &reach, m, done, &none, Some(since), Default::default(), false)
        };
        // a's z6 tile merged: its map tiles, then the road index; then a catalogue at once, before the
        // low zooms and rail stops (stale with every z6 tile: they go out with a later one).
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        let p = plan(&m, &done, 120);
        assert_eq!(p.work[0].step, "pack");
        for w in p.work.iter().take_while(|w| w.step == "pack") {
            did(&mut m, &mut done, w);
        }
        assert_eq!(plan(&m, &done, 120).work[0].step, "roadunits");
        let w = plan(&m, &done, 120).work[0].clone();
        did(&mut m, &mut done, &w);
        let p = plan(&m, &done, 120);
        assert_eq!(p.work[0].step, "catalog", "{:?}", steps(&p));
        assert!(["lo", "stations", "ferries", "terrain-root", "slope-root"].contains(&p.work[1].step.as_str()));
        done.record("catalog", &p.work[0].targets);
        // c's z6 tile lands 30 s later, b's z6 tiles after it, one after another: each one's tiles drawn
        // first, a catalogue a minute after the last once they're drawn, whatever else is stale.
        for (u, content) in [("6/31/16", "8888888888888888"), ("6/29/16", "9999999999999999")] {
            rbuild(&c, &reach, &mut m, &mut done, u, content);
            let p = plan(&m, &done, 30);
            assert_eq!(p.work[0].step, "pack");
            assert!(!p.work.iter().any(|w| w.step == "catalog"));
            // (Its tiles a halo a work, task #260: all of them drawn.)
            for w in p.work.iter().take_while(|w| w.step == "pack") {
                did(&mut m, &mut done, w);
            }
            let w = plan(&m, &done, 40).work[0].clone();
            assert_eq!(w.step, "roadunits");
            did(&mut m, &mut done, &w);
            assert!(!plan(&m, &done, 50).work.iter().any(|w| w.step == "catalog"), "the minute not passed");
            let p = plan(&m, &done, CATALOGUE_EVERY_S);
            assert_eq!(p.work[0].step, "catalog");
            done.record("catalog", &p.work[0].targets);
        }
        // Map tiles to draw again and again (z6 tiles landing faster than they're drawn): the catalogue
        // held back, said so, counted from when it first was (not from the last catalogue); past the
        // cap, it goes out with what's drawn, before them, recording built no region whose map
        // tiles are left.
        rbuild(&c, &reach, &mut m, &mut done, "6/30/16", "aaaaaaaaaaaaaaaa");
        let p = hplan(&c, &reach, &m, &done, Some(30), None);
        assert!(p.catalogue_held && !p.work.iter().any(|w| w.step == "catalog"));
        assert_eq!(p.publishing.wait_s, CATALOGUE_CAP_S);
        let p = hplan(&c, &reach, &m, &done, Some(4000), Some(CATALOGUE_CAP_S - 1));
        assert!(
            p.catalogue_held && !p.work.iter().any(|w| w.step == "catalog"),
            "the last map update long ago: still held"
        );
        let p = hplan(&c, &reach, &m, &done, Some(CATALOGUE_EVERY_S), Some(CATALOGUE_CAP_S));
        assert_eq!((p.work[0].step.as_str(), p.work[1].step.as_str()), ("catalog", "pack"));
        assert!(!p.catalogue_held && p.publishing.why.contains("with what's drawn"), "{}", p.publishing.why);
        assert!(!p.ready.contains(&"b".to_string()), "{:?}", p.ready);
        let b = p.publishing.regions.iter().find(|r| r.id == "b").unwrap();
        assert!(b.kinds.contains(&"map tiles to draw".to_string()), "{:?}", b.kinds);
    }

    #[test]
    fn the_cap_holds_before_any_catalogue() {
        // No catalogue made yet, a z6 tile's tiles to draw: held, then out past the cap.
        let (c, reach, mut m, mut done) = three();
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        let p = hplan(&c, &reach, &m, &done, None, None);
        assert!(p.catalogue_held && p.work[0].step == "pack");
        // (Task #259) each region's map tiles to draw before it's on the map as it's built now,
        // for the forecast: the tiles stale now among its, and its z6 tiles left's.
        assert!(
            p.work[0].targets.iter().all(|t| p.regions.iter().any(|r| r.packs.iter().any(|(x, _)| *x == t.0))),
            "{:?}",
            p.regions.iter().map(|r| (&r.id, &r.packs)).collect::<Vec<_>>()
        );
        assert!(p.regions.iter().filter(|r| !r.units.is_empty()).all(|r| !r.packs.is_empty()));
        // Each tile with the z6 tiles of its region that draw it, one at least.
        assert!(p.regions.iter().flat_map(|r| &r.packs).all(|(_, us)| !us.is_empty()));
        let p = hplan(&c, &reach, &m, &done, None, Some(CATALOGUE_CAP_S));
        assert_eq!((p.work[0].step.as_str(), p.work[1].step.as_str()), ("catalog", "pack"));
        assert!(p.ready.is_empty());
        // Every region still building, each with its z6 tiles built (by the records) of its total.
        assert!(!p.building.is_empty() && p.building.iter().all(|(_, b, t)| b <= t), "{:?}", p.building);
        assert!(p.building.iter().any(|(_, b, _)| *b > 0), "a unit built: {:?}", p.building);
    }

    #[test]
    fn a_region_whose_last_units_hand_off_waits_to_be_merged_isnt_recorded_built() {
        let (c, reach, mut m, mut done) = three();
        let none = BTreeMap::new();
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        // a's slope and tree cover made: a ready.
        loop {
            let p = pplan(&c, &reach, &m, &done, &none, Some(120), Default::default(), false);
            if p.ready.contains(&"a".to_string()) {
                break;
            }
            let w = p.work.iter().find(|w| w.step != "catalog").unwrap().clone();
            if w.step.starts_with("slope") {
                terrain_did(&mut m, &mut done, &w);
            } else {
                did(&mut m, &mut done, &w);
            }
        }
        // Its z6 tile's hand-off not yet merged (counted as built, its outputs not in the manifest):
        // a isn't recorded built, and says so; a catalogue still goes out, without it.
        let mut handed = done.clone();
        let mut m2 = m.clone();
        for l in ["base/6-28-16", "global/roads/6-28-16", "global/roaden/6-28-16"] {
            handed.handed.insert(l.into());
            m2.remove(l);
        }
        let p = pplan(&c, &reach, &m2, &handed, &none, Some(120), Default::default(), false);
        assert!(!p.ready.contains(&"a".to_string()), "{:?}", p.ready);
        let a = p.publishing.regions.iter().find(|r| r.id == "a").unwrap();
        assert_eq!(a.kinds, ["new region", "waiting to be merged"]);
        // (Its English alone waiting: the same.)
        let mut handed = done.clone();
        handed.handed.insert("global/roaden/6-28-16".into());
        let p = pplan(&c, &reach, &m, &handed, &none, Some(120), Default::default(), false);
        assert!(!p.ready.contains(&"a".to_string()), "{:?}", p.ready);
        // A map tile of its, drawn by a hand-off waiting to be merged: the same.
        let tile = pack_lo_targets(&m, Some(&reach)).0[0].0.replace('/', "-");
        let mut handed = done.clone();
        handed.handed.insert(format!("layers/roads/hi/{tile}"));
        let p = pplan(&c, &reach, &m, &handed, &none, Some(120), Default::default(), false);
        assert!(!p.ready.contains(&"a".to_string()), "{:?}", p.ready);
        // Merged: it is.
        let p = pplan(&c, &reach, &m, &done, &none, Some(120), Default::default(), false);
        assert!(p.ready.contains(&"a".to_string()));
    }

    #[test]
    fn regions_are_built_one_at_a_time_those_the_map_lacks_first() {
        let (c, reach, m, done) = three();
        let plan =
            |on_map: &BTreeMap<String, bool>| pplan(&c, &reach, &m, &done, on_map, None, Default::default(), false);
        let units = |p: &Planned| {
            p.work
                .iter()
                .filter(|w| w.step == "unit")
                .flat_map(|w| w.targets.iter().map(|t| t.0.clone()))
                .collect::<Vec<_>>()
        };
        // Nothing on the map: the regions with the fewest z6 tiles left first (a and c, one each: by
        // place), then b's two together; a region's slope with it, after its z6 tiles (task #909: no
        // "slope after terrain", readiness holds it), the tree cover after them (nothing to publish
        // before a z6 tile is built).
        let p = plan(&BTreeMap::new());
        assert_eq!(steps(&p), ["unit", "slope-hi", "unit", "trees"]);
        assert_eq!(p.publishing.why, "no map update until a z6 tile is built");
        assert_eq!(units(&p), ["6/28/16", "6/31/16", "6/29/16", "6/30/16"]);
        assert!(p.ready.is_empty());
        // a and c on the map already (as they are, or redrawn): b first, though it has more left.
        let on: BTreeMap<String, bool> = [("a".to_string(), true), ("c".to_string(), false)].into();
        assert_eq!(units(&plan(&on)), ["6/29/16", "6/30/16", "6/28/16", "6/31/16"]);
    }

    #[test]
    fn a_region_done_is_published_at_once_its_map_tiles_before_the_units_a_catalogue_at_most_each_minute() {
        let (c, reach, mut m, mut done) = three();
        let none = BTreeMap::new();
        // Reykjavik's z6 tile built: a is done. Its map tiles at once, then its z3 tile's slope and tree
        // cover, then the z6 tiles.
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        let p = pplan(&c, &reach, &m, &done, &none, None, Default::default(), false);
        assert_eq!(steps(&p)[..4], ["pack", "slope-hi", "trees", "unit"]);
        assert_eq!((p.publishing.tiles, p.publishing.units), (p.work[0].targets.len(), 1));
        assert!(p.publishing.why.starts_with("drawing the map tiles"), "{}", p.publishing.why);
        assert_eq!(
            p.publishing.regions,
            [PublishRegion { id: "a".into(), kinds: vec!["new region".into(), "map tiles to draw".into()] }]
        );
        // Through the chain (no z6 tiles fixed as of a time: the records as they are), then a catalogue
        // with the z6 tiles still to build after it; a isn't recorded built yet (its slope and tree cover).
        let (ran, p) = through_the_chain(&c, &reach, &mut m, &mut done, Default::default(), false);
        assert_eq!(ran.first().map(String::as_str), Some("pack"), "{ran:?}");
        assert!(ran.contains(&"roadunits".to_string()) && ran.contains(&"lo".to_string()), "{ran:?}");
        assert!(p.ready.is_empty());
        assert!(steps(&p).contains(&"unit".to_string()));
        assert_eq!(p.publishing.why, "a map update now: what it would list changed");
        done.record("catalog", &p.work[0].targets);
        // Caught up: the z6 tiles again.
        let p = pplan(&c, &reach, &m, &done, &none, Some(5), Default::default(), false);
        assert_eq!(steps(&p)[..3], ["slope-hi", "trees", "unit"]);
        assert!(p.publishing.why.starts_with("caught up"), "{}", p.publishing.why);
        // c done 30 s after that catalogue: its map tiles at once; the catalogue once a minute has
        // passed since the last.
        rbuild(&c, &reach, &mut m, &mut done, "6/31/16", "8888888888888888");
        assert_eq!(pplan(&c, &reach, &m, &done, &none, Some(30), Default::default(), false).work[0].step, "pack");
        through_the_chain(&c, &reach, &mut m, &mut done, Default::default(), false);
        let p = pplan(&c, &reach, &m, &done, &none, Some(30), Default::default(), false);
        assert!(!p.work.iter().any(|w| w.step == "catalog"), "{:?}", steps(&p));
        assert_eq!(p.publishing.wait_s, 30);
        assert!(p.publishing.why.contains("in 30 s"), "{}", p.publishing.why);
        let p = pplan(&c, &reach, &m, &done, &none, Some(CATALOGUE_EVERY_S), Default::default(), false);
        assert_eq!((p.work[0].step.as_str(), p.publishing.wait_s), ("catalog", 0));
        // (The log line is the same as the seconds count down, and as the tiles are drawn.)
        let at = |s: u64| pplan(&c, &reach, &m, &done, &none, Some(s), Default::default(), false).publishing.key();
        assert_eq!(at(10), at(40));
        // a's slope and tree cover made: recorded built by the next catalogue.
        loop {
            let p = pplan(&c, &reach, &m, &done, &none, Some(120), Default::default(), false);
            if p.ready.contains(&"a".to_string()) {
                let (_, p) = through_the_chain(&c, &reach, &mut m, &mut done, Default::default(), false);
                assert!(p.ready.contains(&"a".to_string()) && p.work[0].step == "catalog");
                break;
            }
            let w = p.work.iter().find(|w| w.step != "catalog" && !CHAIN.contains(&w.step.as_str())).unwrap().clone();
            assert!(["slope-hi", "slope-lo", "trees", "trees-lo"].contains(&w.step.as_str()), "{:?}", steps(&p));
            if w.step.starts_with("slope") {
                terrain_did(&mut m, &mut done, &w);
            } else {
                did(&mut m, &mut done, &w);
            }
        }
    }

    #[test]
    fn the_map_tiles_are_drawn_a_units_together_those_its_change_made_stale() {
        let (c, reach, mut m, mut done) = three();
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        rbuild(&c, &reach, &mut m, &mut done, "6/31/16", "8888888888888888");
        let (packs, _) = pack_lo_targets(&m, Some(&reach));
        let owned = |u: &str, t: &str| {
            let (u, t) = (TileId::parse(u).unwrap(), TileId::parse(t).unwrap());
            owns(unit_reach(Some(&reach), &m, u), codecs::hipack::tile_bounds(t.z, t.x, t.y))
        };
        let sorted = |mut v: Vec<(String, String)>| {
            v.sort();
            v
        };
        // Nothing served: both z6 tiles changed; a's (west of c) first, then c's, each a group (a job:
        // its halo opened once, task #260).
        let (g, n) = by_unit(packs.clone(), &m, Some(&reach), &BTreeMap::new());
        let t: Vec<(String, String)> = g.concat();
        assert_eq!((n, sorted(t.clone())), (2, sorted(packs.clone())));
        assert_eq!(g.len(), 2, "{g:?}");
        assert!(g[0].iter().all(|x| owned("6/28/16", &x.0)), "{g:?}");
        assert!(g[1].iter().all(|x| owned("6/31/16", &x.0) && !g[0].contains(x)), "{g:?}");
        // a served as it is: c's change alone; its tiles first, a's (no change explains them) after.
        let served: BTreeMap<String, String> =
            ["base/6-28-16", "global/roads/6-28-16"].into_iter().map(|l| (l.to_string(), m[l].clone())).collect();
        let (g, n) = by_unit(packs.clone(), &m, Some(&reach), &served);
        assert_eq!(n, 1);
        assert!(g[0].iter().all(|x| owned("6/31/16", &x.0)), "{g:?}");
        // (The rest a group a z3 tile.)
        assert!(g[1..].iter().all(|r| r.iter().all(|x| !owned("6/31/16", &x.0))), "{g:?}");
        let z3 = |t: &str| TileId::parse(t).map(|u| (u.x >> 3, u.y >> 3));
        assert!(g[1..].iter().all(|r| r.iter().all(|x| z3(&x.0) == z3(&r[0].0))), "{g:?}");
        let t: Vec<(String, String)> = g.concat();
        // The plan's pack work so ordered, its targets all there.
        let each = c.by_region();
        let p = super::plan(
            &c,
            "d",
            &m,
            &done,
            &BTreeMap::new(),
            Some(&reach),
            &tiles_for(&m),
            Publish {
                each: &each,
                on_map: &BTreeMap::new(),
                served: &served,
                since_catalogue: None,
                held_for: None,
                held: false,
                way: Default::default(),
            },
        );
        let packs: Vec<&Work> = p.work.iter().take_while(|w| w.step == "pack").collect();
        assert_eq!(packs.iter().map(|w| w.targets.clone()).collect::<Vec<_>>(), g);
        assert_eq!((p.publishing.tiles, p.publishing.units), (t.len(), 1));
    }

    #[test]
    fn a_tile_whose_owners_changed_is_drawn_at_once_though_a_unit_near_it_is_still_to_build() {
        let (c, mut reach, mut m, mut done) = three();
        // Reykjavik's ferry reaches 6/29/17, where b's eastern z6 tile (6/30/16) is still to build: its
        // tile drawn now, and again once that z6 tile is built.
        reach.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-22.0, 64.0, -16.5, 64.16)), long: vec![] },
        );
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        let p = pplan(&c, &reach, &m, &done, &BTreeMap::new(), None, Default::default(), false);
        assert_eq!(p.work[0].step, "pack");
        let drawn: Vec<&str> = p.work[0].targets.iter().map(|t| t.0.as_str()).collect();
        assert!(drawn.contains(&"6/28/17") && drawn.contains(&"6/29/17"), "{drawn:?}");
    }

    #[test]
    fn with_catalogues_held_the_catalogue_weighs_against_the_last_held() {
        let (c, reach, mut m, mut done) = three();
        for u in ["6/28/16", "6/29/16", "6/30/16", "6/31/16"] {
            rbuild(&c, &reach, &mut m, &mut done, u, "6666666666666666");
        }
        let (_, p) = through_the_chain(&c, &reach, &mut m, &mut done, Default::default(), true);
        done.record("catalog-held", &p.work[0].targets);
        // Its held catalogue made, nothing new: no catalogue again.
        let on: BTreeMap<String, bool> =
            [("a".to_string(), true), ("b".to_string(), true), ("c".to_string(), true)].into();
        for since in [5, 25, 4000] {
            let p = pplan(&c, &reach, &m, &done, &on, Some(since), Default::default(), true);
            assert!(!p.work.iter().any(|w| w.step == "catalog"), "{:?}", steps(&p));
        }
        // (Served, not held: the served one is weighed, and there's none.)
        let p = pplan(&c, &reach, &m, &done, &on, Some(4000), Default::default(), false);
        assert!(p.work.iter().any(|w| w.step == "catalog"), "{:?}", steps(&p));
    }

    #[test]
    fn while_units_build_the_map_tiles_go_out_and_the_low_zooms_wait_their_turn() {
        let (c, mut reach, mut m, mut done) = three();
        // Reykjavik's roads reach nine z3 tiles (3/1/1 to 3/3/3), Vík's 3/3/2: c built
        // again stales less than half the lo packs.
        reach.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-95.0, 30.0, -21.7, 75.0)), long: vec![] },
        );
        for u in ["6/28/16", "6/31/16"] {
            rbuild(&c, &reach, &mut m, &mut done, u, "6666666666666666");
        }
        let (_, lo) = pack_lo_targets(&m, Some(&reach));
        assert!(lo.len() >= 9, "{lo:?}");
        let later = Publishing { since_low: Some(60), ..Default::default() };
        // The first: every lo pack stale, so the low zooms are made.
        let (ran, p) = through_the_chain(&c, &reach, &mut m, &mut done, later, false);
        assert!(p.low && ran.contains(&"lo".to_string()), "{ran:?}");
        done.record("catalog", &p.work[0].targets);
        // c built again, z6 tiles still queued (busy): its map tiles, the road index and rail stops;
        // the low zooms wait.
        rbuild(&c, &reach, &mut m, &mut done, "6/31/16", "8888888888888888");
        assert!(!low_due(&m, &done, Some(&reach)));
        let (mut m2, mut done2) = (m.clone(), done.clone());
        let (ran, p) = through_the_chain(&c, &reach, &mut m2, &mut done2, later, false);
        assert!(!p.low && !p.publishing.low, "{:?}", p.publishing);
        assert!(
            ran.contains(&"pack".to_string())
                && !ran.iter().any(|x| ["lo", "terrain-root", "slope-root"].contains(&x.as_str())),
            "{ran:?}"
        );
        // Their turn (LOW_EVERY_S since), or when they were last made not known: the lo packs too.
        for way in [Publishing { since_low: Some(LOW_EVERY_S), ..later }, Publishing::default()] {
            let (mut m2, mut done2) = (m.clone(), done.clone());
            let (ran, p) = through_the_chain(&c, &reach, &mut m2, &mut done2, way, false);
            assert!(p.low && ran.contains(&"lo".to_string()), "{ran:?}");
        }
        // Everything built: made whatever.
        for u in ["6/29/16", "6/30/16"] {
            rbuild(&c, &reach, &mut m, &mut done, u, "6666666666666666");
        }
        assert!(pplan(&c, &reach, &m, &done, &BTreeMap::new(), Some(120), later, false).low);
    }

    #[test]
    fn the_low_zooms_are_due_once_half_the_lo_packs_are_stale() {
        let (c, reach, mut m, mut done) = three();
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        let (_, lo) = pack_lo_targets(&m, Some(&reach));
        assert!(!lo.is_empty() && low_due(&m, &done, Some(&reach)));
        done.record("lo", &lo);
        assert!(!low_due(&m, &done, Some(&reach)));
        // (Nothing built: none due.)
        assert!(!low_due(&BTreeMap::new(), &Keys::default(), Some(&reach)));
    }

    #[test]
    fn near_a_done_regions_slope_is_the_pieces_near_it_and_it_is_ready_with_them() {
        let (c, reach, mut m, mut done) = three();
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        let near = Publishing { near: true, ..Default::default() };
        // (The slope listed before the regions' z6 tiles: the done regions'.)
        let prep = |p: &Planned, step: &str| {
            p.work
                .iter()
                .take_while(|w| w.step != "unit")
                .filter(|w| w.step == step)
                .flat_map(|w| w.targets.iter().map(|t| t.0.clone()))
                .collect::<BTreeSet<_>>()
        };
        let on = BTreeMap::new();
        let before = prep(&pplan(&c, &reach, &m, &done, &on, Some(120), Default::default(), false), "slope-hi");
        let p = pplan(&c, &reach, &m, &done, &on, Some(120), near, false);
        let now = prep(&p, "slope-hi");
        // (The z6 tiles within 20 km of a: fewer than its z3 tiles' stale z6 tiles, none left out that it reads.)
        let a = &c.by_region().into_iter().find(|(id, _)| id == "a").unwrap().1;
        assert!(!now.is_empty() && now.is_subset(&before) && now.len() < before.len(), "{now:?} of {before:?}");
        assert!(now.iter().all(|t| TileId::parse(t).is_some_and(|u| a.meets_rect(grown_e7(
            6,
            u.x,
            u.y,
            roadcore::geo::NEAR_COVERAGE_KM
        )))));
        // Those and its tree cover z6 tiles made: a ready, its far z6 tiles and assemblies still to make.
        for step in ["slope-hi", "trees"] {
            let w = Work {
                step: step.into(),
                targets: p
                    .work
                    .iter()
                    .filter(|w| w.step == step)
                    .flat_map(|w| w.targets.clone())
                    .filter(|t| prep(&p, step).contains(&t.0))
                    .collect(),
            };
            if step == "slope-hi" {
                terrain_did(&mut m, &mut done, &w);
            } else {
                did(&mut m, &mut done, &w);
            }
        }
        // (Its map tiles drawn too.)
        let pk = pplan(&c, &reach, &m, &done, &on, Some(120), near, false).work.into_iter().find(|w| w.step == "pack");
        did(&mut m, &mut done, &pk.unwrap());
        let p = pplan(&c, &reach, &m, &done, &on, Some(120), near, false);
        assert_eq!(p.ready, ["a"]);
        assert!(p.work.iter().any(|w| w.step == "slope-hi" && w.targets.iter().any(|t| !now.contains(&t.0))));
    }

    #[test]
    fn a_region_done_has_its_slope_and_tree_cover_made_before_the_units() {
        let (c, reach, mut m, mut done) = three();
        let k = ukeys(&c, "d", &m, Some(&reach)).into_iter().find(|(x, _)| x.slash() == "6/28/16").unwrap().1;
        done.record("unit", &[("6/28/16".to_string(), k)]);
        m.insert("base/6-28-16".into(), "base/6-28-16.6666666666666666.base".into());
        let p = pplan(&c, &reach, &m, &done, &BTreeMap::new(), Some(120), Default::default(), false);
        let s: Vec<String> = steps(&p).into_iter().filter(|s| !CHAIN.contains(&s.as_str())).collect();
        assert_eq!(&s[..3], ["slope-hi", "trees", "unit"]);
    }

    #[test]
    fn a_regions_terrain_comes_with_it_and_its_units_once_theirs_is_built() {
        // Two regions in two terrain z3 tiles: g (Nuuk: z6 tile 6/22/17, z3 tile 3/2/2) and a (Reykjavik:
        // 6/28/16, 3/3/2); one z6 tile each, g's first by place.
        let d = tempfile::tempdir().unwrap();
        let r = |id: &str, place: &str| Recipe {
            id: id.into(),
            name: id.to_uppercase(),
            outline: vec![format!("place:{place},20")],
        };
        let c = Coverage::fixture(&[r("a", "-21.9,64.13"), r("g", "-51.7,64.18")], None, d.path()).unwrap();
        let mut reach = Reaches { fmt: 1, date: "d".into(), ..Default::default() };
        reach.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-22.0, 64.0, -21.7, 64.16)), long: vec![] },
        );
        reach.units.insert(
            "6/22/17".into(),
            Reach { cells: vec![], owned: Some(e7box(-51.9, 64.1, -51.5, 64.3)), long: vec![] },
        );
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for u in ["6-28-16", "6-22-17"] {
            m.insert(format!("sources/osm/d/pieces/{u}"), format!("sources/osm/d/pieces/{u}.4444444444444444.osm.pbf"));
        }
        unit_inputs(&mut m, "d");
        let each = c.by_region();
        let plan = |m: &BTreeMap<String, String>, done: &Keys| {
            super::plan(
                &c,
                "d",
                m,
                done,
                &BTreeMap::new(),
                Some(&reach),
                &tiles_for(m),
                Publish {
                    each: &each,
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            )
            .work
        };
        let mut done = Keys::default();
        let w = plan(&m, &done);
        built_did(&mut done, &w);
        heritage_done(&mut m, &mut done, "d", &w[0]);
        heritage_chain_done(&c, &m, &mut done, "d");
        // Each region's terrain z3 tile, g's first; neither's z6 tile until its terrain is built.
        let w = plan(&m, &done);
        let line = |w: &[Work]| {
            w.iter()
                .map(|x| format!("{} {}", x.step, x.targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(",")))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            line(&w),
            [
                "terrain-hi 6/22/16,6/22/17",
                "terrain-hi 6/27/16,6/27/17,6/28/16,6/28/17",
                "trees 6/22/16,6/22/17,6/28/16,6/28/17"
            ]
        );
        // g's terrain z6 tiles made: their z3 tile's assembly, ahead of a's terrain (a member takes a's
        // from the far end); then g's z6 tile.
        terrain_did(&mut m, &mut done, &w[0]);
        let w = plan(&m, &done);
        assert_eq!(
            line(&w),
            ["terrain-lo 3/2/2", "terrain-hi 6/27/16,6/27/17,6/28/16,6/28/17", "trees 6/22/16,6/22/17,6/28/16,6/28/17"]
        );
        terrain_did(&mut m, &mut done, &w[0]);
        let w = plan(&m, &done);
        assert_eq!(
            line(&w),
            [
                // (g's slope with g, ahead of a's terrain: task #909; it reads nothing of the
                // terrain's root, which waits for a's.)
                "unit 6/22/17",
                "slope-hi 6/22/16,6/22/17",
                "terrain-hi 6/27/16,6/27/17,6/28/16,6/28/17",
                "trees 6/22/16,6/22/17,6/28/16,6/28/17"
            ]
        );
    }

    #[test]
    fn units_whose_piece_meets_the_coverage() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        // Terrain, slope and tree cover's z6 tiles and assemblies done, tree cover's assembly last.
        let mut w = plan(&c, "d", &m, &done, &BTreeMap::new());
        for _ in 0..8 {
            if w.iter().all(|x| x.step == "trees-lo") {
                break;
            }
            for x in w.iter().filter(|x| x.step != "trees-lo") {
                if x.step.starts_with("terrain") || x.step.starts_with("slope") {
                    terrain_did(&mut m, &mut done, x);
                } else {
                    did(&mut m, &mut done, x);
                }
            }
            w = plan(&c, "d", &m, &done, &BTreeMap::new());
        }
        assert_eq!(w.iter().map(|x| x.step.as_str()).collect::<Vec<_>>(), ["trees-lo"]);
        did(&mut m, &mut done, &w[0]);
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        m.insert("sources/osm/d/pieces/6-40-20".into(), "sources/osm/d/pieces/6-40-20.5555555555555555.osm.pbf".into());
        // No heritage inputs yet: the z6 tiles wait.
        assert!(plan(&c, "d", &m, &done, &BTreeMap::new()).is_empty());
        unit_inputs(&mut m, "d");
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        heritage_done(&mut m, &mut done, "d", &w[0]);
        // (The elevation datasets declared with them: the terrain made again first, as it reads them.)
        loop {
            let w = plan(&c, "d", &m, &done, &BTreeMap::new());
            let t: Vec<&Work> =
                w.iter().filter(|x| x.step.starts_with("terrain") || x.step.starts_with("slope")).collect();
            if t.is_empty() {
                break;
            }
            for x in t {
                terrain_did(&mut m, &mut done, x);
            }
        }
        // Without the release's buildings (the worldwide job), the z6 tiles wait for them.
        let index = m.remove(&bld::buildtiles::index_logical(bld::buildtiles::TEST_RELEASE)).unwrap();
        assert!(!plan(&c, "d", &m, &done, &BTreeMap::new()).iter().any(|w| w.step == "unit"));
        m.insert(bld::buildtiles::index_logical(bld::buildtiles::TEST_RELEASE), index);
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!(w[0].step, "unit");
        assert_eq!(w[0].targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), vec!["6/28/16"]);
        // Buildings made again: every z6 tile again.
        let k = unit_keys(&c, "d", &m)[0].1.clone();
        let mut m2 = m.clone();
        m2.insert(
            bld::buildtiles::index_logical(bld::buildtiles::TEST_RELEASE),
            format!("{}.6868686868686868.json", bld::buildtiles::index_logical(bld::buildtiles::TEST_RELEASE)),
        );
        assert_ne!(unit_keys(&c, "d", &m2)[0].1, k);
        // A z6 tile's key names the heritage slices near it, and only those.
        let key = |m: &BTreeMap<String, String>| unit_keys(&c, "d", m)[0].1.clone();
        let k0 = key(&m);
        m.insert(
            landmarks::heritage::pos_logical("d", 40, 20),
            "work/heritage/d/pos/6-40-20.7878787878787878.json".into(),
        );
        assert_eq!(key(&m), k0, "a slice far away");
        m.insert(
            landmarks::heritage::areas_logical("d", 28, 16),
            "work/heritage/d/areas/6-28-16.9090909090909090.jsonl".into(),
        );
        assert_ne!(key(&m), k0, "its own tile's areas");
        // And of the terrain its roads' heights read, the deep tiles where its ways lie
        // (`unit_deep_tiles`), not whole packs: neither a deep pack far away nor one over its box
        // that none of its ways meets.
        let k1 = key(&m);
        m.insert(terrain::terrain_deep::pack_logical(0, 0), "layers/terrain/deep/10-0-0.aa".into());
        assert_eq!(key(&m), k1, "a deep pack far away");
        let b = roadcore::geo::tile_box_grown(6, 28, 16, roads::staging::MARGIN_KM);
        let (x, y) = roadcore::geo::tiles_in(terrain::terrain_deep::PACK_Z, b)[0];
        m.insert(terrain::terrain_deep::pack_logical(x, y), "layers/terrain/deep/x.bb".into());
        assert_eq!(key(&m), k1, "a deep pack over it where no way lies");
    }

    /// A terrain target's key names the elevation pool's datasets meeting it, and only those: a
    /// dataset's change makes again the z6 tiles and assemblies it meets alone.
    #[test]
    fn a_terrain_targets_key_names_the_datasets_meeting_it() {
        let mut m = BTreeMap::new();
        elevation_inputs(&mut m);
        let index = m[&inputs::inputs::logical(inputs::inputs::elevation::UNIT)].clone();
        let at = |lidar: &str| {
            let mut t = TerrainTiles::new(None);
            t.hold_elevation(
                &index,
                vec![dataset("lidar", lidar, Some(vec![[-22.0, 64.0, -21.0, 65.0]])), dataset("world", "w1", None)],
            );
            t
        };
        let (a, b) = (at("l1"), at("l2"));
        // (Reykjavik's z6 tile, 6/28/17, meets the lidar's cell; the east's, 6/29/16, doesn't.)
        let r = |t: &TerrainTiles, z, x, y| t.terrain_datasets(&m, roadcore::geo::tile_box(z, x, y)).unwrap();
        assert_ne!(r(&a, 6, 28, 17), r(&b, 6, 28, 17));
        assert_eq!(r(&a, 6, 29, 16), r(&b, 6, 29, 16));
        assert!(r(&a, 6, 29, 16).contains("world w1") && !r(&a, 6, 29, 16).contains("lidar"));
        assert_ne!(r(&a, 3, 3, 2), r(&b, 3, 3, 2), "the assembly over both");
        // (None read: the terrain waits.)
        let mut none = TerrainTiles::new(None);
        none.hold_elevation("another", Vec::new());
        assert_eq!(none.terrain_datasets(&m, [0.0, 0.0, 1.0, 1.0]), None);
    }

    /// The spacing a plan reads (`TerrainTiles::spacing`) is made from the datasets held as `m`
    /// names them, whenever they are held again (another index, other datasets): the coarse one
    /// for an index not held, or before the build reads the datasets.
    #[test]
    fn the_spacing_is_the_held_datasets_own() {
        let mut m = BTreeMap::new();
        elevation_inputs(&mut m);
        let index = m[&inputs::inputs::logical(inputs::inputs::elevation::UNIT)].clone();
        let lidar =
            |keyed: &str, b: [f64; 4]| vec![dataset("lidar", keyed, Some(vec![b])), dataset("world", "w1", None)];
        let (a, b) = (lidar("l1", [-22.0, 64.0, -21.0, 65.0]), lidar("l2", [10.0, 45.0, 11.0, 46.0]));
        let mut t = TerrainTiles::new(None);
        assert_eq!(*t.spacing(&m), Fine::default(), "none held");
        for e in [a.clone(), b, a] {
            t.hold_elevation(&index, e.clone());
            assert_eq!(*t.spacing(&m), Fine::of_accepted(e.iter().map(|(d, _)| d)));
            assert_ne!(*t.spacing(&m), Fine::default());
        }
        t.hold_elevation("another", lidar("l1", [-22.0, 64.0, -21.0, 65.0]));
        assert_eq!(*t.spacing(&m), Fine::default(), "another index held");
        m.remove(&inputs::inputs::switched_logical(inputs::inputs::elevation::UNIT));
        t.hold_elevation(&index, lidar("l1", [-22.0, 64.0, -21.0, 65.0]));
        assert_eq!(*t.spacing(&m), Fine::default(), "the datasets not read by the build");
    }

    /// Task #810: the pyramids' fill is planned for the z6 tiles near the coverage that a pyramid
    /// read tile by tile meets (Terrarium's isn't one), each once for its key, and again when what
    /// it reads changes: the pyramid's declaration, the coverage near it; none while the declared
    /// datasets can't be read.
    #[test]
    fn the_pyramids_fill_follows_its_pyramids_and_the_coverage() {
        let c = cov();
        let mut m = BTreeMap::new();
        elevation_inputs(&mut m);
        let index = m[&inputs::inputs::logical(inputs::inputs::elevation::UNIT)].clone();
        let gsi = |keyed: &str| {
            let (mut a, cover) = dataset("gsi", keyed, Some(vec![[-22.0, 64.0, -21.0, 65.0]]));
            a.declaration.data = inputs::dem::declared::Data::Tiles {
                url: "https://g.org/{z}/{x}/{y}.png".into(),
                zoom: 15,
                encoding: "gsi-png".into(),
                every_zoom: false,
            };
            (a, cover)
        };
        let at = |e: Vec<_>| {
            let mut t = TerrainTiles::new(None);
            t.hold_elevation(&index, e);
            t
        };
        let none = at(vec![dataset("world", "w1", None)]);
        assert_eq!(
            pyramids_targets(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &none
            )),
            Some(Vec::new()),
            "Terrarium's: read through its own store"
        );
        let a = at(vec![gsi("g1"), dataset("world", "w1", None)]);
        let ts = pyramids_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &a,
        ))
        .unwrap();
        assert!(ts.iter().any(|t| t.0 == "6/28/17"), "{ts:?}");
        assert!(ts.iter().all(|t| t.1 != UNKNOWN && TileId::parse(&t.0).is_some_and(|u| u.z == 6)));
        let mut done = Keys::default();
        let w = pyramids_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &a),
            &done,
        )
        .unwrap();
        assert_eq!((w.step.as_str(), w.targets.clone()), ("pyramids-fill", ts.clone()));
        // Its job a z6 tile alone (task #823), the others' whole.
        assert!(ts.len() > 1, "{ts:?}");
        assert_eq!(job_of(w.clone()).targets, ts[..1]);
        let many = Work { step: "terrain-hi".into(), targets: ts.clone() };
        assert_eq!(job_of(many).targets, ts);
        done.record("pyramids-fill", &w.targets);
        assert_eq!(
            done.recorded("pyramids-fill", "6/28/17"),
            Some(ts.iter().find(|t| t.0 == "6/28/17").unwrap().1.as_str())
        );
        assert!(
            pyramids_work(
                &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &a),
                &done
            )
            .is_none(),
            "filled for its key"
        );
        let b = at(vec![gsi("g2"), dataset("world", "w1", None)]);
        assert_eq!(
            pyramids_work(
                &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &b),
                &done
            )
            .map(|w| w.targets.len()),
            Some(ts.len()),
            "its declaration edited"
        );
        let mut unread = TerrainTiles::new(None);
        unread.hold_elevation("another", Vec::new());
        let mut switched = m.clone();
        switched.insert(
            inputs::inputs::switched_logical(inputs::inputs::elevation::UNIT),
            "sources/inputs/elevation/@switched.2222222222222222.json".into(),
        );
        assert!(
            pyramids_work(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &switched,
                    &std::collections::BTreeMap::new(),
                    None,
                    &unread
                ),
                &Keys::default()
            )
            .is_none(),
            "can't be told: waits"
        );
    }

    /// A declared elevation dataset for the keys: its id, `keyed` digest and cover.
    pub(crate) fn dataset(
        id: &str,
        keyed: &str,
        cover: Option<Vec<[f64; 4]>>,
    ) -> (inputs::dem::declared::Accepted, inputs::dem::declared::Cover) {
        let declaration = inputs::dem::declared::Declaration {
            surface: "ground".into(),
            heights: "EGM2008".into(),
            rank: None,
            code: 1,
            regions: None,
            exclude: Vec::new(),
            data: inputs::dem::declared::Data::Tiles {
                url: "https://e.org/{z}/{x}/{y}.png".into(),
                zoom: 10,
                encoding: "terrarium".into(),
                every_zoom: true,
            },
        };
        let measured = inputs::dem::declared::Measured {
            crs: None,
            resolution: 30.0,
            cover: cover.clone(),
            uncut: None,
            outline: None,
            bands: None,
            presence: None,
            hollow: None,
        };
        (
            inputs::dem::declared::Accepted {
                convert: None,
                id: id.into(),
                path: format!("{id}.toml"),
                declaration,
                measured,
                keyed: keyed.into(),
            },
            inputs::dem::declared::Cover::of(cover.as_deref()),
        )
    }

    /// A z6 tile's and a tree cover z6 tile's keys are as they were while the land-cover, canopy and
    /// leaf-type declarations are as staged, and new once one isn't (the z6 tiles then built again with
    /// it, never mixed); none while the declared sources can't be read (they wait).
    #[test]
    fn a_changed_land_cover_canopy_or_leaf_declaration_is_a_new_key() {
        use crate::agent::tiles::KeyedSources;
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        elevation_inputs(&mut m);
        m.insert(
            inputs::inputs::logical(inputs::inputs::sources::UNIT),
            "sources/inputs/sources/@index.1212121212121212.json".into(),
        );
        let key = |k: KeyedSources| {
            let mut t = tiles_for(&m);
            t.hold_keyed(&m[&inputs::inputs::logical(inputs::inputs::sources::UNIT)], k);
            let tt = trees_targets(&KeyCtx::new(&c, "d", &m, &BTreeMap::new(), None, &t));
            (
                super::unit_keys(&crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &std::collections::BTreeMap::new(),
                    Some(&reach()),
                    &t,
                ))[0]
                    .1
                    .clone(),
                tt.pieces[0].1.clone(),
            )
        };
        let staged = KeyedSources { release: bld::buildtiles::TEST_RELEASE.into(), unit: None, trees: None };
        let (u0, t0) = key(staged.clone());
        assert_eq!(
            u0,
            super::unit_keys(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                Some(&reach()),
                &tiles_for(&m)
            ))[0]
                .1,
            "as staged: the key as it was"
        );
        assert_eq!(t0, trees_targets(&KeyCtx::new(&c, "d", &m, &BTreeMap::new(), None, &tiles_for(&m))).pieces[0].1);
        let (u1, t1) = key(KeyedSources {
            unit: Some("source esa-worldcover k".into()),
            trees: Some("source meta-canopy k".into()),
            ..staged
        });
        assert!(u1.is_some() && u1 != u0 && t1 != t0);
    }

    #[test]
    fn a_units_key_names_the_declared_elevation_datasets_meeting_it() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        let key = |m: &BTreeMap<String, String>,
                   e: Option<Vec<(inputs::dem::declared::Accepted, inputs::dem::declared::Cover)>>| {
            // (The terrain's tiles alone, and the datasets `e` when given.)
            let mut bare = m.clone();
            bare.remove(&inputs::inputs::logical(inputs::inputs::elevation::UNIT));
            let mut t = tiles_for(&bare);
            if let Some(e) = e {
                t.hold_elevation(&m[&inputs::inputs::logical(inputs::inputs::elevation::UNIT)], e);
            }
            super::unit_keys(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                m,
                &std::collections::BTreeMap::new(),
                Some(&reach()),
                &t,
            ))[0]
                .1
                .clone()
        };
        // No key before the switch (the z6 tiles wait for it), nor with the accepted version named alone.
        assert_eq!(key(&m, None), None);
        m.insert(
            inputs::inputs::logical(inputs::inputs::elevation::UNIT),
            "sources/inputs/elevation/@index.1111111111111111.json".into(),
        );
        assert_eq!(key(&m, None), None);
        m.insert(
            inputs::inputs::switched_logical(inputs::inputs::elevation::UNIT),
            "sources/inputs/elevation/@switched.2222222222222222.json".into(),
        );
        // Switched, the datasets unread: the key waits.
        assert_eq!(key(&m, None), None);
        let world = || dataset("world", "w1", None);
        let far = |k: &str| dataset("far", k, Some(vec![[100.0, 10.0, 101.0, 11.0]]));
        let near = |k: &str| dataset("near", k, Some(vec![[-23.0, 63.0, -20.0, 66.0]]));
        let k1 = key(&m, Some(vec![far("f1"), world()])).unwrap();
        assert_eq!(key(&m, Some(vec![far("f2"), world()])).unwrap(), k1, "a dataset far away");
        let k2 = key(&m, Some(vec![near("n1"), world()])).unwrap();
        assert_ne!(k2, k1, "a dataset meeting it");
        assert_ne!(key(&m, Some(vec![near("n2"), world()])).unwrap(), k2, "its declaration edited");
    }

    #[test]
    fn a_units_key_stays_when_units_write_grid_packs() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        let key = |m: &BTreeMap<String, String>| unit_keys(&c, "d", m)[0].1.clone();
        let k0 = key(&m);
        // The z6 tile (or a neighbour) writes the grid packs its tile lacked: no rebuild.
        for layer in ["grid-class", "grid-canopy", "grid-cover"] {
            m.insert(format!("layers/{layer}/hi/6-28-16"), format!("layers/{layer}/hi/6-28-16.1212121212121212.pack"));
            m.insert(format!("layers/{layer}/hi/6-29-16"), format!("layers/{layer}/hi/6-29-16.1313131313131313.pack"));
        }
        assert_eq!(key(&m), k0);
        // The terrain changing near it does rebuild it.
        m.insert("layers/terrain/hi/6-28-16".into(), "layers/terrain/hi/6-28-16.1414141414141414.pack".into());
        assert_ne!(key(&m), k0);
    }

    /// A whole pyramid of tiles under (z, x, y), zooms z0 to z1, each tile's XXH3 from its z/x/y.
    fn pyramid(z: u8, x: u32, y: u32, z0: u8, z1: u8) -> BTreeMap<(u8, u32, u32), u64> {
        let mut out = BTreeMap::new();
        for zz in z0..=z1 {
            let d = zz - z;
            for tx in x << d..(x + 1) << d {
                for ty in y << d..(y + 1) << d {
                    out.insert((zz, tx, ty), store::naming::xxh3(format!("{zz}/{tx}/{ty}").as_bytes()));
                }
            }
        }
        out
    }

    #[test]
    fn a_units_terrain_names_the_tiles_its_ways_read() {
        // 6/28/16 (west Iceland; its tile + 35 km reaches 16.1° W): its owned box at (-20, 65), and a
        // road it owns from there east along 65° N to 10° W.
        let u = TileId { z: 6, x: 28, y: 16 };
        let r = Reach {
            cells: vec![],
            owned: Some(e7box(-20.1, 64.95, -19.9, 65.05)),
            long: vec![LongWay {
                owned: true,
                ferry: false,
                verts: vec![[-190_000_000, 650_000_000], [-100_000_000, 650_000_000]],
            }],
        };
        let at = |z: u8, lon: f64, lat: f64| {
            let t = TileId::of_point(z, [(lon * 1e7) as i32, (lat * 1e7) as i32]);
            (z, t.x, t.y)
        };
        // Its z3 tile's lo pack, its tile's hi pack, and a hi pack past its tile + 35 km (6/30/16).
        let names = [
            ("layers/terrain/lo/3-3-2", "1111111111111111"),
            ("layers/terrain/hi/6-28-16", "2222222222222222"),
            ("layers/terrain/hi/6-30-16", "3333333333333333"),
        ];
        let m: BTreeMap<String, String> = names.iter().map(|(l, h)| (l.to_string(), format!("{l}.{h}.pack"))).collect();
        let packs = [pyramid(3, 3, 2, 3, 8), pyramid(6, 28, 16, 9, 12), pyramid(6, 30, 16, 9, 12)];
        let digest = |packs: &[BTreeMap<(u8, u32, u32), u64>]| {
            let mut t = TerrainTiles::new(None);
            for ((l, _), p) in names.iter().zip(packs) {
                t.hold(&m[*l], p.iter().map(|(&(z, x, y), &h)| (z, x, y, h)));
            }
            super::unit_terrain(u, &r, &m, &t).unwrap()
        };
        let d0 = digest(&packs);
        // Tile `t` of pack `k` changed (Some: its new hash) or gone (None).
        let with = |k: usize, t: (u8, u32, u32), h: Option<u64>| {
            let mut p = packs.clone();
            match h {
                Some(h) => *p[k].get_mut(&t).unwrap() = h,
                None => assert!(p[k].remove(&t).is_some()),
            }
            digest(&p)
        };
        // Under its owned box: a z12 tile changed, or gone (its points then read the z11 above; and
        // one appearing, the other way round).
        assert_ne!(with(1, at(12, -20.0, 65.0), Some(7)), d0);
        assert_ne!(with(1, at(12, -20.0, 65.0), None), d0);
        // Any z11 tile in its tile + 35 km (its grid), though no way of its is there; not a z12 tile
        // there, nor a z11 tile past it.
        assert_ne!(with(1, at(11, -17.5, 66.4), Some(7)), d0);
        assert_eq!(with(1, at(12, -17.5, 66.4), Some(7)), d0);
        assert_eq!(with(2, at(11, -8.0, 66.0), Some(7)), d0);
        // Along its long road past its tile + its margin, staged too (roads::staging::Area): where no
        // hi pack is, the z8 tile its points read there, not one beside the road nor the z6 tile
        // above it; under its far end, the z12 tile of the hi pack there, not the z4 tile above.
        assert_ne!(with(0, at(8, -15.5, 65.0), Some(7)), d0);
        assert_eq!(with(0, at(8, -15.5, 66.0), Some(7)), d0);
        assert_eq!(with(0, at(6, -12.0, 65.0), Some(7)), d0);
        assert_ne!(with(2, at(12, -10.5, 65.0), Some(7)), d0);
        assert_eq!(with(0, at(4, -10.5, 65.0), Some(7)), d0);
        // Without the long road, only its grid and the z12 tiles under its owned box (all in its
        // tile's hi pack).
        let near = Reach { long: vec![], ..r.clone() };
        let mut t = TerrainTiles::new(None);
        for ((l, _), p) in names.iter().zip(&packs) {
            t.hold(&m[*l], p.iter().map(|(&(z, x, y), &h)| (z, x, y, h)));
        }
        let tiles = super::unit_terrain_tiles(u, &near, &m, &t).unwrap();
        assert!(
            tiles.iter().all(|t| t.0 == 11 || t.0 == 12),
            "{:?}",
            tiles.iter().filter(|t| t.0 != 11 && t.0 != 12).collect::<Vec<_>>()
        );
        assert!(tiles.contains(&(12, at(12, -20.0, 65.0).1, at(12, -20.0, 65.0).2, packs[1][&at(12, -20.0, 65.0)])));
        // Kept with what it was made from: the same packs, the same; another pack (a new content
        // name) or another reach, worked out again.
        let k = super::unit_terrain(u, &r, &m, &t).unwrap();
        assert_eq!(k, d0);
        assert_ne!(super::unit_terrain(u, &near, &m, &t).unwrap(), k);
        let mut m2 = m.clone();
        m2.insert("layers/terrain/hi/6-28-16".into(), "layers/terrain/hi/6-28-16.4444444444444444.pack".into());
        t.hold(
            "layers/terrain/hi/6-28-16.4444444444444444.pack",
            packs[1].iter().filter(|(t, _)| t.0 != 12).map(|(&(z, x, y), &h)| (z, x, y, h)),
        );
        assert_ne!(super::unit_terrain(u, &r, &m2, &t).unwrap(), k);
        assert_eq!(super::unit_terrain(u, &r, &m, &t).unwrap(), k);
        // A pack the manifest names whose index isn't held: unknown, never worked out without it.
        m2.insert("layers/terrain/hi/6-28-16".into(), "layers/terrain/hi/6-28-16.5555555555555555.pack".into());
        assert!(super::unit_terrain(u, &r, &m2, &t)
            .unwrap_err()
            .0
            .starts_with("layers/terrain/hi/6-28-16.5555555555555555.pack"));
    }

    #[test]
    fn a_unit_whose_terrain_cant_be_read_now_waits() {
        let (c, reach, m, done) = three();
        let each = c.by_region();
        let plan = |t: &TerrainTiles| {
            super::plan(
                &c,
                "d",
                &m,
                &done,
                &BTreeMap::new(),
                Some(&reach),
                t,
                Publish {
                    each: &each,
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            )
        };
        // The terrain's lo pack's index not read: no z6 tile is built, nor counted as built, nor pruned.
        let p = plan(&TerrainTiles::new(None));
        assert!(!p.work.iter().any(|w| matches!(w.step.as_str(), "unit" | "prune")), "{:?}", p.work);
        assert_eq!(p.unknown, ["6/28/16", "6/29/16", "6/30/16", "6/31/16"]);
        assert!(p.ready.is_empty());
        assert_eq!(p.built["a"], RegionState { built: 0, total: 1 });
        // Read: they're built.
        let t = tiles_for(&m);
        let p = plan(&t);
        assert!(p.unknown.is_empty());
        assert_eq!(p.work.iter().filter(|w| w.step == "unit").map(|w| w.targets.len()).sum::<usize>(), 4);
        // (The plan's counts, from its regions, are those worked out alone.)
        let inputs = BTreeMap::new();
        let x = KeyCtx::new(&c, "d", &m, &inputs, Some(&reach), &t);
        assert_eq!(p.built, region_states_alone(&x, &each, &done));
        assert_eq!(p.built.len(), each.len());
    }

    /// Each region's targets by step, built of all (task #636): its z6 tiles counted as the plan
    /// lists them, one built counted once its record matches; none past its total.
    #[test]
    fn a_regions_steps_count_its_targets_built_of_all() {
        let (c, reach, mut m, mut done) = three();
        let each = c.by_region();
        let steps = |m: &BTreeMap<String, String>, done: &Keys| {
            region_steps(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    m,
                    &std::collections::BTreeMap::new(),
                    Some(&reach),
                    &tiles_for(m),
                ),
                &each,
                done,
            )
        };
        let s = steps(&m, &done);
        assert_eq!(s.keys().collect::<Vec<_>>(), ["a", "b", "c"]);
        let units: usize =
            hplan(&c, &reach, &m, &done, None, None).regions.iter().find(|r| r.id == "a").unwrap().units.len();
        assert_eq!(s["a"]["unit"], [0, units], "{s:?}");
        assert!(s.values().flat_map(|r| r.values()).all(|[b, a]| b <= a && *a > 0), "{s:?}");
        assert!(s["a"].contains_key("terrain-hi") && s["a"].contains_key("slope-hi"), "{s:?}");
        // (Its map tiles are the plan's targets alone: none before a z6 tile of theirs is built.)
        assert!(!s["a"].contains_key("pack"), "{s:?}");
        rbuild(&c, &reach, &mut m, &mut done, "6/28/16", "6666666666666666");
        let s = steps(&m, &done);
        assert_eq!(s["a"]["unit"][0], 1, "{s:?}");
        // The plan's counts (`Planned::built`) say the same of its z6 tiles, as worked out alone.
        let p = hplan(&c, &reach, &m, &done, None, None);
        assert_eq!(p.built["a"], RegionState { built: 1, total: s["a"]["unit"][1] });
        let (inputs, t) = (BTreeMap::new(), tiles_for(&m));
        let x = KeyCtx::new(&c, "d", &m, &inputs, Some(&reach), &t);
        assert_eq!(p.built, region_states_alone(&x, &each, &done));
    }

    #[test]
    fn units_come_in_map_order() {
        let u = |x, y| TileId { z: 6, x, y };
        let mut v = vec![u(10, 20), u(2, 20), u(1, 20), u(11, 20), u(10, 21)];
        v.sort_by_key(|&x| spatial_order(x));
        // West to east by 10° square (the manifest's order would put 10 and 11 between 1 and 2), and
        // 10/20 and 10/21, one square, together.
        assert_eq!(v, vec![u(1, 20), u(2, 20), u(10, 20), u(10, 21), u(11, 20)]);
    }

    #[test]
    fn a_chain_whose_next_work_doesnt_change_stops_there() {
        // (A prune reads the manifest alone: recording it changes nothing.)
        let prune = Work { step: "prune".into(), targets: vec![("tiles".into(), "k".into())] };
        assert_eq!(remaining(&Keys::default(), |_| Some(prune.clone())).len(), 1);
    }

    #[test]
    fn a_steps_runs_are_named_together_with_their_z3_tiles() {
        let w = |step: &str, n: usize| Work {
            step: step.into(),
            targets: (0..n).map(|i| (format!("6/{i}/1"), "k".into())).collect(),
        };
        assert_eq!(
            next_of(&[w("peaks", 12), w("peaks", 166), w("items", 1), w("heritage", 1)]),
            ["peaks: 178 z6 tiles", "items", "heritage"]
        );
        assert_eq!(next_of(&[w("pois", 1), w("marks", 1)]), ["pois: 1 z6 tile", "marks"]);
    }

    #[test]
    fn a_key_memo_derives_each_key_once() {
        let memo = KeyMemo::default();
        let mut n = 0;
        let mut ask = |t: &str, k: Option<&str>| {
            memo.get_or("unit", t, || {
                n += 1;
                k.map(str::to_string)
            })
        };
        assert_eq!(ask("6/1/2", Some("a")).as_deref(), Some("a"));
        assert_eq!(ask("6/1/2", Some("b")).as_deref(), Some("a"), "kept");
        assert_eq!(ask("6/1/3", None), None);
        assert_eq!(ask("6/1/3", Some("c")), None, "one that can't be worked out is kept so too");
        assert_eq!(n, 2);
        // (Through a context: the same key with the memo as without.)
        let (c, m, inputs, tiles) = (cov(), BTreeMap::new(), BTreeMap::new(), TerrainTiles::default());
        let x = KeyCtx::new(&c, "d", &m, &inputs, None, &tiles);
        let memo = KeyMemo::default();
        let kept = x.memo(&memo);
        let k = super::super::steps::derived_key("heritage-sites", "heritage-sites", &x);
        assert_eq!(super::super::steps::derived_key("heritage-sites", "heritage-sites", &kept), k);
        assert_eq!(super::super::steps::derived_key("heritage-sites", "heritage-sites", &kept), k);
    }

    /// Task #1138: the plan is a function of what it's given. On one state, the whole plan (its
    /// checklist, each region's work, counts and map tiles, the holds, as the plan bench digests
    /// them) and the chains' work are the same from a coverage made again and from one kept and read
    /// back in place (as a restarted agent reads it), each new at every state, with its shapes'
    /// memos empty, and a context, terrain indexes and key memo of its own (a process's hash seeds
    /// and memos differ from another's); and from the first, its memos filled. Three regions over
    /// two z6 tiles, so the plan's lists by region and by tile hold several; at each state as the
    /// build goes on.
    #[test]
    fn the_plan_is_the_same_however_its_coverage_and_memos_came() {
        let d = tempfile::tempdir().unwrap();
        let made = || {
            let places = [("p", "-21.9,64.13,20"), ("q", "-21.6,64.0,12"), ("s", "45.5,40.5,20")];
            let recipes: Vec<Recipe> = places
                .iter()
                .map(|(id, at)| Recipe {
                    id: id.to_string(),
                    name: id.to_uppercase(),
                    outline: vec![format!("place:{at}")],
                })
                .collect();
            Coverage::fixture(&recipes, None, d.path()).unwrap()
        };
        let kept_back = |c: &Coverage| {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("c.cov");
            std::fs::write(&p, buildstore::coverage::kept_bytes(c)).unwrap();
            buildstore::coverage::from_kept(store::cachefile::map(&p).unwrap().unwrap()).unwrap()
        };
        let first = made();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for u in ["6-28-16", "6-40-20"] {
            m.insert(format!("sources/osm/d/pieces/{u}"), format!("sources/osm/d/pieces/{u}.4444444444444444.osm.pbf"));
        }
        unit_inputs(&mut m, "d");
        let mut done = Keys::default();
        let inputs = spaced(&BTreeMap::new());
        let planned = |c: &Coverage, m: &BTreeMap<String, String>, done: &Keys| {
            let p = plan_with(c, "d", m, done, &inputs, &BTreeMap::new(), Some(0));
            let tiles = tiles_for(m);
            let chains = chains_left(&KeyCtx::new(c, "d", m, &inputs, Some(&reach()), &tiles), done);
            (format!("{p:#?}"), p, chains)
        };
        let (mut states, mut most) = (0, 0);
        for _ in 0..12 {
            // (The other coverages' plans at every third state but before a publish, #1539: at
            // each, three plans a state were the test's 8.7 s alone on the M4; each on a thread
            // of its own beside the first's, #1560: 9.7 s alone with every state.)
            let others = every_entry() || states % 3 == 0;
            let one = std::thread::scope(|s| {
                let (m, done) = (&m, &done);
                let again = others.then(|| s.spawn(move || planned(&made(), m, done)));
                let back = others.then(|| s.spawn(move || planned(&kept_back(&made()), m, done)));
                let one = planned(&first, m, done);
                if let (Some(again), Some(back)) = (again, back) {
                    assert!(one == again.join().unwrap(), "a coverage made again, state {states}");
                    assert!(one == back.join().unwrap(), "a coverage read back in place, state {states}");
                }
                one
            });
            if states == 0 {
                // (From the next state on, `one` is the first coverage with its memos filled.)
                assert!(one == planned(&first, &m, &done), "the first coverage again, its memos filled");
            }
            let p = &one.1;
            most = most.max(p.regions.len().min(p.built.len()).min(p.regions.iter().map(|r| r.units.len()).sum()));
            states += 1;
            let w = past_publishing(&first, "d", &mut m, &mut done);
            let Some(w) = w.first() else { break };
            match w.step.as_str() {
                "heritage-sites" => heritage_done(&mut m, &mut done, "d", w),
                "terrain-hi" | "terrain-lo" | "slope-hi" | "slope-lo" => terrain_did(&mut m, &mut done, w),
                _ => did(&mut m, &mut done, w),
            }
        }
        assert!(states >= 6, "{states} states");
        assert!(most >= 2, "the regions' lists held one at most");
    }

    #[test]
    fn checklist_counts_to_the_end() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        let line = |l: &[Line], id: &str| l.iter().find(|s| s.id == id).cloned().unwrap();
        let item =
            |l: &[Line], step: &str| l.iter().flat_map(|s| s.items.iter()).find(|i| i.step == step).cloned().unwrap();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        let l = checklist(&c, "d", &m, &done, &BTreeMap::new(), false);
        assert_eq!(
            l.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            [
                "sites",
                "terrain",
                "slope",
                "trees",
                "depth",
                "roads",
                "tiles",
                "finish",
                "trains",
                "landmarks",
                "buildings",
                "publish"
            ]
        );
        assert_eq!(line(&l, "buildings").total, None, "no sources asked about: not known");
        assert_eq!(line(&l, "trains").left, None, "no rail sources: not known");
        let pieces = coverage_tiles(&c).into_values().flatten().count();
        assert_eq!(
            (line(&l, "terrain").done, line(&l, "terrain").total, line(&l, "terrain").left),
            (0, Some(pieces), Some(pieces + 1)),
            "its pieces counted as the line's, its assembly apart; everything left"
        );
        assert_eq!(
            (item(&l, "terrain-hi").total, item(&l, "terrain-lo").total),
            (Some(pieces), Some(1)),
            "each step its own line"
        );
        assert_eq!(
            line(&l, "terrain").counts(crate::agent::theplan::the_plan()),
            [format!("0 of {pieces} z6 tiles"), "0 of 1 z3 tiles".to_string()],
            "a noun at a time"
        );
        assert_eq!(
            (line(&l, "roads").done, line(&l, "roads").total, line(&l, "roads").counted_in.as_str()),
            (0, Some(1), "z6 tiles")
        );
        assert_eq!(line(&l, "tiles").total, None, "no tiles built: the map tiles aren't known yet");
        assert_eq!(line(&l, "sites").left, Some(1));
        assert_eq!(
            (line(&l, "trees").done, line(&l, "trees").total, line(&l, "trees").left),
            (0, Some(2), Some(3)),
            "two pieces, their assembly apart"
        );
        // Every line names every step of its stage, its items in the table's order.
        assert_eq!(
            line(&l, "terrain").steps,
            [
                "terrain-water",
                "pyramids-fill",
                "terrain-hi",
                "terrain-deep",
                "terrain-lo",
                "terrain-root",
                "polar-terrain"
            ]
        );
        assert_eq!(
            line(&l, "terrain").items.iter().map(|i| i.step.as_str()).collect::<Vec<_>>(),
            ["terrain-hi", "terrain-deep", "terrain-lo", "terrain-root"]
        );
        // Terrain, slope, the heritage sites and the area done.
        for step in ["heritage-sites", "terrain-hi", "terrain-lo", "unit", "slope-hi", "slope-lo", "trees", "trees-lo"]
        {
            let w = past_publishing(&c, "d", &mut m, &mut done);
            assert_eq!(w[0].step, step);
            match step {
                "heritage-sites" => heritage_done(&mut m, &mut done, "d", &w[0]),
                "terrain-hi" | "terrain-lo" | "slope-hi" | "slope-lo" => terrain_did(&mut m, &mut done, &w[0]),
                _ => did(&mut m, &mut done, &w[0]),
            }
        }
        m.insert("base/6-28-16".into(), "base/6-28-16.6666666666666666.base".into());
        m.insert("global/roads/6-28-16".into(), "global/roads/6-28-16.7777777777777777.roads".into());
        let l = checklist(&c, "d", &m, &done, &BTreeMap::new(), false);
        // (Task #506) The heritage details, their key not recorded, have a run left though the
        // candidates before them in the chain can't be told (no hiking-route ends yet); recorded,
        // none.
        assert!(!m.keys().any(|k| k.starts_with("work/trailends/")));
        assert_eq!(item(&l, "heritage").left, Some(1));
        let mut d2 = done.clone();
        heritage_chain_done(&c, &m, &mut d2, "d");
        assert_eq!(item(&checklist(&c, "d", &m, &d2, &BTreeMap::new(), false), "heritage").left, Some(0));
        // (Task #529) The landmark points and the overlays likewise: a run left each while the
        // candidates before them are stale, their keys recorded or not; with everything before them
        // built, a run while their key isn't recorded, none once it is.
        for step in ["marks", "overlays"] {
            assert_eq!(item(&l, step).left, Some(1), "{step}");
        }
        let mut d3 = d2.clone();
        d3.record(
            "marks",
            &[(
                "marks".to_string(),
                marks_key(&crate::agent::build::KeyCtx::new(
                    &buildstore::coverage::Coverage::default(),
                    "d",
                    &m,
                    &std::collections::BTreeMap::new(),
                    None,
                    &crate::agent::tiles::TerrainTiles::default(),
                )),
            )],
        );
        if let Some(k) = overlays_key(&crate::agent::build::KeyCtx::new(
            &buildstore::coverage::Coverage::default(),
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        )) {
            d3.record("overlays", &[("overlays".to_string(), k)]);
        }
        let l3 = checklist(&c, "d", &m, &d3, &BTreeMap::new(), false);
        assert_eq!((item(&l3, "marks").left, item(&l3, "overlays").left), (Some(1), Some(1)), "pois stale");
        for what in ["terrain", "slope", "sites", "roads", "trees"] {
            assert!(line(&l, what).finished(), "{what} done");
        }
        let tiles = line(&l, "tiles");
        assert!(tiles.total.is_some_and(|t| t > 1) && tiles.done == 0 && !tiles.finished());
        assert!(line(&l, "finish").left.is_some_and(|n| n >= 1));
        // Each stage's jobs left, by name, in their order (a worldwide step's run one each).
        let roads = line(&l, "finish");
        assert_eq!(Some(roads.next.len()), roads.left, "{:?}", roads.next);
        assert!(roads.next.iter().all(|n| !n.is_empty() && n != "catalog"), "{:?}", roads.next);
        assert_eq!(roads.counted_in, "runs");
        assert!(
            roads.counts(crate::agent::theplan::the_plan())[0].starts_with(&format!("{} run", roads.left.unwrap())),
            "{:?}",
            roads.counts(crate::agent::theplan::the_plan())
        );
        assert_eq!(
            line(&l, "terrain").counts(crate::agent::theplan::the_plan()),
            [format!("{pieces} of {pieces} z6 tiles"), "1 of 1 z3 tiles".to_string(), "1 of 1 runs".to_string()],
            "a done stage still says its counts"
        );
        assert_eq!(line(&l, "publish").left, Some(1));
        // Held for review: publishing is the held catalogue.
        let ready = plan_with(&c, "d", &m, &done, &BTreeMap::new(), &BTreeMap::new(), None).ready;
        let k = catalogue_key(&m, &BTreeMap::new(), &ready);
        // The descriptions' credits in it once there are any: an edit gets a new catalogue.
        let with = |d: &str| catalogue_key(&m, &[("credits".to_string(), d.to_string())].into(), &["r".to_string()]);
        assert!(with("a") != k && with("a") != with("b"));
        // The declared feeds it credits too; unreadable: no catalogue.
        let fed =
            |f: &str| catalogue_key(&m, &[("feeds-credited".to_string(), f.to_string())].into(), &["r".to_string()]);
        assert!(fed("sncf") != fed("sncf,renfe") && fed("") != with("a"));
        assert!(catalogue_work(&m, &done, &[("feeds-credited".to_string(), "?".to_string())].into(), &ready, false)
            .is_none());
        done.catalogue_held = Some(k);
        assert!(line(&checklist(&c, "d", &m, &done, &BTreeMap::new(), true), "publish").finished());
        assert!(!line(&checklist(&c, "d", &m, &done, &BTreeMap::new(), false), "publish").finished());
    }

    #[test]
    fn the_catalogue_key_counts_only_global_files_a_step_makes() {
        let mut m = BTreeMap::new();
        m.insert("global/railfreq".to_string(), "global/railfreq.1111111111111111.bin".to_string());
        let (i, r) = (BTreeMap::new(), Vec::new());
        let k = catalogue_key(&m, &i, &r);
        // A file no step makes, left in the manifest by an older pipeline: no new catalogue.
        m.insert("global/legacy/ferries".into(), "global/legacy/ferries.2222222222222222.json".into());
        assert_eq!(catalogue_key(&m, &i, &r), k);
        // One a step makes: a new one.
        m.insert("global/spoken".into(), "global/spoken.3333333333333333.bin".into());
        assert_ne!(catalogue_key(&m, &i, &r), k);
    }

    #[test]
    fn tree_cover_pieces_their_mids_and_their_assembly() {
        let (c, reach, mut m, mut done) = three();
        let each = c.by_region();
        let plan = |m: &BTreeMap<String, String>, done: &Keys| {
            super::plan(
                &c,
                "d",
                m,
                done,
                &BTreeMap::new(),
                Some(&reach),
                &tiles_for(m),
                Publish {
                    each: &each,
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            )
        };
        let ts = |v: &[(String, String)]| v.iter().map(|t| t.0.clone()).collect::<Vec<_>>();
        // Iceland's regions: z3 tile 3/3/2's z6 tiles 6/28/16, 6/28/17 and 6/29/16.
        let tt = trees_targets(&KeyCtx::new(&c, "d", &m, &BTreeMap::new(), None, &tiles_for(&m)));
        assert_eq!(
            (
                tt.pieces.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
                tt.lo.iter().map(|l| l.0.as_str()).collect::<Vec<_>>()
            ),
            (vec!["6/28/16", "6/28/17", "6/29/16"], vec!["3/3/2"])
        );
        // Each z6 tile first, then the assembly once every z6 tile has its mid.
        let w = tree_work(&tt, &m, &done);
        assert_eq!(
            (ts(&w.pieces), w.lo.len(), w.backfill.len()),
            (vec!["6/28/16".to_string(), "6/28/17".into(), "6/29/16".into()], 0, 0)
        );
        assert_eq!(w.stale_lo.iter().collect::<Vec<_>>(), ["3/3/2"]);
        // Recorded without their mids, as an earlier re-keying did, the assembly too ("-" for
        // each mid): nothing stale; their mids made last, in idle time, after the chains.
        for (t, k, _) in &tt.pieces {
            done.trees.insert(t.clone(), k.clone());
        }
        done.trees_lo.insert("3/3/2".into(), tt.lo[0].1.clone());
        let w = tree_work(&tt, &m, &done);
        assert!(w.pieces.is_empty() && w.lo.is_empty() && w.stale_pieces.is_empty() && w.stale_lo.is_empty());
        assert_eq!(ts(&w.backfill), ["6/28/16", "6/28/17", "6/29/16"]);
        // One's mid in a hand-off waiting to be merged (the keys planned with have its record on
        // top, Keys::load_with): not made again for it.
        let mut handed = done.clone();
        handed.handed.insert(trees::treepacks::mid_logical(28, 16));
        assert_eq!(ts(&tree_work(&tt, &m, &handed).backfill), ["6/28/17", "6/29/16"]);
        let p = plan(&m, &done);
        assert_eq!(p.work.last(), Some(&Work { step: "trees".into(), targets: w.backfill.clone() }));
        assert_eq!(p.backfill, [Work { step: "trees".into(), targets: w.backfill.clone() }]);
        assert!(!p.work[..p.work.len() - 1].iter().any(|x| x.step == "trees" || x.step == "trees-lo"), "{:?}", p.work);
        // One mid made: the assembly's key names it, so it's stale, and the other z6 tiles' mids are
        // made for it (with the z3 tile's work, no longer idle work); then it runs.
        did(&mut m, &mut done, &Work { step: "trees".into(), targets: vec![w.backfill[0].clone()] });
        let tt = trees_targets(&KeyCtx::new(&c, "d", &m, &BTreeMap::new(), None, &tiles_for(&m)));
        let w = tree_work(&tt, &m, &done);
        assert_eq!(
            (ts(&w.pieces), w.lo.len(), w.backfill.len()),
            (vec!["6/28/17".to_string(), "6/29/16".into()], 0, 0),
            "not assembled until each piece has its mid"
        );
        assert!(w.stale_pieces.is_empty() && w.stale_lo.contains("3/3/2"));
        // Their mids handed off, not yet merged: neither made again, and the assembly waits for them
        // to be merged.
        let mut handed = done.clone();
        handed.handed.extend([trees::treepacks::mid_logical(28, 17), trees::treepacks::mid_logical(29, 16)]);
        let wh = tree_work(&tt, &m, &handed);
        assert!(
            wh.pieces.is_empty() && wh.backfill.is_empty() && wh.lo.is_empty() && wh.stale_lo.contains("3/3/2"),
            "{wh:?}"
        );
        did(&mut m, &mut done, &Work { step: "trees".into(), targets: w.pieces.clone() });
        let w = tree_work(&trees_targets(&KeyCtx::new(&c, "d", &m, &BTreeMap::new(), None, &tiles_for(&m))), &m, &done);
        assert_eq!((w.pieces.len(), ts(&w.lo)), (0, vec!["3/3/2".to_string()]));
        did(&mut m, &mut done, &Work { step: "trees-lo".into(), targets: w.lo.clone() });
        assert_eq!(
            tree_work(&trees_targets(&KeyCtx::new(&c, "d", &m, &BTreeMap::new(), None, &tiles_for(&m))), &m, &done),
            TreeWork::default()
        );
        // A z6 tile made again (its coverage changed) and another without its mid: both, then the
        // assembly.
        done.trees.insert("6/28/16".into(), "0000000000000000".into());
        m.remove(&trees::treepacks::mid_logical(29, 16));
        let tt = trees_targets(&KeyCtx::new(&c, "d", &m, &BTreeMap::new(), None, &tiles_for(&m)));
        let w = tree_work(&tt, &m, &done);
        assert_eq!(
            (ts(&w.pieces), w.lo.len(), w.backfill.len()),
            (vec!["6/28/16".to_string(), "6/29/16".into()], 0, 0)
        );
        assert_eq!(w.stale_pieces.iter().collect::<Vec<_>>(), ["6/28/16"]);
        // (Its regions aren't ready meanwhile: a's z6 tile is stale, and b's z3 tile's assembly will be.)
        let p = plan(&m, &done);
        assert!(
            p.ready.is_empty() && p.regions.iter().all(|r| r.trees.contains(&"6/28/16".to_string())),
            "{:?}",
            p.regions
        );
        // The coverage gone from 3/3/2 altogether: each z6 tile drops its packs and mid ("none"),
        // and the assembly its lo packs.
        let far = Coverage::fixture(
            &[buildstore::recipes::Recipe { id: "f".into(), name: "F".into(), outline: vec!["place:20,40,10".into()] }],
            None,
            std::path::Path::new("/nonexistent"),
        )
        .unwrap();
        m.insert("layers/trees-cover/lo/3-3-2".into(), "layers/trees-cover/lo/3-3-2.1111111111111111.pack".into());
        let tt = trees_targets(&KeyCtx::new(&far, "d", &m, &BTreeMap::new(), None, &tiles_for(&m)));
        let w = tree_work(&tt, &m, &done);
        let none: Vec<&(String, String, bool)> = tt.pieces.iter().filter(|p| p.2).collect();
        assert_eq!(none.len(), 2, "6/28/16 and 6/28/17 have mids; 6/29/16 none");
        assert!(none.iter().all(|p| w.pieces.iter().any(|x| x.0 == p.0)));
        assert!(w.lo.iter().any(|(q, _)| q == "3/3/2"), "a none assembly runs whenever");
    }

    #[test]
    fn keys_dont_name_regions() {
        let d = tempfile::tempdir().unwrap();
        let place = "place:-21.9,64.13,20";
        let cov_of = |rs: &[(&str, &str)]| {
            Coverage::fixture(
                &rs.iter()
                    .map(|(id, o)| Recipe { id: id.to_string(), name: "R".into(), outline: vec![o.to_string()] })
                    .collect::<Vec<_>>(),
                None,
                d.path(),
            )
            .unwrap()
        };
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        let keys = |c: &Coverage| {
            (
                terrain_slope_targets(&crate::agent::build::KeyCtx::new(
                    c,
                    "d",
                    &m,
                    &std::collections::BTreeMap::new(),
                    None,
                    &tiles_for(&m),
                )),
                unit_keys(c, "d", &m).into_iter().map(|(u, k)| (u.slash(), k)).collect::<Vec<_>>(),
                pois_keys(&crate::agent::build::KeyCtx::new(
                    c,
                    "d",
                    &m,
                    &[(inputs::dem::spacing::INPUT.to_string(), "aaaa".to_string())].into(),
                    None,
                    &crate::agent::tiles::TerrainTiles::default(),
                ))
                .unwrap()
                .into_iter()
                .map(|(_, k)| k)
                .collect::<Vec<_>>(),
            )
        };
        let one = keys(&cov_of(&[("r", place)]));
        // Renamed, or the same outline in two regions: nothing to rerun.
        assert_eq!(keys(&cov_of(&[("renamed", place)])), one);
        assert_eq!(keys(&cov_of(&[("a", place), ("b", place)])), one);
        // Another outline is another coverage.
        assert_ne!(keys(&cov_of(&[("r", "place:-21.9,64.13,25")])), one);
    }

    #[test]
    fn units_by_their_roads_reach() {
        let d = tempfile::tempdir().unwrap();
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for u in ["6-28-16", "6-29-16", "6-30-16"] {
            m.insert(format!("sources/osm/d/pieces/{u}"), format!("sources/osm/d/pieces/{u}.4444444444444444.osm.pbf"));
        }
        let mut r = reach();
        // 6/29/16's tile is far from the outline, but a road it owns runs west into it; 6/30/16 owns
        // roads only in its own tile, and a long one that stays east.
        let long = |verts: &[(f64, f64)]| LongWay {
            owned: true,
            ferry: false,
            verts: verts.iter().map(|&(x, y)| [(x * 1e7) as i32, (y * 1e7) as i32]).collect(),
        };
        r.units.insert(
            "6/29/16".into(),
            Reach {
                cells: vec![],
                owned: Some(e7box(-15.0, 64.1, -14.0, 64.2)),
                long: vec![long(&[(-15.0, 64.15), (-21.9, 64.13)])],
            },
        );
        r.units.insert(
            "6/30/16".into(),
            Reach {
                cells: vec![],
                owned: Some(e7box(-10.0, 63.0, -6.0, 65.0)),
                long: vec![long(&[(-8.0, 64.0), (-2.0, 60.0)])],
            },
        );
        let built: Vec<String> = ukeys(&c, "d", &m, Some(&r)).into_iter().map(|(u, _)| u.slash()).collect();
        assert_eq!(built, vec!["6/28/16", "6/29/16"]);
        // No reaches yet: no z6 tiles.
        assert!(ukeys(&c, "d", &m, None).is_empty());
        // An outline's change outside a z6 tile's whole reach leaves its key; inside it, not.
        let poly = |east: f64| {
            std::fs::write(
                d.path().join("p.poly"),
                format!("p\n1\n -22.2 64.0\n -21.8 64.0\n {east} 64.3\n -22.2 64.3\nEND\nEND\n"),
            )
            .unwrap();
            Coverage::fixture(
                &[Recipe { id: "p".into(), name: "P".into(), outline: vec!["poly:p.poly".into()] }],
                None,
                d.path(),
            )
            .unwrap()
        };
        let key =
            |c: &Coverage| ukeys(c, "d", &m, Some(&r)).into_iter().find(|(u, _)| u.slash() == "6/28/16").unwrap().1;
        let k0 = key(&poly(30.0));
        assert_ne!(key(&poly(31.0)), k0, "the moved edge crosses 6/28/16's tile");
        let far = |east: f64| {
            std::fs::write(d.path().join("q.poly"), format!("q\n1\n -22.2 64.0\n -21.8 64.0\n -21.8 64.1\n -15.0 64.1\n {east} 64.1\n {east} 70.0\n -22.2 70.0\nEND\nEND\n")).unwrap();
            Coverage::fixture(
                &[Recipe { id: "q".into(), name: "Q".into(), outline: vec!["poly:q.poly".into()] }],
                None,
                d.path(),
            )
            .unwrap()
        };
        let k1 = key(&far(10.0));
        assert_eq!(key(&far(12.0)), k1, "only vertices far east of the tile moved");
    }

    #[test]
    fn removing_coverage_prunes_what_it_built() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        unit_inputs(&mut m, "d");
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        m.insert("sources/osm/d/pieces/6-40-20".into(), "sources/osm/d/pieces/6-40-20.5555555555555555.osm.pbf".into());
        for step in ["heritage-sites", "terrain-hi", "terrain-lo", "unit", "slope-hi", "slope-lo", "trees", "trees-lo"]
        {
            let w = past_publishing(&c, "d", &mut m, &mut done);
            assert_eq!(w[0].step, step);
            match step {
                "heritage-sites" => heritage_done(&mut m, &mut done, "d", &w[0]),
                "terrain-hi" | "terrain-lo" | "slope-hi" | "slope-lo" => terrain_did(&mut m, &mut done, &w[0]),
                _ => did(&mut m, &mut done, &w[0]),
            }
        }
        // Built once for a region since removed: 6/40/20's outputs, its candidates, a map tile far
        // from any z6 tile and the zoomed-out tile over it.
        for l in [
            "base/6-40-20",
            "global/roads/6-40-20",
            "global/roaden/6-40-20",
            "work/pois/6-40-20",
            "hidata/6-40-20",
            "layers/roads/hi/6-40-20",
            "layers/roads/lo/3-5-2",
        ] {
            m.insert(l.into(), format!("{l}.1212121212121212.x"));
        }
        done.unit.insert("6/40/20".into(), "old".into());
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!(w[0].step, "prune");
        let t: Vec<&str> = w[0].targets.iter().map(|t| t.0.as_str()).collect();
        assert_eq!(t, vec!["pois 6/40/20", "unit 6/40/20"]);
        done.record("prune", &w[0].targets);
        assert!(!done.unit.contains_key("6/40/20"), "a region added back is built again");
        for l in ["base/6-40-20", "global/roads/6-40-20", "global/roaden/6-40-20", "work/pois/6-40-20"] {
            m.remove(l);
        }
        // The roads' chain: the tiles nothing is near any more go first.
        m.insert("base/6-28-16".into(), "base/6-28-16.6666666666666666.base".into());
        m.insert("global/roads/6-28-16".into(), "global/roads/6-28-16.7777777777777777.roads".into());
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!(w[0].step, "prune");
        let t: Vec<&str> = w[0].targets.iter().map(|t| t.0.as_str()).collect();
        assert_eq!(t, vec!["lo 3/5/2", "pack 6/40/20"]);
    }

    #[test]
    fn map_tiles_follow_the_base_packs_near_them() {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let put = |m: &mut BTreeMap<String, String>, u: &str, h: &str| {
            m.insert(format!("base/{u}"), format!("base/{u}.{h}.sect"));
            m.insert(format!("global/roads/{u}"), format!("global/roads/{u}.{h}.sect"));
        };
        put(&mut m, "6-28-16", "1111111111111111");
        put(&mut m, "6-50-20", "2222222222222222");
        let lo_of = |m: &BTreeMap<String, String>, q: &str| {
            pack_lo_targets(m, None).1.into_iter().find(|(t, _)| t == q).unwrap().1
        };
        let (near, far) = (lo_of(&m, "3/3/2"), lo_of(&m, "3/6/2"));
        // A z6 tile rebuilt with new content: the zoomed-out tile over it is stale, the far one isn't.
        put(&mut m, "6-28-16", "3333333333333333");
        assert_ne!(lo_of(&m, "3/3/2"), near);
        assert_eq!(lo_of(&m, "3/6/2"), far);
    }

    /// A base pack whose extent (kept: codecs::extents) lies past where the reaches put its ways (a
    /// pack built by other reaches): the tiles it spills into are targets, keyed on it too.
    /// The extents file is the lead's (codecs::extents::keep, against its manifest): a job with
    /// another manifest reads what it lacks in memory and writes nothing, so the lead's entries all
    /// stay and the map tiles' keys don't move while the job runs.
    #[test]
    fn a_jobs_extents_leave_the_leads_file_and_the_keys_alone() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let put = |m: &mut BTreeMap<String, String>, u: &str, ext: [i32; 4]| {
            let tmp = root.join("tmp.sect");
            let mut w =
                store::sect::SectWriter::create(&tmp, serde_json::json!({"unit": u.replace('-', "/"), "extent": ext}))
                    .unwrap();
            w.add("ways", &[]).unwrap();
            w.finish().unwrap();
            let name =
                store::naming::content_name(&format!("base/{u}"), &store::naming::hash16_file(&tmp).unwrap(), "sect");
            std::fs::create_dir_all(root.join(&name).parent().unwrap()).unwrap();
            std::fs::rename(&tmp, root.join(&name)).unwrap();
            m.insert(format!("base/{u}"), name);
            m.insert(format!("global/roads/{u}"), format!("global/roads/{u}.1111111111111111.sect"));
        };
        std::fs::create_dir_all(root.join("state/build")).unwrap();
        let mut lead = BTreeMap::new();
        put(&mut lead, "6-28-16", codecs::hipack::tile_bounds(6, 28, 16));
        // (Spilling far east: the extent matters to the keys.)
        put(&mut lead, "6-30-16", [codecs::hipack::tile_bounds(6, 30, 16)[0], 600_000_000, 50_000_000, 641_000_000]);
        let mut job = lead.clone();
        job.remove("base/6-28-16");
        put(&mut job, "6-31-16", codecs::hipack::tile_bounds(6, 31, 16));
        assert_eq!(codecs::extents::keep(&store::nasfs::NasRoot::local_for_test(root), &lead).unwrap(), 2);
        let mut r = reach();
        r.extents = codecs::extents::load(&store::nasfs::NasRoot::local_for_test(root));
        let before = pack_lo_targets(&lead, Some(&r));
        let file = std::fs::read(root.join(codecs::extents::FILE)).unwrap();
        // The job's run: its own view, nothing written.
        let (mine, read) = codecs::extents::fill(
            &store::nasfs::NasRoot::local_for_test(root),
            &job,
            codecs::extents::load(&store::nasfs::NasRoot::local_for_test(root)),
        )
        .unwrap();
        assert_eq!((read, mine.len()), (1, 2));
        assert_eq!(std::fs::read(root.join(codecs::extents::FILE)).unwrap(), file, "the lead's file as it was");
        r.extents = codecs::extents::load(&store::nasfs::NasRoot::local_for_test(root));
        assert_eq!(r.extents.len(), 2, "no entry of the lead's lost");
        assert_eq!(pack_lo_targets(&lead, Some(&r)), before, "the keys as they were");
    }

    #[test]
    fn a_pack_spilling_past_its_reach_keys_the_tiles_it_reaches() {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("base/6-28-16".into(), "base/6-28-16.1111111111111111.sect".into());
        m.insert("global/roads/6-28-16".into(), "global/roads/6-28-16.1111111111111111.sect".into());
        let mut r = reach();
        r.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-22.0, 64.0, -21.7, 64.16)), long: vec![] },
        );
        let far = codecs::tile::TileId::of_point(6, [50_000_000, 600_000_000]).slash();
        assert!(!pack_lo_targets(&m, Some(&r)).0.iter().any(|(t, _)| *t == far));
        r.extents
            .insert("base/6-28-16.1111111111111111.sect".into(), [-219_000_000, 600_000_000, 50_000_000, 641_000_000]);
        let (packs, _) = pack_lo_targets(&m, Some(&r));
        assert!(packs.iter().any(|(t, _)| *t == far), "the tile it spills into is drawn");
        // A pack's extent kept for another content (an older build): not this one's.
        r.extents.clear();
        r.extents
            .insert("base/6-28-16.2222222222222222.sect".into(), [-219_000_000, 600_000_000, 50_000_000, 641_000_000]);
        assert!(!pack_lo_targets(&m, Some(&r)).0.iter().any(|(t, _)| *t == far));
    }

    #[test]
    fn a_long_way_reaches_its_map_tiles() {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("base/6-28-16".into(), "base/6-28-16.1111111111111111.sect".into());
        m.insert("global/roads/6-28-16".into(), "global/roads/6-28-16.1111111111111111.sect".into());
        let mut r = reach();
        // 6/28/16 owns a ferry to Norway (5° E, 60° N), far past 110 km.
        r.units.insert(
            "6/28/16".into(),
            Reach {
                cells: vec![],
                owned: Some(e7box(-22.0, 64.0, -21.7, 64.16)),
                long: vec![LongWay {
                    owned: true,
                    ferry: true,
                    verts: vec![[-219_000_000, 641_000_000], [50_000_000, 600_000_000]],
                }],
            },
        );
        let (packs, _) = pack_lo_targets(&m, Some(&r));
        let norway = codecs::tile::TileId::of_point(6, [50_000_000, 600_000_000]).slash();
        assert!(packs.iter().any(|(t, _)| *t == norway), "the ferry's far end is drawn");
        // Without the ferry, that tile isn't a target.
        r.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-22.0, 64.0, -21.7, 64.16)), long: vec![] },
        );
        assert!(!pack_lo_targets(&m, Some(&r)).0.iter().any(|(t, _)| *t == norway));
    }

    #[test]
    fn ferries_dont_depend_on_the_built_units() {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for set in ["rail", "ferries"] {
            m.insert(inputs::osmpass::set_name("d", set), format!("sources/osm/d/sets/{set}.5555555555555555.osm.pbf"));
        }
        m.insert("base/6-28-16".into(), "base/6-28-16.1111111111111111.sect".into());
        m.insert("global/roads/6-28-16".into(), "global/roads/6-28-16.1111111111111111.sect".into());
        let find = |m: &BTreeMap<String, String>, step: &str| {
            remaining(&Keys::default(), |d| {
                roads_chain(
                    &crate::agent::build::KeyCtx::new(
                        &buildstore::coverage::Coverage::default(),
                        "d",
                        m,
                        &std::collections::BTreeMap::new(),
                        None,
                        &crate::agent::tiles::TerrainTiles::default(),
                    ),
                    d,
                )
            })
            .into_iter()
            .find(|w| w.step == step)
        };
        // (The ferries wait for the ferry feeds' list and the static files' accepted version.)
        assert!(find(&m, "ferries").is_none());
        m.insert(inputs::rail::FERRY_FEEDS.into(), "sources/rail/ferry-feeds.3333333333333333.json".into());
        assert!(find(&m, "ferries").is_none());
        m.insert(
            inputs::inputs::logical(inputs::inputs::gtfs::UNIT),
            "sources/inputs/timetables/gtfs/@index.1111111111111111.json".into(),
        );
        let key = |m: &BTreeMap<String, String>, step: &str| find(m, step).unwrap().targets[0].1.clone();
        let (stations, ferries) = (key(&m, "stations"), key(&m, "ferries"));
        m.insert("base/6-40-20".into(), "base/6-40-20.2222222222222222.sect".into());
        m.insert("global/roads/6-40-20".into(), "global/roads/6-40-20.2222222222222222.sect".into());
        assert_ne!(key(&m, "stations"), stations, "stops are clipped to the built units");
        assert_eq!(key(&m, "ferries"), ferries);
        // A z6 tile amid those built: the z6 tiles the stops are kept for (within 20 km of a z6 tile) are
        // the same; the stops too.
        for (x, y) in [(49, 19), (50, 19), (51, 19), (49, 20), (51, 20), (49, 21), (50, 21), (51, 21)] {
            m.insert(format!("base/6-{x}-{y}"), format!("base/6-{x}-{y}.2222222222222222.sect"));
        }
        let stations = key(&m, "stations");
        m.insert("base/6-50-20".into(), "base/6-50-20.2222222222222222.sect".into());
        assert_eq!(key(&m, "stations"), stations, "keyed on the tiles the stops are kept for");
        // (A z6 tile's base pack made again: neither.)
        m.insert("base/6-28-16".into(), "base/6-28-16.7777777777777777.sect".into());
        assert_eq!(key(&m, "stations"), stations);
        assert_eq!(key(&m, "ferries"), ferries);
        // Another list (a ferry feed fetched again), other static files: the ferries again.
        let mut m2 = m.clone();
        m2.insert(
            inputs::inputs::logical(inputs::inputs::gtfs::UNIT),
            "sources/inputs/timetables/gtfs/@index.2222222222222222.json".into(),
        );
        assert_ne!(key(&m2, "ferries"), ferries);
        m.insert(inputs::rail::FERRY_FEEDS.into(), "sources/rail/ferry-feeds.4444444444444444.json".into());
        assert_ne!(key(&m, "ferries"), ferries);
    }

    #[test]
    fn trains_a_day_follow_their_feeds() {
        let d = tempfile::tempdir().unwrap();
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        let none = BTreeMap::new();
        let lta: BTreeMap<String, String> = [
            ("keys".to_string(), "LTA_ACCOUNT_KEY".to_string()),
            ("feed-keys".to_string(), "LTA_ACCOUNT_KEY".to_string()),
            (inputs::dem::spacing::INPUT.to_string(), "aaaa".to_string()),
        ]
        .into();
        // No accepted declarations: nothing.
        assert!(rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &lta, None, &crate::agent::tiles::TerrainTiles::default()),
            &done
        )
        .is_none());
        m.insert(
            inputs::inputs::logical(inputs::inputs::feeds::UNIT),
            "sources/inputs/timetables/feeds/@index.1111111111111111.json".into(),
        );
        m.insert(inputs::osmpass::set_name("d", "rail"), "sources/osm/d/sets/rail.2222222222222222.osm.pbf".into());
        let w = rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &lta, None, &crate::agent::tiles::TerrainTiles::default()),
            &done,
        )
        .unwrap();
        assert_eq!(w.step, "rail-feeds");
        done.record(&w.step, &w.targets);
        // Its list made: then, once the static files have an accepted version, the trains; then
        // nothing, until what decides them changes.
        m.insert(inputs::rail::FEEDS.into(), "sources/rail/feeds.3333333333333333.json".into());
        assert!(
            rail_next(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &lta,
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                &done
            )
            .is_none(),
            "the trains wait for the static files"
        );
        m.insert(
            inputs::inputs::logical(inputs::inputs::gtfs::UNIT),
            "sources/inputs/timetables/gtfs/@index.1111111111111111.json".into(),
        );
        let w = rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &lta, None, &crate::agent::tiles::TerrainTiles::default()),
            &done,
        )
        .unwrap();
        assert_eq!(w.step, "rail");
        done.record(&w.step, &w.targets);
        assert!(rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &lta, None, &crate::agent::tiles::TerrainTiles::default()),
            &done
        )
        .is_none());
        // The declared elevation datasets' spacing (its extract reads it) changed: the trains again;
        // not known (its index unread): they wait.
        {
            let mut other = lta.clone();
            other.insert(inputs::dem::spacing::INPUT.into(), "bbbb".into());
            assert_eq!(
                rail_chain(
                    &crate::agent::build::KeyCtx::new(
                        &c,
                        "d",
                        &m,
                        &other,
                        None,
                        &crate::agent::tiles::TerrainTiles::default()
                    ),
                    &done
                )
                .unwrap()
                .step,
                "rail"
            );
            other.insert(inputs::dem::spacing::INPUT.into(), "?".into());
            let mut fresh = done.clone();
            fresh.lo.remove("rail");
            assert!(
                rail_next(
                    &crate::agent::build::KeyCtx::new(
                        &c,
                        "d",
                        &m,
                        &other,
                        None,
                        &crate::agent::tiles::TerrainTiles::default()
                    ),
                    &fresh
                )
                .is_none(),
                "nothing scheduled"
            );
        }
        // What rail-feeds writes besides the list (the checks, the zips) isn't what anything reads:
        // no rerun for its own sake.
        m.insert(inputs::rail::CHECKED.into(), "sources/rail/checked.4444444444444444.json".into());
        m.insert(inputs::rail::zip_logical("sncf"), "sources/rail/gtfs/sncf.5555555555555555.zip".into());
        assert!(rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &lta, None, &crate::agent::tiles::TerrainTiles::default()),
            &done
        )
        .is_none());
        // Keys no declaration uses: no rerun. A key it uses gone, other declarations, a catalogue's
        // copy, or the coverage grown: the feeds again. The declarations' keys unread now: nothing.
        let more: BTreeMap<String, String> = [
            ("keys".to_string(), "LTA_ACCOUNT_KEY,ODPT_KEY,TDX_CLIENT_ID".to_string()),
            ("feed-keys".to_string(), "LTA_ACCOUNT_KEY".to_string()),
        ]
        .into();
        assert!(rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &more, None, &crate::agent::tiles::TerrainTiles::default()),
            &done
        )
        .is_none());
        assert_eq!(
            rail_chain(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &none,
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                &done
            )
            .unwrap()
            .step,
            "rail-feeds"
        );
        assert!(rail_chain(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &[("keys".to_string(), "LTA_ACCOUNT_KEY".to_string()), ("feed-keys".to_string(), "?".to_string())]
                    .into(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &done
        )
        .is_none());
        let mut m2 = m.clone();
        m2.insert(inputs::rail::CATALOGUE.to_string(), "sources/rail/catalogue.9999999999999999.csv".into());
        assert_eq!(
            rail_chain(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m2,
                    &lta,
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                &done
            )
            .unwrap()
            .step,
            "rail-feeds"
        );
        // A new accepted index whose declarations read alike (a note or a credit edited): no rerun;
        // other declarations: the feeds again; unread: nothing.
        let mut m2 = m.clone();
        m2.insert(
            inputs::inputs::logical(inputs::inputs::feeds::UNIT),
            "sources/inputs/timetables/feeds/@index.9999999999999999.json".into(),
        );
        assert!(rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m2, &lta, None, &crate::agent::tiles::TerrainTiles::default()),
            &done
        )
        .is_none());
        for (v, step) in [("cccc", Some("rail-feeds")), ("?", None)] {
            let mut other = lta.clone();
            other.insert("feeds".into(), v.into());
            assert_eq!(
                rail_chain(
                    &crate::agent::build::KeyCtx::new(
                        &c,
                        "d",
                        &m,
                        &other,
                        None,
                        &crate::agent::tiles::TerrainTiles::default()
                    ),
                    &done
                )
                .map(|w| w.step),
                step.map(String::from)
            );
        }
        let bigger = Coverage::fixture(
            &[Recipe { id: "r".into(), name: "R".into(), outline: vec!["place:-21.9,64.13,25".into()] }],
            None,
            d.path(),
        )
        .unwrap();
        assert_eq!(
            rail_chain(
                &crate::agent::build::KeyCtx::new(
                    &bigger,
                    "d",
                    &m,
                    &lta,
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                &done
            )
            .unwrap()
            .step,
            "rail-feeds"
        );
        // A new list (a feed fetched), a new pass's rail set, other static files: the trains again.
        for (l, f) in [
            (inputs::rail::FEEDS.to_string(), "sources/rail/feeds.6666666666666666.json"),
            (inputs::osmpass::set_name("d", "rail"), "sources/osm/d/sets/rail.7777777777777777.osm.pbf"),
            (
                inputs::inputs::logical(inputs::inputs::gtfs::UNIT),
                "sources/inputs/timetables/gtfs/@index.8888888888888888.json",
            ),
        ] {
            let mut m2 = m.clone();
            m2.insert(l, f.into());
            assert_eq!(
                rail_chain(
                    &crate::agent::build::KeyCtx::new(
                        &c,
                        "d",
                        &m2,
                        &lta,
                        None,
                        &crate::agent::tiles::TerrainTiles::default()
                    ),
                    &done
                )
                .unwrap()
                .step,
                "rail"
            );
        }
        // inputs/keys.env unreadable for now: nothing, rather than the feeds without their keys.
        assert!(rail_chain(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &[("keys".to_string(), "?".to_string())].into(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &Keys::default()
        )
        .is_none());
    }

    #[test]
    fn trains_a_day_beside_the_roads() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        let steps = |w: &[Work]| w.iter().map(|x| x.step.clone()).collect::<Vec<_>>();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        m.insert(
            inputs::inputs::logical(inputs::inputs::feeds::UNIT),
            "sources/inputs/timetables/feeds/@index.1111111111111111.json".into(),
        );
        m.insert(
            inputs::inputs::logical(inputs::inputs::gtfs::UNIT),
            "sources/inputs/timetables/gtfs/@index.1111111111111111.json".into(),
        );
        m.insert(inputs::osmpass::set_name("d", "rail"), "sources/osm/d/sets/rail.2222222222222222.osm.pbf".into());
        // From the start, listed after the regions' work (the z6 tiles don't wait for it, nor it for them).
        for step in ["heritage-sites", "terrain-hi", "terrain-lo", "unit", "slope-hi", "slope-lo", "trees", "trees-lo"]
        {
            let w = past_publishing(&c, "d", &mut m, &mut done);
            assert_eq!(w[0].step, step);
            assert_eq!(w.last().unwrap().step, "rail-feeds", "{:?}", steps(&w));
            if step == "heritage-sites" {
                heritage_done(&mut m, &mut done, "d", &w[0]);
                heritage_chain_done(&c, &m, &mut done, "d");
            } else if step.starts_with("terrain") || step.starts_with("slope") {
                terrain_did(&mut m, &mut done, &w[0]);
            } else {
                did(&mut m, &mut done, &w[0]);
            }
        }
        m.insert("base/6-28-16".into(), "base/6-28-16.6666666666666666.base".into());
        m.insert("global/roads/6-28-16".into(), "global/roads/6-28-16.7777777777777777.roads".into());
        // Then beside the roads' chain, after it in the order.
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!(steps(&w), vec!["pack", "rail-feeds"]);
        // The checklist: two jobs left, then one.
        let line = |m: &BTreeMap<String, String>, done: &Keys| {
            checklist(&c, "d", m, done, &BTreeMap::new(), false).into_iter().find(|s| s.id == "trains").unwrap()
        };
        assert_eq!(line(&m, &done).left, Some(2));
        done.record("rail-feeds", &w[1].targets);
        m.insert(inputs::rail::FEEDS.into(), "sources/rail/feeds.3333333333333333.json".into());
        assert_eq!(line(&m, &done).left, Some(1));
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!(steps(&w), vec!["pack", "rail"]);
        done.record("rail", &w[1].targets);
        assert!(line(&m, &done).finished());
    }

    #[test]
    fn trains_a_day_unknown_while_blocked() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        let lta = spaced(&[("keys".to_string(), "LTA_ACCOUNT_KEY".to_string())].into());
        let line = |m: &BTreeMap<String, String>, done: &Keys, inputs: &BTreeMap<String, String>| {
            checklist(&c, "d", m, done, inputs, false).into_iter().find(|s| s.id == "trains").unwrap()
        };
        assert_eq!(line(&m, &done, &lta).left, None, "no accepted declarations");
        m.insert(
            inputs::inputs::logical(inputs::inputs::feeds::UNIT),
            "sources/inputs/timetables/feeds/@index.1111111111111111.json".into(),
        );
        let w = rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &lta, None, &crate::agent::tiles::TerrainTiles::default()),
            &done,
        )
        .unwrap();
        // inputs/keys.env unreadable: not known, not done.
        let unreadable: BTreeMap<String, String> = [("keys".to_string(), "?".to_string())].into();
        assert_eq!(line(&m, &done, &unreadable).left, None);
        assert!(!line(&m, &done, &unreadable).finished());
        assert_eq!(line(&m, &done, &lta).left, Some(2));
        done.record(&w.step, &w.targets);
        // rail-feeds done, but no feeds' list, or no rail set for the pass: not known, not done.
        assert_eq!(line(&m, &done, &lta).left, None, "no rail set, no list");
        m.insert(inputs::rail::FEEDS.into(), "sources/rail/feeds.3333333333333333.json".into());
        assert_eq!(line(&m, &done, &lta).left, None, "no rail set");
        assert!(!line(&m, &done, &lta).finished());
        m.insert(inputs::osmpass::set_name("d", "rail"), "sources/osm/d/sets/rail.2222222222222222.osm.pbf".into());
        assert_eq!(line(&m, &done, &lta).left, None, "no static files' accepted version");
        m.insert(
            inputs::inputs::logical(inputs::inputs::gtfs::UNIT),
            "sources/inputs/timetables/gtfs/@index.1111111111111111.json".into(),
        );
        assert_eq!(line(&m, &done, &lta).left, Some(1));
        let w = rail_chain(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &lta, None, &crate::agent::tiles::TerrainTiles::default()),
            &done,
        )
        .unwrap();
        done.record(&w.step, &w.targets);
        assert_eq!(line(&m, &done, &lta).left, Some(0));
        assert!(line(&m, &done, &lta).finished());
        let mut m2 = m.clone();
        m2.remove(inputs::rail::FEEDS);
        assert_eq!(line(&m2, &done, &lta).left, None, "the list gone");
    }

    #[test]
    fn roads_and_landmarks_dont_wait_for_each_other() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        let steps = |w: &[Work]| w.iter().map(|x| x.step.clone()).collect::<Vec<_>>();
        // Terrain, slope, the heritage sites and the z6 tile done.
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        for step in ["heritage-sites", "terrain-hi", "terrain-lo", "unit", "slope-hi", "slope-lo", "trees", "trees-lo"]
        {
            let w = past_publishing(&c, "d", &mut m, &mut done);
            assert_eq!(w[0].step, step);
            if step == "heritage-sites" {
                heritage_done(&mut m, &mut done, "d", &w[0]);
                heritage_chain_done(&c, &m, &mut done, "d");
            } else if step.starts_with("terrain") || step.starts_with("slope") {
                terrain_did(&mut m, &mut done, &w[0]);
            } else {
                did(&mut m, &mut done, &w[0]);
            }
        }
        m.insert("base/6-28-16".into(), "base/6-28-16.6666666666666666.base".into());
        m.insert("global/roads/6-28-16".into(), "global/roads/6-28-16.7777777777777777.roads".into());
        m.insert("work/trailends/d".into(), "work/trailends/d.8888888888888888.json".into());
        // The roads' and the landmarks' first steps (no rail sources here); no catalogue while the
        // map tiles and the road index are left.
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!(steps(&w), vec!["pack", "pois"]);
        done.record("pack", &w[0].targets);
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!(steps(&w), vec!["roadunits", "pois"]);
        done.record("roadunits", &w[0].targets);
        // Then a catalogue first, the chain's rest after it (the landmarks' still waiting).
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!((w[0].step.as_str(), w.last().unwrap().step.as_str()), ("catalog", "pois"));
        let pois = w.last().unwrap().targets.clone();
        past_publishing(&c, "d", &mut m, &mut done);
        // The candidates made: the peaks wait for the pass's summits, the items' facts don't.
        done.record("pois", &pois);
        m.insert("work/pois/6-28-16".into(), "work/pois/6-28-16.9999999999999999.json".into());
        assert_eq!(steps(&plan(&c, "d", &m, &done, &BTreeMap::new())), vec!["items"]);
        m.insert("work/summits/d".into(), "work/summits/d.aaaaaaaaaaaaaaaa.bin".into());
        // Nor while terrain-hi or terrain-lo has work left (#670: they read the packs it makes).
        let (w, held) = landmarks_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &spaced(&BTreeMap::new()),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &mut terrain_left(false),
            false,
            Default::default(),
        );
        assert_eq!(steps(&w), vec!["items"]);
        // Said: the peaks wait; the items, offered, don't (#786).
        assert!(held.iter().any(|(s, w)| s == "peaks" && w.contains("terrain-hi")), "{held:?}");
        assert!(!held.iter().any(|(s, _)| s == "items"), "{held:?}");
        // The terrain built: offered.
        assert_eq!(steps(&plan(&c, "d", &m, &done, &BTreeMap::new())), vec!["peaks", "items"]);
        // Offered, the peaks say nothing.
        let (w, held) = landmarks_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &spaced(&BTreeMap::new()),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &mut terrain_left(true),
            false,
            Default::default(),
        );
        assert!(steps(&w).iter().any(|s| s == "peaks") && !held.iter().any(|(s, _)| s == "peaks"), "{w:?} {held:?}");
        // The items made, then the candidates stale again: the items, current on the candidates
        // there, aren't said to wait (a run writing the same files leaves their key); the peaks are.
        let items = w.iter().find(|w| w.step == "items").unwrap().targets.clone();
        done.record("items", &items);
        done.pois.insert("6/28/16".into(), "older".into());
        let (w, held) = landmarks_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &spaced(&BTreeMap::new()),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &mut terrain_left(true),
            false,
            Default::default(),
        );
        assert_eq!(steps(&w), vec!["pois"]);
        assert!(!held.iter().any(|(s, _)| s == "items"), "{held:?}");
        assert!(held.iter().any(|(s, _)| s == "peaks"), "{held:?}");
        // Their files changed meanwhile: now the items wait for the candidates.
        m.insert("work/pois/6-28-16".into(), "work/pois/6-28-16.bbbbbbbbbbbbbbbb.json".into());
        let (_, held) = landmarks_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &spaced(&BTreeMap::new()),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &mut terrain_left(true),
            false,
            Default::default(),
        );
        assert!(held.iter().any(|(s, w)| s == "items" && w == "wait for pois"), "{held:?}");
    }

    #[test]
    fn the_peaks_key_names_the_terrain_packs_they_read() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        m.insert("work/trailends/d".into(), "work/trailends/d.8888888888888888.json".into());
        m.insert("work/pois/6-28-16".into(), "work/pois/6-28-16.9999999999999999.json".into());
        m.insert("work/summits/d".into(), "work/summits/d.aaaaaaaaaaaaaaaa.bin".into());
        m.insert("layers/terrain/hi/6-28-16".into(), "layers/terrain/hi/6-28-16.bbbbbbbbbbbbbbbb.pack".into());
        m.insert("layers/terrain/lo/3-0-0".into(), "layers/terrain/lo/3-0-0.1111111111111111.pack".into());
        let now = peaks_keys(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles_for(&m),
        ));
        assert_eq!(now.len(), 1);
        // A hi pack within 30 km changing changes it (its z12).
        m.insert("layers/terrain/hi/6-28-16".into(), "layers/terrain/hi/6-28-16.cccccccccccccccc.pack".into());
        let hi = peaks_keys(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles_for(&m),
        ));
        assert_ne!(hi[0].1, now[0].1);
        // So does any lo pack, however far, while it has no record of the z8 tiles it read
        // (idents::peaks_lo; a_peaks_key_moves_only_with_the_z8_tiles_and_summits_its_run_read).
        m.insert("layers/terrain/lo/3-0-0".into(), "layers/terrain/lo/3-0-0.2222222222222222.pack".into());
        assert_ne!(
            peaks_keys(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &tiles_for(&m)
            ))[0]
                .1,
            hi[0].1
        );
        // A hi pack farther than 30 km doesn't, nor a deep pack.
        let lo = peaks_keys(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles_for(&m),
        ));
        m.insert("layers/terrain/hi/6-0-0".into(), "layers/terrain/hi/6-0-0.3333333333333333.pack".into());
        m.insert("layers/terrain/deep/10-0-0".into(), "layers/terrain/deep/10-0-0.3333333333333333.pack".into());
        assert_eq!(
            peaks_keys(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &tiles_for(&m)
            )),
            lo
        );
    }

    #[test]
    fn the_heritage_sites_key_names_the_registers_meeting_the_cover() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        unit_inputs(&mut m, "d");
        let reg = |id: &str, keyed: &str, b: [f64; 4]| inputs::inputs::heritage::Register {
            id: id.into(),
            geojson: String::new(),
            toml: String::new(),
            keyed: keyed.into(),
            bbox: Some(b),
        };
        let iceland = [-22.5, 63.8, -21.0, 64.5];
        let japan = [129.0, 31.0, 146.0, 45.0];
        let ins = |regs: &[inputs::inputs::heritage::Register]| {
            BTreeMap::from([("heritage".to_string(), landmarks::heritage::registers_line(regs))])
        };
        // (The line read back as written.)
        let line = landmarks::heritage::registers_line(&[
            reg("is-minjar", "a b", iceland),
            inputs::inputs::heritage::Register { bbox: None, ..reg("empty", "c d", japan) },
        ]);
        assert_eq!(
            landmarks::heritage::parse_registers(&line),
            [
                ("is-minjar".to_string(), "a b".to_string(), Some(iceland)),
                ("empty".to_string(), "c d".to_string(), None)
            ]
        );
        let k = heritage_sites_key(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &ins(&[reg("is-minjar", "a b", iceland), reg("jp-bunkacho", "x y", japan)]),
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ))
        .unwrap();
        // A register on another continent changed, added or removed: the same key.
        assert_eq!(
            heritage_sites_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &ins(&[reg("is-minjar", "a b", iceland), reg("jp-bunkacho", "x z", japan)]),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            )),
            Some(k.clone())
        );
        assert_eq!(
            heritage_sites_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &ins(&[reg("is-minjar", "a b", iceland)]),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            )),
            Some(k.clone())
        );
        // One meeting the cover changed: another; the matches' accepted version too.
        assert_ne!(
            heritage_sites_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &ins(&[reg("is-minjar", "a c", iceland)]),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            )),
            Some(k.clone())
        );
        let mut mm = m.clone();
        mm.insert(
            inputs::inputs::logical(inputs::inputs::heritage_matches::UNIT),
            "sources/inputs/heritage-matches/@index.1111111111111111.json".into(),
        );
        assert_ne!(
            heritage_sites_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &mm,
                &ins(&[reg("is-minjar", "a b", iceland)]),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            )),
            Some(k.clone())
        );
        // Registers that can't be read now, or none accepted: none (the sites wait).
        assert_eq!(
            heritage_sites_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &BTreeMap::from([("heritage".to_string(), "?".to_string())]),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            )),
            None
        );
        m.remove(&inputs::inputs::logical(inputs::inputs::heritage::UNIT));
        assert_eq!(
            heritage_sites_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &ins(&[reg("is-minjar", "a b", iceland)]),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            )),
            None
        );
    }

    #[test]
    fn the_heritage_jobs_key_names_no_seeds() {
        // (docs/inputs.md §6.5.3: the seeds' archive, while the NAS still has it, is read by nothing.)
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert(
            landmarks::heritage::base_logical("d", "heritage-sources"),
            "work/heritage/d/heritage-sources.1111111111111111.json".into(),
        );
        // (Not before the pass's World Heritage sources are made: pass-sets makes the set for an
        // older pass.)
        assert_eq!(
            heritage_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            )),
            None
        );
        let whs = inputs::osmpass::set_name("d", "whs");
        m.insert(whs.clone(), "sources/osm/d/sets/whs.1111111111111111.osm.pbf".into());
        let k = heritage_key(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ))
        .unwrap();
        m.insert(
            "sources/registers/legacy-seeds".into(),
            "sources/registers/legacy-seeds.5555555555555555.tar.zst".into(),
        );
        assert_eq!(
            heritage_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .unwrap(),
            k
        );
        // Its key is the set's, not the filtered planet's.
        m.insert("sources/osm/d/filtered".into(), "sources/osm/d/filtered.2222222222222222.osm.pbf".into());
        assert_eq!(
            heritage_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .unwrap(),
            k
        );
        m.insert(whs, "sources/osm/d/sets/whs.3333333333333333.osm.pbf".into());
        assert_ne!(
            heritage_key(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .unwrap(),
            k
        );
    }

    #[test]
    fn the_chains_wait_for_the_passs_jobs_they_read_to_be_made_again() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("sources/osm/d/pieces/6-28-16".into(), "sources/osm/d/pieces/6-28-16.4444444444444444.osm.pbf".into());
        unit_inputs(&mut m, "d");
        let mut done = Keys::default();
        let steps = |w: &[Work]| w.iter().map(|x| x.step.clone()).collect::<Vec<_>>();
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        heritage_done(&mut m, &mut done, "d", &w[0]);
        assert!(steps(&plan(&c, "d", &m, &done, &BTreeMap::new())).contains(&"heritage".to_string()));
        // No registers accepted (just after the publish), an older pass's heritage-sources there:
        // nothing heritage-related runs, nor is it forecast; the chain done, not the marks either.
        {
            let mut m0 = m.clone();
            m0.remove(&inputs::inputs::logical(inputs::inputs::heritage::UNIT));
            let held = ["heritage-sites", "heritage", "marks", "overlays"];
            let w = plan(&c, "d", &m0, &done, &BTreeMap::new());
            assert!(!steps(&w).iter().any(|s| held.contains(&s.as_str())), "{:?}", steps(&w));
            let left = chains_left(
                &crate::agent::build::KeyCtx::new(&c, "d", &m0, &BTreeMap::new(), None, &TerrainTiles::new(None)),
                &done,
            );
            assert!(!left[1].iter().any(|x| held.contains(&x.step.as_str())), "{:?}", left[2]);
            let mut d0 = done.clone();
            d0.record(
                "heritage",
                &[(
                    "heritage".to_string(),
                    heritage_key(&crate::agent::build::KeyCtx::new(
                        &c,
                        "d",
                        &m0,
                        &std::collections::BTreeMap::new(),
                        None,
                        &crate::agent::tiles::TerrainTiles::default(),
                    ))
                    .unwrap(),
                )],
            );
            let w = plan(&c, "d", &m0, &d0, &BTreeMap::new());
            assert!(!steps(&w).iter().any(|s| held.contains(&s.as_str())), "{:?}", steps(&w));
            // The z6 tiles' wait says why while the pass has no heritage sites: the registers await
            // their first acceptance (with an older heritage-sources there, they don't wait).
            assert_eq!(
                heritage_awaits_acceptance(&crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m0,
                    &BTreeMap::new(),
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                )),
                None
            );
            m0.remove(&landmarks::heritage::base_logical("d", "heritage-sources"));
            assert!(heritage_awaits_acceptance(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m0,
                &BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .is_some_and(|w| w.contains("scenic inputs accept heritage")));
            assert_eq!(
                heritage_awaits_acceptance(&crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &BTreeMap::new(),
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                )),
                None,
                "accepted"
            );
        }
        // The registers' accepted version changed: the heritage sites are made again first, the
        // rest of the chain (an hour and a half on them) only after.
        m.insert(
            inputs::inputs::logical(inputs::inputs::heritage::UNIT),
            "sources/inputs/heritage/@index.ffffffffffffffff.json".into(),
        );
        let w = plan(&c, "d", &m, &done, &BTreeMap::new());
        assert_eq!(w[0].step, "heritage-sites");
        assert!(!steps(&w).contains(&"heritage".to_string()), "{:?}", steps(&w));
        heritage_done(&mut m, &mut done, "d", &w[0]);
        // Likewise the candidates and the hiking routes' ends: a new hikes set, the ends made again
        // first.
        m.insert("work/trailends/d".into(), "work/trailends/d.8888888888888888.json".into());
        m.insert(inputs::osmpass::set_name("d", "hikes"), "sources/osm/d/sets/hikes.1111111111111111.osm.pbf".into());
        assert!(!steps(&plan(&c, "d", &m, &done, &BTreeMap::new())).contains(&"pois".to_string()));
        let ends = trailends_work(&crate::agent::build::PassCtx::default().ctx("d", &m), &done).unwrap();
        done.record(&ends.step, &ends.targets);
        assert!(steps(&plan(&c, "d", &m, &done, &BTreeMap::new())).contains(&"pois".to_string()));
    }

    #[test]
    fn the_landmarks_go_on_beside_the_regions_each_step_once_what_it_reads_is_built() {
        // Two z6 tiles in two terrain z3 tiles (Nuuk 6/22/17 in 3/2/2, Reykjavik 6/28/16 in 3/3/2).
        let d = tempfile::tempdir().unwrap();
        let r = |id: &str, place: &str| Recipe {
            id: id.into(),
            name: id.to_uppercase(),
            outline: vec![format!("place:{place},20")],
        };
        let c = Coverage::fixture(&[r("a", "-21.9,64.13"), r("g", "-51.7,64.18")], None, d.path()).unwrap();
        let mut reach = Reaches { fmt: 1, date: "d".into(), ..Default::default() };
        reach.units.insert(
            "6/28/16".into(),
            Reach { cells: vec![], owned: Some(e7box(-22.0, 64.0, -21.7, 64.16)), long: vec![] },
        );
        reach.units.insert(
            "6/22/17".into(),
            Reach { cells: vec![], owned: Some(e7box(-51.9, 64.1, -51.5, 64.3)), long: vec![] },
        );
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for u in ["6-28-16", "6-22-17"] {
            m.insert(format!("sources/osm/d/pieces/{u}"), format!("sources/osm/d/pieces/{u}.4444444444444444.osm.pbf"));
        }
        unit_inputs(&mut m, "d");
        m.insert("work/trailends/d".into(), "work/trailends/d.8888888888888888.json".into());
        m.insert("work/summits/d".into(), "work/summits/d.aaaaaaaaaaaaaaaa.bin".into());
        let each = c.by_region();
        let plan_with = |m: &BTreeMap<String, String>, done: &Keys, way: Publishing| {
            super::plan(
                &c,
                "d",
                m,
                done,
                &spaced(&BTreeMap::new()),
                Some(&reach),
                &tiles_for(m),
                Publish {
                    each: &each,
                    on_map: &BTreeMap::new(),
                    served: &BTreeMap::new(),
                    since_catalogue: None,
                    held_for: None,
                    held: false,
                    way,
                },
            )
            .work
        };
        let plan = |m: &BTreeMap<String, String>, done: &Keys| plan_with(m, done, Publishing::default());
        let line = |w: &[Work]| {
            w.iter()
                .map(|x| format!("{} {}", x.step, x.targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(",")))
                .collect::<Vec<_>>()
        };
        let mut done = Keys::default();
        let w = plan(&m, &done);
        built_did(&mut done, &w);
        // Before the heritage sites (the z6 tiles wait for them): the candidates already, after the
        // terrain and tree cover.
        let w = plan(&m, &done);
        assert_eq!(
            line(&w),
            [
                "heritage-sites heritage-sites",
                "terrain-hi 6/22/16,6/22/17,6/27/16,6/27/17,6/28/16,6/28/17",
                "trees 6/22/16,6/22/17,6/28/16,6/28/17",
                "pois 6/22/17,6/28/16"
            ]
        );
        heritage_done(&mut m, &mut done, "d", &w[0]);
        // The heritage sites made: the rest of the heritage chain too, beside the candidates, both
        // after the regions' work.
        let w = plan(&m, &done);
        assert_eq!(
            line(&w),
            [
                "terrain-hi 6/22/16,6/22/17",
                "terrain-hi 6/27/16,6/27/17,6/28/16,6/28/17",
                "trees 6/22/16,6/22/17,6/28/16,6/28/17",
                "pois 6/22/17,6/28/16",
                "heritage heritage"
            ]
        );
        // One z6 tile's candidates made: the items' facts wait for the other's (they read them all).
        done.record("pois", &[w[3].targets[0].clone()]);
        m.insert("work/pois/6-22-17".into(), "work/pois/6-22-17.9999999999999999.json".into());
        let w = plan(&m, &done);
        assert_eq!(line(&w)[3..], ["pois 6/28/16", "heritage heritage"]);
        // All made: the items' facts; the peaks only once no terrain-hi or terrain-lo work is left
        // anywhere (with no record yet they wait for every lo pack the coverage wants: Nuuk's
        // 3/2/2 built isn't enough while Reykjavik's terrain isn't).
        done.record("pois", &[w[3].targets[0].clone()]);
        m.insert("work/pois/6-28-16".into(), "work/pois/6-28-16.9999999999999999.json".into());
        let w = plan(&m, &done);
        assert_eq!(line(&w)[2..], ["trees 6/22/16,6/22/17,6/28/16,6/28/17", "items items", "heritage heritage"]);
        terrain_did(&mut m, &mut done, &w[0]);
        let w = plan(&m, &done);
        assert_eq!(w[0].step, "terrain-lo");
        terrain_did(&mut m, &mut done, &w[0]);
        let w = plan(&m, &done);
        assert_eq!(line(&w).last().unwrap(), "heritage heritage");
        assert!(!w.iter().any(|x| x.step == "peaks"), "{:?}", line(&w));
        // The landmark points wait for the peaks, the items' facts and the heritage chain; the
        // overlays for the last z6 tile.
        let rest: Vec<Work> = w.iter().filter(|x| matches!(x.step.as_str(), "items" | "heritage")).cloned().collect();
        for x in &rest {
            done.record(&x.step, &x.targets);
        }
        let marks = |m: &BTreeMap<String, String>, done: &Keys| {
            plan(m, done)
                .into_iter()
                .filter(|x| matches!(x.step.as_str(), "marks" | "overlays"))
                .map(|x| x.step)
                .collect::<Vec<_>>()
        };
        assert!(marks(&m, &done).is_empty(), "Reykjavik's peaks are still to come");
        while let Some(t) = plan(&m, &done).into_iter().find(|x| x.step == "terrain-hi" || x.step == "terrain-lo") {
            terrain_did(&mut m, &mut done, &t);
        }
        let peaks = plan(&m, &done).into_iter().find(|x| x.step == "peaks").unwrap();
        assert_eq!(peaks.targets.len(), 2, "both z6 tiles' at once");
        done.record("peaks", &peaks.targets);
        assert_eq!(marks(&m, &done), ["marks"]);
        // Gated by time while z6 tiles build: the points at most hourly, the overlays every 6 h (their
        // keys as they were: only when they're planned changes).
        let gated = |m: &BTreeMap<String, String>, done: &Keys, way: Publishing| {
            plan_with(m, done, way)
                .into_iter()
                .filter(|x| matches!(x.step.as_str(), "marks" | "overlays"))
                .map(|x| (x.step, x.targets[0].1.clone()))
                .collect::<Vec<_>>()
        };
        let way = |marks: u64, overlays: u64| Publishing {
            since_marks: Some(marks),
            since_overlays: Some(overlays),
            ..Default::default()
        };
        // (The pass's heritage job's outputs, which the overlays wait for.)
        let src = landmarks::markconv::heritage_source("d");
        for s in ["layer-heritage", "details-heritage", "props-heritage"] {
            m.insert(format!("{src}/{s}"), format!("{src}/{s}.1313131313131313.json"));
        }
        assert!(plan_with(&m, &done, way(0, 0)).iter().any(|x| x.step == "unit"), "units still build");
        assert!(gated(&m, &done, way(MARKS_EVERY_S - 1, 0)).is_empty());
        let due = gated(&m, &done, way(MARKS_EVERY_S, 0));
        assert_eq!(due, gated(&m, &done, Publishing::default()));
        assert_eq!(due[0].0, "marks");
        done.record("marks", &[("marks".into(), due[0].1.clone())]);
        m.insert(landmarks::markconv::HERITAGE_DOTS.into(), "global/marks/dots.1212121212121212.json".into());
        // A z6 tile committed after the marks (they're stale again: here, recorded on older inputs):
        // the overlays still on their own gate, from the dots as recorded.
        let fresh = due[0].1.clone();
        done.record("marks", &[("marks".into(), "older".into())]);
        m.insert("base/6-28-16".into(), "base/6-28-16.abababababababab.sect".into());
        assert_eq!(gated(&m, &done, way(MARKS_EVERY_S, 0)).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["marks"]);
        assert!(gated(&m, &done, way(0, OVERLAYS_EVERY_S - 1)).is_empty());
        assert_eq!(
            gated(&m, &done, way(0, OVERLAYS_EVERY_S)).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
            ["overlays"]
        );
        done.record("marks", &[("marks".into(), fresh)]);
        let due = gated(&m, &done, way(0, OVERLAYS_EVERY_S));
        assert_eq!(due.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["overlays"]);
        assert_eq!(due, gated(&m, &done, Publishing::default()));
        // (Task #529) The checklist sizes them as planned: everything before them built, the
        // points recorded and the overlays not, a run of the overlays left; recorded, none.
        let left = |done: &Keys| {
            let l = checklist(&c, "d", &m, done, &spaced(&BTreeMap::new()), false);
            let left = |s: &str| l.iter().flat_map(|x| x.items.iter()).find(|i| i.step == s).unwrap().left;
            (left("marks"), left("overlays"))
        };
        assert_eq!(left(&done), (Some(0), Some(1)));
        done.record("overlays", &[("overlays".into(), due[0].1.clone())]);
        assert_eq!(left(&done), (Some(0), Some(0)));
    }

    /// The steps gated by time: when each last ran, as its recorded key changed; its gate open
    /// when idle, not known, or its time is up.
    #[test]
    fn the_gated_steps_runs_are_seen_by_their_keys() {
        let mut r = LastCatalogue::default();
        let mut done = Keys::default();
        done.record("marks", &[("marks".into(), "k1".into())]);
        assert!(r.observe(&done, 100));
        // (Already there as the record began: when it ran isn't known.)
        assert_eq!(r.since("marks", 200), None);
        assert!(!r.observe(&done, 150));
        done.record("marks", &[("marks".into(), "k2".into())]);
        assert!(r.observe(&done, 300));
        assert_eq!(r.since("marks", 400), Some(100));
        assert_eq!(r.since("overlays", 400), None);
        // Its record dropped (a prune, a redo): not a run.
        done.lo.remove("marks");
        assert!(r.observe(&done, 500));
        assert_eq!(r.since("marks", 600), Some(300));
        done.record("marks", &[("marks".into(), "k2".into())]);
        r.observe(&done, 700);
        assert_eq!(r.since("marks", 800), Some(100));
        // Kept across a restart.
        let back: LastCatalogue = serde_json::from_slice(&serde_json::to_vec(&r).unwrap()).unwrap();
        assert_eq!(back.since("marks", 800), Some(100));
        assert!(gate_open(false, None, 10) && gate_open(true, Some(0), 10) && gate_open(false, Some(10), 10));
        assert!(!gate_open(false, Some(9), 10));
    }

    #[test]
    fn the_low_zooms_go_when_idle_at_once_and_when_busy_at_their_cadence() {
        // A virtual clock: the low zooms last made at 1000.
        let low_at = 1000;
        let since = |now: u64| Some(now - low_at);
        // Idle (nothing else queued): planned at once, a minute after they were last made.
        assert!(low_gate(false, true, false, since(1060)));
        // Busy: not until LOW_EVERY_S has passed.
        assert!(!low_gate(false, false, false, since(1060)));
        assert!(!low_gate(false, false, false, since(low_at + LOW_EVERY_S - 1)));
        assert!(low_gate(false, false, false, since(low_at + LOW_EVERY_S)));
        // Busy, half the lo packs stale: planned now.
        assert!(low_gate(false, false, true, since(1060)));
        // The last region (everything built): planned now; never made: now.
        assert!(low_gate(true, false, false, since(1060)) && low_gate(false, false, false, None));
    }

    /// The names' to-do lists: daily while z6 tiles build, after any catalogue when none's left.
    #[test]
    fn the_names_to_do_runs_daily_or_when_idle() {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        for u in [inputs::inputs::translations::UNIT, inputs::inputs::descriptions::UNIT] {
            m.insert(inputs::inputs::logical(u), format!("sources/inputs/{u}/@index.1111111111111111.json"));
        }
        let mut done = Keys::default();
        let w = names_todo_work(Some("a"), &m, &done, None, false).unwrap();
        done.record("names-todo", &w.targets);
        assert!(names_todo_work(Some("a"), &m, &done, None, true).is_none(), "made for these inputs");
        assert!(names_todo_work(Some("b"), &m, &done, Some(NAMES_TODO_EVERY_S - 1), false).is_none());
        let k = names_todo_work(Some("b"), &m, &done, Some(NAMES_TODO_EVERY_S), false).unwrap().targets;
        assert_eq!(names_todo_work(Some("b"), &m, &done, Some(0), true).unwrap().targets, k, "the key by content");
        // A catalogue that changed none of what it reads (landmarks::namestodo::inputs_key): the same key.
        let mut cat = store::catalogue::Catalogue { n: 1, units: vec!["6/1/1".into()], ..Default::default() };
        let add = |cat: &mut store::catalogue::Catalogue, l: &str, c: &str| {
            cat.files.insert(l.into(), store::catalogue::FileRef { file: c.into(), ..Default::default() });
        };
        add(&mut cat, "base/6-1-1", "base/6-1-1.1111111111111111.sect");
        cat.base.insert("6/1/1".into(), "base/6-1-1".into());
        add(&mut cat, "global/roaden/6-1-1", "global/roaden/6-1-1.2222222222222222.json");
        let k1 = landmarks::namestodo::inputs_key(&cat);
        let mut later = cat.clone();
        later.n = 2;
        add(&mut later, "layers/depth/hi/6-1-1", "layers/depth/hi/6-1-1.3333333333333333.pack");
        assert_eq!(landmarks::namestodo::inputs_key(&later), k1, "depth alone: the lists as they are");
        add(&mut later, "global/roaden/6-1-1", "global/roaden/6-1-1.4444444444444444.json");
        assert_ne!(landmarks::namestodo::inputs_key(&later), k1, "a unit's own roads changed");
        let mut more = cat.clone();
        add(&mut more, "base/6-1-1", "base/6-1-1.5555555555555555.sect");
        assert_ne!(landmarks::namestodo::inputs_key(&more), k1, "a base pack changed");
    }

    /// The road index is keyed on each z6 tile's road ids by content (a z6 tile without them: its road
    /// values), what its job reads.
    #[test]
    fn the_road_index_is_keyed_on_the_road_ids() {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("global/roads/6-28-16".into(), "global/roads/6-28-16.1111111111111111.sect".into());
        m.insert("global/roads/6-29-16".into(), "global/roads/6-29-16.2222222222222222.sect".into());
        m.insert("global/roadids/6-29-16".into(), "global/roadids/6-29-16.3333333333333333.sect".into());
        let r = roadunits_reads(&m);
        let names: Vec<&str> = r.iter().map(|x| x.2.as_str()).collect();
        assert_eq!(
            names,
            ["global/roads/6-28-16.1111111111111111.sect", "global/roadids/6-29-16.3333333333333333.sect"]
        );
        let key = |m: &BTreeMap<String, String>| {
            remaining(&Keys::default(), |d| {
                roads_chain(
                    &crate::agent::build::KeyCtx::new(
                        &buildstore::coverage::Coverage::default(),
                        "d",
                        m,
                        &std::collections::BTreeMap::new(),
                        None,
                        &crate::agent::tiles::TerrainTiles::default(),
                    ),
                    d,
                )
            })
            .into_iter()
            .find(|w| w.step == "roadunits")
            .unwrap()
            .targets[0]
                .1
                .clone()
        };
        let k = key(&m);
        // Road values made again with the same roads: the same ids, the same key.
        m.insert("global/roads/6-29-16".into(), "global/roads/6-29-16.4444444444444444.sect".into());
        assert_eq!(key(&m), k);
        m.insert("global/roadids/6-29-16".into(), "global/roadids/6-29-16.5555555555555555.sect".into());
        assert_ne!(key(&m), k);
    }

    /// The 3D buildings' sources as agent::theplan's input_digests has them: every z6 tile within 1 km of
    /// `c` reading something (its digest `d`), and their rows.
    fn bld_inputs(c: &Coverage, d: &str) -> BTreeMap<String, String> {
        let mut inputs = BTreeMap::from([
            ("bld-release".to_string(), bld::buildtiles::TEST_RELEASE.to_string()),
            ("bld-key".to_string(), bld::buildtiles::TEST_RELEASE.to_string()),
        ]);
        for x in 0..64u32 {
            for y in 0..64u32 {
                if c.meets_rect(codecs::hipack::grow(codecs::hipack::tile_bounds(6, x, y), 1.0)) {
                    inputs.insert(format!("bldprep 6/{x}/{y}"), format!("{d}{x}{y}"));
                    inputs.insert(format!("bldprep-rows 6/{x}/{y}"), "1000".into());
                }
            }
        }
        inputs
    }

    fn by_spatial(t: &str) -> BldRank {
        (0, spatial_order(TileId::parse(t).unwrap()))
    }

    #[test]
    fn the_3d_buildings_targets_and_keys() {
        // Reykjavik's 20 km circle: within 1 km of z6 tiles 6/28/16 and 6/28/17 (its southern
        // edge), meeting 6/28/16 alone.
        let c = cov();
        let m: BTreeMap<String, String> = BTreeMap::new();
        let inputs = bld_inputs(&c, "a");
        let tt = bld_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &inputs,
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ));
        let names = |v: &[(String, String)]| v.iter().map(|t| t.0.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(&tt.prep),
            names(
                &bld_targets(&crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &inputs,
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ))
                .prep
            ),
            "the same each time"
        );
        assert!(names(&tt.prep).contains(&"6/28/16".to_string()));
        assert!(names(&tt.tiles).iter().all(|t| names(&tt.prep).contains(t)), "every tile prepared");
        assert!(tt.prep.len() >= tt.tiles.len());
        // No sources asked about, or none readable now: no bldprep target. (Its tiles still known.)
        assert!(bld_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &BTreeMap::new(),
            None,
            &crate::agent::tiles::TerrainTiles::default()
        ))
        .prep
        .is_empty());
        assert_eq!(
            bld_targets(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &BTreeMap::from([("bld-release".to_string(), "?".to_string())]),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .tiles
            .len(),
            tt.tiles.len()
        );
        // A source file fetched for a tile changes its bldprep key alone.
        let mut more = inputs.clone();
        more.insert("bldprep 6/28/16".into(), "b".into());
        let t2 = bld_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &more,
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ));
        for ((t, k), (_, k2)) in tt.prep.iter().zip(&t2.prep) {
            assert_eq!(k == k2, t != "6/28/16", "{t}");
        }
        // A tile's normalized file, or a neighbour's, changes its bldtiles key; a file further
        // away doesn't.
        let tile = tt.tiles[0].0.clone();
        let u = TileId::parse(&tile).unwrap();
        for (l, changes) in [
            (bld::bld::work_logical(u.x, u.y), true),
            (bld::bld::work_logical(u.x + 1, u.y + 1), true),
            (bld::bld::work_logical(u.x + 2, u.y), false),
        ] {
            let mut m2 = m.clone();
            m2.insert(l.clone(), format!("{l}.0123456789abcdef.sect"));
            let k2 = bld_targets(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m2,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ))
            .tiles
            .iter()
            .find(|t| t.0 == tile)
            .unwrap()
            .1
            .clone();
            assert_eq!(k2 != tt.tiles[0].1, changes, "{l}");
        }
        // So does the coverage's country there (the fill's fits go by it).
        let mut c2 = c.clone();
        c2.shapes[0].country = "IS".into();
        assert_ne!(
            bld_targets(&crate::agent::build::KeyCtx::new(
                &c2,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .tiles[0]
                .1,
            tt.tiles[0].1
        );
        assert_eq!(
            bld_targets(&crate::agent::build::KeyCtx::new(
                &c2,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .prep,
            tt.prep,
            "not what bldprep reads"
        );
    }

    /// A depth source over the sea off Reykjavik (`cov`): a coarse grid over the z3 tile, and a fine
    /// one over a z6 tile near the coverage.
    fn depth_sources() -> Vec<terrain::depth::grids::DepthSource> {
        let g = |bbox: [f64; 4], zoom: u8| terrain::depth::grids::Grid {
            bbox,
            zoom,
            file: store::nasfs::NasPath::local_for_test("/r/g.tif"),
            low_file: None,
            packed: None,
        };
        let s = |code: u8, grids| terrain::depth::grids::DepthSource {
            id: format!("s{code}"),
            code,
            lake: false,
            band_m: 0.0,
            intertidal: false,
            datum_exact: true,
            rivers: false,
            lakes: false,
            estimated: false,
            label: "S".into(),
            datum: "MSL".into(),
            notice: None,
            grids,
            pin: format!("s{code} d{code}"),
            made: None,
        };
        vec![s(1, vec![g([-45.0, 40.9, 0.0, 66.5], 8)]), s(2, vec![g([-22.4, 63.9, -21.6, 64.3], 13)])]
    }

    /// A region with no land (a sea zone, the high seas) is a target of the depth alone: the depth's
    /// tiles meet it, no other step's coverage does (no z6 tile of terrain, slope, tree cover or the
    /// buildings', and no z6 tile, which `reach` keeps by `meets_rect` too).
    #[test]
    fn a_region_with_no_land_targets_only_the_depth() {
        let ring = vec![
            [-300_000_000, 550_000_000],
            [-250_000_000, 550_000_000],
            [-250_000_000, 600_000_000],
            [-300_000_000, 600_000_000],
        ];
        let sea = buildstore::coverage::Shape::new("zone: eez:1".into(), vec![ring.clone()], 0.0);
        let c = Coverage { shapes: Vec::new(), depth_only: vec![sea] };
        let (lo, _) = depth_tiles(&c, &depth_sources());
        assert!(!lo.is_empty());
        assert!((0..64u32).all(|x| (0..64u32).all(|y| !c
            .meets_rect(codecs::hipack::grow(codecs::hipack::tile_bounds(6, x, y), roadcore::geo::NEAR_COVERAGE_KM)))));
        assert!(bld_tiles(&c, false).is_empty());
        // Through the stored geometry: a region of water alone goes to `depth_only`.
        let g = inputs::inputs::regions::stored::Geometry {
            id: "zone".into(),
            osm: "2026-09-28".into(),
            shapes: vec![inputs::inputs::regions::stored::Shape {
                from: "eez:1".into(),
                country: String::new(),
                tolerance_m: 0,
                rings: vec![ring],
                water: true,
            }],
            relations: vec![],
            ways: vec![],
        };
        let back = inputs::inputs::regions::stored::Geometry::decode(&g.encode()).unwrap();
        let cov = inputs::inputs::regions::read::coverage_of(&[back]);
        assert!(cov.shapes.is_empty() && cov.depth_only.len() == 1);
    }

    /// A z6 tile's depth is keyed on the water at the zooms it composes: a lake the basemap draws
    /// only at z13 (the fine source's zoom) re-keys that tile alone; one at z14, finer than any
    /// source there, re-keys nothing; one at z8 its assembly and the z6 tiles whose coarse levels
    /// reach it (within two z8 tiles).
    #[test]
    fn a_depth_tile_is_keyed_on_its_water_to_its_sources_zoom() {
        use codecs::terrain_water::{tests::square, Kind, Poly, WaterSource};
        struct Lakes(Vec<(u8, u32, u32)>);
        impl WaterSource for Lakes {
            fn polys(&self, z: u8, x: u32, y: u32) -> anyhow::Result<Vec<Poly>> {
                let mut v = vec![square(Kind::Sea, 0, 0.0, 0.0, 256.0, 10.0)];
                if self.0.contains(&(z, x, y)) {
                    v.push(square(Kind::Lake, 7, 100.0, 100.0, 140.0, 130.0));
                }
                Ok(v)
            }
            fn pin(&self) -> String {
                "w".into()
            }
        }
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert(inputs::inputs::logical(inputs::inputs::sources::UNIT), "x".into());
        m.insert(
            "layers/basemap/world-2026-09-28".into(),
            "layers/basemap/world-2026-09-28.0101010101010101.pmtiles".into(),
        );
        let pin = terrain::terrain_pack::water_source_pin(&m).unwrap();
        let reads = depth_water_reads(&c, &depth_sources());
        let keys = |src: &Lakes| {
            let mut idx = codecs::terrain_water::make_idx(src, None, &reads, &|_, _| {}).unwrap();
            idx.pin = pin.clone();
            let mut tiles = TerrainTiles::new(None);
            tiles.hold_depth("x", depth_sources());
            let mut m = m.clone();
            let name = format!("{}.0202020202020202.json", codecs::terrain_water::idx_logical(&pin));
            m.insert(codecs::terrain_water::idx_logical(&pin), name.clone());
            tiles.hold_water(&name, idx);
            let dt = depth_targets(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &tiles,
            ))
            .unwrap();
            assert!(dt.unknown.is_empty());
            let all: BTreeMap<String, String> = dt
                .lo
                .into_iter()
                .map(|(t, k)| (format!("lo {t}"), k))
                .chain(dt.hi.into_iter().map(|(t, k)| (format!("hi {t}"), k)))
                .collect();
            all
        };
        let a = keys(&Lakes(Vec::new()));
        // (A lake in the middle of z6 tile 28/16, away from its neighbours' rings.)
        let (x, y) = (28u32, 16u32);
        let b = keys(&Lakes(vec![(13, x * 128 + 64, y * 128 + 64)]));
        let changed: Vec<&String> = a.keys().filter(|t| a[*t] != b[*t]).collect();
        assert_eq!(changed, [&format!("hi 6/{x}/{y}")]);
        // Finer than the sources there (z13): not read, nothing re-keyed.
        assert_eq!(a, keys(&Lakes(vec![(14, x * 256 + 128, y * 256 + 128)])));
        // z6–8: the assembly's, and the z6 tiles' within two z8 tiles (28/17's reach only row 66).
        let b = keys(&Lakes(vec![(8, x * 4 + 1, y * 4 + 1)]));
        let changed: Vec<&String> = a.keys().filter(|t| a[*t] != b[*t]).collect();
        assert_eq!(changed, ["hi 6/28/16", &format!("lo 3/{}/{}", x >> 3, y >> 3)]);
    }

    /// A z6 tile's water reaches a zoom from z9 when a source of it meets the tile within its
    /// blocks' margin at that zoom, past the key's 2 km too: a z9 grid 0.06° east of tile 28/16
    /// (about 2.8 km at 65°N, within z9's 32-px margin of 0.088° but not z10's 0.044°) adds z9's
    /// tiles and ring alone to z6–8's, which it reads whatever its sources (its coarse levels: its
    /// tiles and two rings).
    #[test]
    fn a_depth_tiles_water_follows_its_blocks_margin() {
        let mut src = depth_sources().remove(1);
        src.grids[0].bbox = [-16.815, 65.0, -16.5, 65.5];
        src.grids[0].zoom = 9;
        let w = depth_hi_water(&[src], (28, 16));
        let at = |z: u8| w.iter().filter(|t| t.0 == z).count();
        assert_eq!((at(6), at(7), at(8)), (5 * 5, 6 * 6, 8 * 8));
        assert_eq!(at(9), 10 * 10, "z9's 8 × 8 tiles and the ring");
        assert_eq!(w.len(), 25 + 36 + 64 + 100);
    }

    /// A z6 tile under a z14 grid reads z14 alone of the fine zooms (its grid's: z9–13 are the
    /// means of it, task #804), its tiles and ring once: ~67k tiles, listed without a scan per tile
    /// (the plan lists them for every such tile each round).
    #[test]
    fn a_depth_tiles_water_to_z14_is_listed_once_each() {
        let mut src = depth_sources().remove(1);
        src.grids[0].bbox = [-23.0, 64.9, -16.5, 66.7];
        src.grids[0].zoom = 14;
        let t0 = std::time::Instant::now();
        let w = depth_hi_water(&[src], (28, 16));
        eprintln!("depth_hi_water to z14: {} tiles in {:?}", w.len(), t0.elapsed());
        let ring: usize = ((1usize << (14 - 6)) + 2).pow(2);
        assert_eq!(w.len(), 25 + 36 + 64 + ring);
    }

    /// A z6 tile under a z16 grid alone (a chart's) reads z14's water, which its z15–16 are drawn
    /// from, though it composes no z14 (task #804 review: it listed none, so a change of the
    /// basemap's water there left its key as it was).
    #[test]
    fn a_depth_tile_of_z16_alone_reads_z14s_water() {
        let mut src = depth_sources().remove(1);
        src.grids[0].bbox = [-23.0, 64.9, -16.5, 66.7];
        src.grids[0].zoom = 16;
        assert_eq!(depth_hi_zooms(std::slice::from_ref(&src), (28, 16)), [16]);
        let w = depth_hi_water(&[src], (28, 16));
        assert_eq!(w.iter().filter(|k| k.0 == 14).count(), ((1usize << (14 - 6)) + 2).pow(2));
        assert!(w.iter().all(|k| k.0 <= 14));
    }

    /// A z6 tile at the date line composes its coarse levels' ring across it (the map's fallback
    /// takes an ancestor's neighbours east–west): its water and sources keys reach the far column.
    #[test]
    fn a_depth_tile_at_the_date_line_reads_across_it() {
        let w = depth_hi_water(&[], (0, 20));
        for (z, far) in [(6u8, 63u32), (7, 127), (8, 255)] {
            assert!(w.iter().any(|t| t.0 == z && t.1 == far), "z{z}'s far column");
        }
        let boxes = depth_hi_box_read((0, 20));
        assert_eq!(boxes.len(), 2);
        assert!(boxes[1][0] < 180.0 && boxes[1][2] > 179.9, "{:?}", boxes[1]);
        assert_eq!(depth_hi_box_read((28, 16)).len(), 1);
    }

    /// A z6 tile's key names the sources its blocks read: its coarse levels' reach the ring of z6
    /// tiles around it and z6's 32-px margin (0.70°), so a grid 0.6° past the ring east of tile
    /// 28/16 re-keys it when it changes; one 0.8° past it doesn't.
    #[test]
    fn a_depth_tiles_key_names_the_sources_in_its_blocks_margin() {
        let mut fine = depth_sources().remove(1);
        fine.grids[0].bbox = [-10.65, 65.0, -10.0, 65.5];
        fine.grids[0].zoom = 9;
        let mut far = fine.clone();
        far.grids[0].bbox = [-10.45, 65.0, -10.0, 65.5];
        let read = |s: &terrain::depth::grids::DepthSource| {
            depth_hi_box_read((28, 16)).iter().any(|&b| s.meeting(b).next().is_some())
        };
        assert!(read(&fine));
        assert!(!read(&far));
    }

    #[test]
    fn the_polar_chain() {
        // A region at the South Pole (30 km round it): the four blocks there and their root.
        let d = tempfile::tempdir().unwrap();
        let c = Coverage::fixture(
            &[Recipe { id: "p".into(), name: "P".into(), outline: vec!["place:0,-89.99,30".into()] }],
            None,
            d.path(),
        )
        .unwrap();
        let m: BTreeMap<String, String> = BTreeMap::new();
        let tiles = TerrainTiles::new(None);
        let pt = polar_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles,
        ))
        .unwrap();
        let ts: Vec<&str> = pt.terrain.iter().map(|t| t.0.as_str()).collect();
        assert_eq!(ts, ["s/4/7/7", "s/4/8/7", "s/4/7/8", "s/4/8/8"]);
        assert_eq!(pt.root.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["s"]);
        // The terrain first; the shading of a block once its and its neighbours' terrain is done.
        let mut done = Keys::default();
        let steps = |w: &[Work]| w.iter().map(|x| x.step.clone()).collect::<Vec<_>>();
        let w = polar_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &done,
        );
        assert_eq!(steps(&w), ["polar-terrain"]);
        done.record("polar-terrain", &w[0].targets[..3]);
        assert_eq!(
            steps(&polar_work(
                &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
                &done
            )),
            ["polar-terrain"],
            "each neighbour of the pole's"
        );
        done.record("polar-terrain", &w[0].targets);
        // (Its terrain packs made: the shading's and root's keys read them.)
        let mut m2 = m.clone();
        for t in &ts {
            let (pole, b) = terrain::polar::parse_target(t).unwrap();
            let l = terrain::polar::block_logical("terrain", pole, b);
            m2.insert(l.clone(), format!("{l}.0404040404040404.pack"));
        }
        let w = polar_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m2, &std::collections::BTreeMap::new(), None, &tiles),
            &done,
        );
        assert_eq!(steps(&w), ["polar-slope"]);
        assert_eq!(w[0].targets.len(), 4);
        chain_keys_derived(&c, &m2, &BTreeMap::new(), &tiles, &w);
        chain_keys_derived(
            &c,
            &m2,
            &BTreeMap::new(),
            &tiles,
            &polar_work(
                &crate::agent::build::KeyCtx::new(&c, "d", &m2, &std::collections::BTreeMap::new(), None, &tiles),
                &Keys::default(),
            ),
        );
        // A terrain pack waiting to be merged holds its neighbours' shading.
        let mut handed = done.clone();
        handed.handed.insert(terrain::polar::block_logical("terrain", roadcore::polar::Pole::South, (7, 7)));
        assert!(polar_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m2, &std::collections::BTreeMap::new(), None, &tiles),
            &handed
        )
        .is_empty());
        done.record("polar-slope", &w[0].targets);
        let w = polar_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m2, &std::collections::BTreeMap::new(), None, &tiles),
            &done,
        );
        assert_eq!(steps(&w), ["polar-root"]);
        chain_keys_derived(&c, &m2, &BTreeMap::new(), &tiles, &w);
        done.record("polar-root", &w[0].targets);
        assert!(polar_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m2, &std::collections::BTreeMap::new(), None, &tiles),
            &done
        )
        .is_empty());
        assert!(remaining(&done, |d| polar_next(
            &crate::agent::build::KeyCtx::new(&c, "d", &m2, &std::collections::BTreeMap::new(), None, &tiles),
            d
        ))
        .is_empty());
        // A block's terrain made again: its and its neighbours' shading, and the root, go again.
        let mut m3 = m2.clone();
        let l = terrain::polar::block_logical("terrain", roadcore::polar::Pole::South, (7, 7));
        m3.insert(l.clone(), format!("{l}.0505050505050505.pack"));
        let w = polar_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m3, &std::collections::BTreeMap::new(), None, &tiles),
            &done,
        );
        assert_eq!(steps(&w), ["polar-slope"]);
        assert_eq!(w[0].targets.len(), 4, "the pole's blocks are each other's neighbours");
        // A region nowhere near a pole: none.
        assert!(polar_targets(&crate::agent::build::KeyCtx::new(
            &cov(),
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles
        ))
        .unwrap()
        .terrain
        .is_empty());
    }

    /// The lakes' estimates follow the coverage (task #959): with a source the lake-depth step makes
    /// declared, every z6 tile near the coverage is its target, run before the depth; a pack made
    /// becomes the source's grids where the depth plans, a depth target reading it waits for it and
    /// is keyed on it; a tile the coverage left is a "none" target dropping its packs.
    #[test]
    fn the_lakes_estimates_follow_the_coverage() {
        let c = cov();
        let none: BTreeMap<String, String> = BTreeMap::new();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert(inputs::inputs::logical(inputs::inputs::sources::UNIT), "x".into());
        m.insert(
            "layers/basemap/world-2026-09-28".into(),
            "layers/basemap/world-2026-09-28.0101010101010101.pmtiles".into(),
        );
        let mut est = depth_sources().remove(1);
        (est.id, est.code, est.lake, est.estimated, est.grids) = ("globathy".into(), 14, true, true, Vec::new());
        est.made = Some(terrain::depth::lakes::Method::Globathy);
        est.pin = "globathy g".into();
        let sources = vec![depth_sources().remove(0), est];
        let mut tiles = TerrainTiles::new(None);
        tiles.hold_depth_in(&m, sources.clone());
        let x = |m: &BTreeMap<String, String>, tiles: &TerrainTiles| {
            depth_targets(&KeyCtx::new(&c, "d", m, &none, None, tiles)).unwrap()
        };
        let pieces: BTreeSet<String> =
            coverage_tiles(&c).into_values().flatten().map(|(a, b)| format!("6/{a}/{b}")).collect();
        let dt = x(&m, &tiles);
        assert_eq!(dt.lakes.iter().map(|t| t.0.clone()).collect::<BTreeSet<_>>(), pieces);
        let w = depth_work(&KeyCtx::new(&c, "d", &m, &none, None, &tiles), &Keys::default());
        assert_eq!(w[0].step, "lake-depth");
        assert_eq!(w[0].targets.len(), pieces.len());
        chain_keys_derived(&c, &m, &none, &tiles, &w[..1]);
        // A pack made: the source's grid there, a depth target reading it, keyed on it.
        let t6 = TileId::parse(pieces.first().unwrap()).unwrap();
        // Its terrain hi packs being made (a region just added): it waits for them, not run before.
        let mut left = Left::default();
        left.set("terrain-hi", [t6.slash()]);
        let w = depth_work_in(&KeyCtx::new(&c, "d", &m, &none, None, &tiles), &Keys::default(), &mut left);
        let held: Vec<&String> =
            w.iter().filter(|w| w.step == "lake-depth").flat_map(|w| &w.targets).map(|t| &t.0).collect();
        assert!(!held.contains(&&t6.slash()) && held.len() < pieces.len(), "{held:?}");
        // Until its lake-depth target is first made, GC keeps the depth packs of its tile and ring
        // (those its sources' indexes gave depth targets before), not after.
        let kept = |done: &Keys| depth_kept(&c, &m, &tiles, done, 0).unwrap().hi;
        let before = kept(&Keys::default());
        assert!(terrain::depth::lakes::ring((t6.x, t6.y)).iter().all(|t| before.contains(t)));
        let mut made = Keys::default();
        made.lake_depth = pieces.iter().map(|p| (p.clone(), "k".to_string())).collect();
        assert!(!kept(&made).contains(&(t6.x, t6.y)), "no source gives it a depth target");
        let l = terrain::depth::lakes::logical("globathy", (t6.x, t6.y));
        m.insert(l.clone(), format!("{l}.0404040404040404.tar"));
        tiles.hold_depth_in(&m, sources.clone());
        let s = tiles.depth(&m).unwrap();
        assert_eq!(s[1].grids.len(), 1);
        assert_eq!(s[1].grids[0].zoom, terrain::depth::lakes::GLOBATHY_Z);
        let key_of = |m: &BTreeMap<String, String>, tiles: &TerrainTiles| {
            let k = KeyCtx::new(&c, "d", m, &none, None, tiles);
            super::super::idents::lake_packs(&t6.slash(), &k).unwrap().join("\n")
        };
        let lines = key_of(&m, &tiles);
        assert_eq!(lines, format!("{l}={l}.0404040404040404.tar"));
        // (An assembly reads it too: its z3 tile's.)
        let q = format!("3/{}/{}", t6.x >> 3, t6.y >> 3);
        let k = KeyCtx::new(&c, "d", &m, &none, None, &tiles);
        assert_eq!(super::super::idents::lake_packs(&q, &k).unwrap(), vec![lines.clone()]);
        let mut m2 = m.clone();
        m2.insert(l.clone(), format!("{l}.0505050505050505.tar"));
        tiles.hold_depth_in(&m2, sources.clone());
        assert_ne!(key_of(&m2, &tiles), lines, "a pack made again re-keys what reads it");
        // While its lake-depth targets are left, the depth target waits for them.
        let w = depth_work(&KeyCtx::new(&c, "d", &m2, &none, None, &tiles), &Keys::default());
        assert!(w.iter().all(|w| w.step == "lake-depth"), "{:?}", w.iter().map(|w| &w.step).collect::<Vec<_>>());
        // The coverage gone from that tile: its packs dropped by a "none" target.
        let far = Coverage::default();
        let k = KeyCtx::new(&far, "d", &m2, &none, None, &tiles);
        let dt = depth_targets(&k).unwrap();
        assert_eq!(dt.lakes, vec![(t6.slash(), super::super::steps::none_key("lake-depth", &t6.slash()).unwrap())]);
        // Task #1474: a tile left with only its record of what it asked of the terrain (no lake,
        // so no pack) is a "none" target too: its run drops the record.
        let mut m3 = m.clone();
        m3.remove(&l);
        let rec = buildstore::asked::target_logical("lake-depth", &t6.slash());
        m3.insert(rec.clone(), format!("{rec}.0606060606060606.json.zst"));
        tiles.hold_depth_in(&m3, sources.clone());
        let dt = depth_targets(&KeyCtx::new(&far, "d", &m3, &none, None, &tiles)).unwrap();
        assert_eq!(dt.lakes, vec![(t6.slash(), super::super::steps::none_key("lake-depth", &t6.slash()).unwrap())]);
        assert!(super::super::steps::saves("lake-depth", &t6.slash(), &rec));
    }

    /// Task #982: only a depth target whose tiles meet an enclosed sea waits for the water step and
    /// the terrain's lo packs its surface is read from (steps::Read::Built, worked out by the
    /// planner); the rest go on while those are made again (the depth layer rebuilding beside the
    /// terrain's lo packs).
    #[test]
    fn only_a_depth_target_meeting_an_enclosed_sea_waits_for_its_surface() {
        // An enclosed sea in z6 tile 40/23 (z6's pixels, 512 a tile), in z3 tile 5/2.
        let e = inputs::water::Enclosed {
            z: 6,
            runs: vec![[23 * 512 + 100, 40 * 512 + 10, 40 * 512 + 20]],
            bodies: Vec::new(),
        };
        let mut tiles = TerrainTiles::new(None);
        tiles.hold_enclosed("global/water-enclosed.e.bin", e);
        let m: BTreeMap<String, String> =
            [(inputs::water::ENCLOSED.to_string(), "global/water-enclosed.e.bin".to_string())].into();
        let (c, none) = (Coverage::default(), BTreeMap::new());
        let x = KeyCtx::new(&c, "d", &m, &none, None, &tiles);
        // Every lo pack and the water left.
        let mut left = Left::default();
        left.set("terrain-lo", (0..8).flat_map(|x| (0..8).map(move |y| format!("3/{x}/{y}"))));
        left.world("water", true);
        let ts = [("depth", "6/40/23"), ("depth", "6/30/23"), ("depth-lo", "3/5/2"), ("depth-lo", "3/1/1")];
        // (Their surface's: the lo pack holding the terrain's tiles on it.)
        let wanted = vec![("terrain-lo", "3/5/2".to_string()), ("water", "water".to_string())];
        // (An assembly's z6 tiles aside: it waits for its tile 6/40/23 too.)
        let waits = |left: &Left, step: &str, t: &str| match readiness(step, t, left) {
            Ready::Waits(w) => w.into_iter().filter(|(s, _)| *s != "depth").collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        for (step, t) in ts {
            super::super::steps::along_add_built(&mut left.along, step, t, &x);
        }
        assert_eq!(waits(&left, "depth", "6/40/23"), wanted);
        assert_eq!(readiness("depth", "6/30/23", &left), Ready::Yes);
        assert_eq!(waits(&left, "depth-lo", "3/5/2"), wanted);
        assert_eq!(readiness("depth-lo", "3/1/1", &left), Ready::Yes);
        // Not worked out into the view: nothing to wait for.
        assert_eq!(readiness("depth", "6/40/23", &Left { along: Default::default(), ..left.clone() }), Ready::Yes);
    }

    /// The depth chain waits for its sources and its water's digests, then makes the z6 tiles
    /// before the assemblies that read them, and those before their floor's shading; a pack's or
    /// a source's change re-keys what reads it.
    #[test]
    fn the_depth_chain() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let done = Keys::default();
        let mut tiles = TerrainTiles::new(None);
        // No basemap (no water source): nothing.
        m.insert(inputs::inputs::logical(inputs::inputs::sources::UNIT), "x".into());
        tiles.hold_depth("x", depth_sources());
        assert!(depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &done
        )
        .is_empty());
        m.insert(
            "layers/basemap/world-2026-09-28".into(),
            "layers/basemap/world-2026-09-28.0101010101010101.pmtiles".into(),
        );
        // The water's digests not worked out yet: the targets wait, and the terrain-water job is
        // asked for them.
        let dt = depth_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles,
        ))
        .unwrap();
        assert!(dt.lo.is_empty() && dt.hi.is_empty() && !dt.unknown.is_empty());
        let pin = terrain::terrain_pack::water_source_pin(&m).unwrap();
        let reads = depth_water_reads(&c, &depth_sources());
        assert!(
            reads.iter().any(|r| r.0 == "depth 3/3/2") && reads.iter().any(|r| r.0.starts_with("depth 6/")),
            "{:?}",
            reads.iter().map(|r| &r.0).collect::<Vec<_>>()
        );
        // (What the plan asks by name, `depth_water_wants`: the reads' own targets and froms, in
        // their order, the tiles left out.)
        assert_eq!(
            depth_water_wants(&c, &depth_sources()),
            reads.iter().map(|r| (r.0.clone(), r.1.clone())).collect::<Vec<_>>()
        );
        assert!(reads.iter().all(|r| !r.2.is_empty()));
        let mut idx = codecs::terrain_water::WaterIdx {
            fmt: 1,
            step: "terrain-water".into(),
            pin: pin.clone(),
            digests: Default::default(),
        };
        for (t, from, _) in &reads {
            idx.digests.insert(t.clone(), (from.clone(), "d".into()));
        }
        let name = format!("{}.0202020202020202.json", codecs::terrain_water::idx_logical(&pin));
        m.insert(codecs::terrain_water::idx_logical(&pin), name.clone());
        tiles.hold_water(&name, idx);
        let dt = depth_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles,
        ))
        .unwrap();
        assert!(dt.unknown.is_empty());
        assert!(dt.lo.iter().any(|t| t.0 == "3/3/2"));
        // Z6 tiles only where the fine source is.
        assert!(
            !dt.hi.is_empty()
                && dt.hi.iter().all(|(t, _)| {
                    let u = TileId::parse(t).unwrap();
                    (u.x, u.y) == (28, 16) || (u.x, u.y) == (28, 17) || (u.x, u.y) == (27, 16) || (u.x, u.y) == (27, 17)
                }),
            "{:?}",
            dt.hi
        );
        // The z6 tiles first; an assembly once its z6 tiles are done (an assembly with none, at
        // once).
        let steps = |w: &[Work]| w.iter().map(|x| x.step.clone()).collect::<Vec<_>>();
        let q_of = |t: &str| TileId::parse(t).map(|u| (u.x >> 3, u.y >> 3)).unwrap();
        let has_hi: BTreeSet<(u32, u32)> = dt.hi.iter().map(|(t, _)| q_of(t)).collect();
        let q3 = |t: &str| TileId::parse(t).map(|u| (u.x, u.y)).unwrap();
        let w = depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &done,
        );
        assert_eq!(w[0].step, "depth");
        assert_eq!(w[0].targets.len(), dt.hi.len());
        assert!(w
            .iter()
            .filter(|x| x.step != "depth")
            .all(|x| x.step == "depth-lo" && x.targets.iter().all(|(t, _)| !has_hi.contains(&q3(t)))));
        let mut d2 = done.clone();
        d2.record("depth", &w[0].targets[1..]);
        let waiting = q_of(&w[0].targets[0].0);
        let w2 = depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &d2,
        );
        assert!(w2.iter().flat_map(|x| &x.targets).all(|(t, _)| !t.starts_with("3/") || q3(t) != waiting));
        d2.record("depth", &w[0].targets);
        // (A z6 tile's hi pack of any of the three layers in a hand-off waiting to be merged: its
        // z3 tile's assembly waits.)
        let h6 = TileId::parse(&w[0].targets[0].0).unwrap();
        let q = format!("3/{}/{}", h6.x >> 3, h6.y >> 3);
        for layer in [terrain::depth::LAYER, terrain::depth::CLASS_LAYER, terrain::depth::SHADE_LAYER] {
            let mut handed = d2.clone();
            handed.handed.insert(terrain::depth::build::hi_logical(layer, h6.x, h6.y));
            let wh = depth_work(
                &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
                &handed,
            );
            assert!(wh.iter().flat_map(|x| &x.targets).all(|(t, _)| *t != q), "{layer}");
        }
        let w = depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &d2,
        );
        assert_eq!(steps(&w), ["depth-lo"]);
        assert_eq!(w[0].targets.len(), dt.lo.len());
        chain_keys_derived(&c, &m, &BTreeMap::new(), &tiles, &w);
        chain_keys_derived(
            &c,
            &m,
            &BTreeMap::new(),
            &tiles,
            &depth_work(
                &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
                &done,
            ),
        );
        d2.record("depth-lo", &w[0].targets);
        assert!(depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &d2
        )
        .is_empty());
        assert!(remaining(&d2, |d| depth_next(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            d
        ))
        .is_empty());
        // A z6 tile's hi pack made new (any of the three layers: its depth, classes and shading
        // are read) changes its z3 tile's assembly's key alone.
        for layer in [terrain::depth::LAYER, terrain::depth::CLASS_LAYER, terrain::depth::SHADE_LAYER] {
            let mut m1 = m.clone();
            m1.insert(terrain::depth::build::hi_logical(layer, h6.x, h6.y), "x.pack".into());
            let after = depth_targets(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m1,
                &std::collections::BTreeMap::new(),
                None,
                &tiles,
            ))
            .unwrap();
            for (a, b) in after.lo.iter().zip(&dt.lo) {
                assert_eq!(a.1 != b.1, a.0 == q, "{}", a.0);
            }
            assert_eq!(after.hi, dt.hi);
        }
        // A fine source changed: its z6 tiles' keys.
        let mut moved = depth_sources();
        moved[1].pin = "s2 changed".into();
        tiles.hold_depth("x", moved);
        let after = depth_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles,
        ))
        .unwrap();
        assert!(after.hi.iter().zip(&dt.hi).all(|(a, b)| a.1 != b.1));
    }

    /// The depth's root (z0–2) once every assembly is done and merged, keyed on the lo packs of
    /// the three layers: one made again makes it again; with none, none.
    #[test]
    fn the_depth_root_follows_the_lo_packs() {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut done = Keys::default();
        assert!(
            depth_root_key(&crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .is_none()
                && depth_root_work(
                    &crate::agent::build::KeyCtx::new(
                        &buildstore::coverage::Coverage::default(),
                        "d",
                        &m,
                        &std::collections::BTreeMap::new(),
                        None,
                        &crate::agent::tiles::TerrainTiles::default()
                    ),
                    &done
                )
                .is_none()
        );
        for layer in [terrain::depth::LAYER, terrain::depth::CLASS_LAYER, terrain::depth::SHADE_LAYER] {
            for q in [(3, 2), (4, 2)] {
                let l = terrain::depth::build::lo_logical(layer, q.0, q.1);
                m.insert(l.clone(), format!("{l}.0101010101010101.pack"));
            }
        }
        // Other layers' lo packs aren't read.
        let k = depth_root_key(&crate::agent::build::KeyCtx::new(
            &buildstore::coverage::Coverage::default(),
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ))
        .unwrap();
        let mut m1 = m.clone();
        m1.insert("layers/terrain/lo/3-3-2".into(), "t.pack".into());
        assert_eq!(
            depth_root_key(&crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m1,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .as_ref(),
            Some(&k)
        );
        let w = depth_root_work(
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
        )
        .unwrap();
        assert_eq!((w.step.as_str(), w.targets.clone()), ("depth-root", vec![("depth-root".to_string(), k.clone())]));
        done.record("depth-root", &w.targets);
        assert_eq!(done.lo.get("depth-root"), Some(&k), "kept with the other roots");
        assert!(depth_root_work(
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &done
        )
        .is_none());
        for layer in [terrain::depth::LAYER, terrain::depth::CLASS_LAYER, terrain::depth::SHADE_LAYER] {
            let mut m2 = m.clone();
            m2.insert(terrain::depth::build::lo_logical(layer, 4, 2), "y.pack".into());
            assert_ne!(
                depth_root_key(&crate::agent::build::KeyCtx::new(
                    &buildstore::coverage::Coverage::default(),
                    "d",
                    &m2,
                    &std::collections::BTreeMap::new(),
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                )),
                Some(k.clone()),
                "{layer}"
            );
            let mut m3 = m.clone();
            m3.remove(&terrain::depth::build::lo_logical(layer, 4, 2));
            assert_ne!(
                depth_root_key(&crate::agent::build::KeyCtx::new(
                    &buildstore::coverage::Coverage::default(),
                    "d",
                    &m3,
                    &std::collections::BTreeMap::new(),
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                )),
                Some(k.clone()),
                "{layer}"
            );
        }
        // Every lo pack gone, the root made once more (dropping its packs).
        let mut bare = BTreeMap::new();
        let r = format!("layers/{}/root/0-0-0", terrain::depth::LAYER);
        bare.insert(r.clone(), format!("{r}.0303030303030303.pack"));
        assert!(depth_root_work(
            &crate::agent::build::KeyCtx::new(
                &buildstore::coverage::Coverage::default(),
                "d",
                &bare,
                &std::collections::BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &done
        )
        .is_some());
    }

    /// The depth chain's root waits for its assemblies: one stale, one waiting to be merged, or a
    /// z6 tile still to make holds it.
    #[test]
    fn the_depth_root_waits_for_the_assemblies() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let mut tiles = TerrainTiles::new(None);
        m.insert(inputs::inputs::logical(inputs::inputs::sources::UNIT), "x".into());
        tiles.hold_depth("x", depth_sources());
        m.insert(
            "layers/basemap/world-2026-09-28".into(),
            "layers/basemap/world-2026-09-28.0101010101010101.pmtiles".into(),
        );
        let pin = terrain::terrain_pack::water_source_pin(&m).unwrap();
        let mut idx = codecs::terrain_water::WaterIdx {
            fmt: 1,
            step: "terrain-water".into(),
            pin: pin.clone(),
            digests: Default::default(),
        };
        for (t, from, _) in &depth_water_reads(&c, &depth_sources()) {
            idx.digests.insert(t.clone(), (from.clone(), "d".into()));
        }
        let name = format!("{}.0202020202020202.json", codecs::terrain_water::idx_logical(&pin));
        m.insert(codecs::terrain_water::idx_logical(&pin), name.clone());
        tiles.hold_water(&name, idx);
        let l = terrain::depth::build::lo_logical(terrain::depth::LAYER, 3, 2);
        m.insert(l.clone(), format!("{l}.0101010101010101.pack"));
        let dt = depth_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &std::collections::BTreeMap::new(),
            None,
            &tiles,
        ))
        .unwrap();
        let steps = |w: &[Work]| w.iter().map(|x| x.step.clone()).collect::<Vec<_>>();
        let mut done = Keys::default();
        assert!(!steps(&depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &done
        ))
        .contains(&"depth-root".to_string()));
        done.record("depth", &dt.hi);
        done.record("depth-lo", &dt.lo[1..]);
        assert_eq!(
            steps(&depth_work(
                &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
                &done
            )),
            ["depth-lo"]
        );
        done.record("depth-lo", &dt.lo);
        let mut handed = done.clone();
        handed.handed.insert(terrain::depth::build::lo_logical(terrain::depth::SHADE_LAYER, 3, 2));
        assert!(depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &handed
        )
        .is_empty());
        let w = depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &done,
        );
        assert_eq!(steps(&w), ["depth-root"]);
        // The chain's last step, as `remaining` walks it.
        assert_eq!(
            steps(&remaining(&Keys::default(), |d| depth_next(
                &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
                d
            ))),
            ["depth", "depth-lo", "depth-root"]
        );
        done.record("depth-root", &w[0].targets);
        assert!(depth_work(
            &crate::agent::build::KeyCtx::new(&c, "d", &m, &std::collections::BTreeMap::new(), None, &tiles),
            &done
        )
        .is_empty());
    }

    #[test]
    fn the_3d_buildings_chain() {
        let c = cov();
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        let inputs = bld_inputs(&c, "a");
        let mut done = Keys::default();
        let steps = |w: &[Work]| w.iter().map(|x| x.step.clone()).collect::<Vec<_>>();
        // Not asked about (no "bld-release"), or the indexes unreadable: nothing.
        assert!(bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &BTreeMap::new(),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &done,
            &by_spatial
        )
        .is_empty());
        assert!(bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &BTreeMap::from([("bld-release".to_string(), "?".to_string())]),
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &done,
            &by_spatial
        )
        .is_empty());
        // Nothing downloaded yet: the fetch alone.
        assert_eq!(
            steps(&bld_work(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &BTreeMap::from([
                        ("bld-release".to_string(), String::new()),
                        ("bld-key".to_string(), bld::buildtiles::TEST_RELEASE.to_string())
                    ]),
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                &done,
                &by_spatial
            )),
            ["bld-fetch"]
        );
        // The sources here: the fetch, and every tile's normalized file beside it; no tile until
        // it and its neighbours are prepared.
        let w = bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &by_spatial,
        );
        assert_eq!(steps(&w), ["bld-fetch", "bldprep"]);
        done.record("bld-fetch", &w[0].targets);
        // One tile prepared, a neighbour not: still no tile.
        let prep = w[1].targets.clone();
        done.record("bldprep", &prep[..1]);
        let w = bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &by_spatial,
        );
        if prep.len() > 1 {
            assert_eq!(steps(&w), ["bldprep"]);
        }
        // All prepared (their files in the manifest): the tiles, keyed on those files.
        done.record("bldprep", &prep);
        for (t, k) in &prep {
            let u = TileId::parse(t).unwrap();
            let l = bld::bld::work_logical(u.x, u.y);
            m.insert(l.clone(), format!("{l}.{k}.sect"));
        }
        let w = bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &by_spatial,
        );
        assert_eq!(steps(&w), ["bldtiles"]);
        assert_eq!(
            w[0].targets,
            bld_targets(&crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ))
            .tiles
        );
        chain_keys_derived(
            &c,
            &m,
            &inputs,
            &tiles_for(&m),
            &bld_work(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &inputs,
                    None,
                    &crate::agent::tiles::TerrainTiles::default(),
                ),
                &Keys::default(),
                &by_spatial,
            ),
        );
        done.record("bldtiles", &w[0].targets);
        for (t, k) in &w[0].targets {
            let u = TileId::parse(t).unwrap();
            for l in [
                bld::bld::pack_logical(u.x, u.y),
                bld::bld::field::hi_logical(u.x, u.y),
                bld::bld::field::mid_logical(u.x, u.y),
            ] {
                m.insert(l.clone(), format!("{l}.{k}.pack"));
            }
        }
        // Then the field's lo levels of their z3 tiles, keyed on their mids.
        let tt = bld_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &inputs,
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ));
        assert!(
            !tt.lo.is_empty()
                && tt.lo.iter().all(|(q, _, ts)| ts.iter().all(|t| TileId::parse(t).is_some_and(|u| format!(
                    "3/{}/{}",
                    u.x >> 3,
                    u.y >> 3
                ) == *q)))
        );
        let w = bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &by_spatial,
        );
        assert_eq!(steps(&w), ["bldfield-lo"]);
        let lo: Vec<(String, String)> = tt.lo.iter().map(|(q, k, _)| (q.clone(), k.clone())).collect();
        assert_eq!(w[0].targets, lo);
        assert_eq!(
            remaining(&done, |d| bld_next(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &inputs,
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                d
            ))
            .len(),
            1
        );
        done.record("bldfield-lo", &w[0].targets);
        for (q, k) in &lo {
            let u = TileId::parse(q).unwrap();
            let l = bld::bld::field::lo_logical(u.x, u.y);
            m.insert(l.clone(), format!("{l}.{k}.pack"));
        }
        assert!(bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            &done,
            &by_spatial
        )
        .is_empty());
        assert!(remaining(&done, |d| bld_next(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default()
            ),
            d
        ))
        .is_empty());
        // A tile no longer in the coverage (its pack, file and side file left from a bigger one) is
        // pruned, its records forgotten with it; and a side file alone, its normalized file gone.
        m.insert("work/bld/6-40-20".into(), "work/bld/6-40-20.0123456789abcdef.sect".into());
        m.insert("work/bldsrc/6-40-20".into(), "work/bldsrc/6-40-20.0123456789abcdef.sect".into());
        m.insert("work/bldsrc/6-41-20".into(), "work/bldsrc/6-41-20.0123456789abcdef.sect".into());
        m.insert("layers/buildings/hi/6-40-20".into(), "layers/buildings/hi/6-40-20.0123456789abcdef.pack".into());
        done.record("bldtiles", &[("6/40/20".to_string(), "k".to_string())]);
        let w = bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &by_spatial,
        );
        assert_eq!(
            w,
            [Work {
                step: "prune".into(),
                targets: vec![
                    ("bldprep 6/40/20".into(), String::new()),
                    ("bldprep 6/41/20".into(), String::new()),
                    ("bldtiles 6/40/20".into(), String::new())
                ]
            }]
        );
        done.record("prune", &w[0].targets);
        assert!(!done.bldtiles.contains_key("6/40/20"));
        // (Not the normalized files while the sources aren't here: every tile would seem to read
        // nothing.)
        let none = BTreeMap::from([
            ("bld-release".to_string(), String::new()),
            ("bld-key".to_string(), bld::buildtiles::TEST_RELEASE.to_string()),
        ]);
        assert_eq!(
            bld_work(
                &crate::agent::build::KeyCtx::new(
                    &c,
                    "d",
                    &m,
                    &none,
                    None,
                    &crate::agent::tiles::TerrainTiles::default()
                ),
                &done,
                &by_spatial
            )
            .iter()
            .flat_map(|w| w.targets.iter().map(|t| t.0.clone()))
            .filter(|t| t.starts_with("bldprep"))
            .count(),
            0
        );
        // A new fit (BUILDINGS_V) or a neighbour's file made again: its tiles again, nothing else.
        let (t, _) = prep[0].clone();
        let u = TileId::parse(&t).unwrap();
        m.insert(bld::bld::work_logical(u.x, u.y), "work/bld/again.1111111111111111.sect".into());
        let w = bld_work(
            &crate::agent::build::KeyCtx::new(
                &c,
                "d",
                &m,
                &inputs,
                None,
                &crate::agent::tiles::TerrainTiles::default(),
            ),
            &done,
            &by_spatial,
        );
        assert!(steps(&w).iter().all(|s| s == "bldtiles" || s == "prune"), "{w:?}");
    }

    #[test]
    fn the_3d_buildings_come_after_the_other_chains_and_in_the_checklist() {
        let c = cov();
        let date = "2026-09-28";
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        unit_inputs(&mut m, date);
        let mut done = Keys::default();
        let inputs = bld_inputs(&c, "a");
        let w = plan(&c, date, &m, &done, &inputs);
        built_did(&mut done, &w);
        let w = plan(&c, date, &m, &done, &inputs);
        let s: Vec<&str> = w.iter().map(|x| x.step.as_str()).collect();
        assert_eq!(&s[s.len() - 2..], ["bld-fetch", "bldprep"], "{s:?}");
        assert_eq!(s[0], "heritage-sites");
        // The checklist's line: its tiles' files and tiles, none done; what's next.
        let cl = checklist(&c, date, &m, &done, &inputs, false);
        let b = cl.iter().find(|x| x.id == "buildings").unwrap();
        let tt = bld_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &inputs,
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ));
        assert_eq!(
            (b.done, b.total, b.counted_in.as_str()),
            (0, Some(tt.prep.len() + tt.tiles.len()), "z6 tiles"),
            "its tiles the line's, its z3 tiles and the fetch's run apart"
        );
        assert_eq!(b.left, Some(1 + tt.prep.len() + tt.tiles.len() + tt.lo.len()), "the fetch's run too");
        assert_eq!(
            b.counts(crate::agent::theplan::the_plan()),
            [
                "1 run left".to_string(),
                format!("0 of {} z6 tiles", tt.prep.len() + tt.tiles.len()),
                format!("0 of {} z3 tiles", tt.lo.len())
            ]
        );
        assert_eq!(b.next[0], "bld-fetch");
        assert!(b.next[1].starts_with("bldprep: "));
        // Its steps' targets go by tile in the jobs' names.
        assert_eq!(
            next_of(&[Work {
                step: "bldtiles".into(),
                targets: vec![("6/1/1".into(), "k".into()), ("6/1/2".into(), "k".into())]
            }]),
            ["bldtiles: 2 z6 tiles"]
        );
        let st = fold(&checklist_to_come(), &BTreeMap::new(), &BTreeMap::new());
        assert_eq!(st.iter().find(|x| x.id == "buildings").unwrap().shared.as_deref(), Some("bldprep and bldtiles"));
        assert!(st.iter().all(|x| x.left.is_none() && x.total.is_none() && !x.finished()), "to come: not sized");
        assert_eq!(
            st.iter().find(|x| x.id == "roads").unwrap().counts(crate::agent::theplan::the_plan()),
            ["z6 tiles to come"]
        );
    }

    #[test]
    fn the_3d_buildings_never_hold_up_a_region_nor_its_catalogue() {
        let (c, reach, mut m, mut done) = three();
        let each = c.by_region();
        let inputs = bld_inputs(&c, "a");
        let plan = |m: &BTreeMap<String, String>, done: &Keys, on_map: &BTreeMap<String, bool>| {
            super::plan(
                &c,
                "d",
                m,
                done,
                &inputs,
                Some(&reach),
                &tiles_for(m),
                Publish {
                    each: &each,
                    on_map,
                    served: &BTreeMap::new(),
                    since_catalogue: Some(120),
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            )
        };
        for u in ["6/28/16", "6/29/16", "6/30/16", "6/31/16"] {
            rbuild(&c, &reach, &mut m, &mut done, u, "6666666666666666");
        }
        let on = |ids: &[&str]| -> BTreeMap<String, bool> { ids.iter().map(|i| (i.to_string(), true)).collect() };
        // Every z6 tile built, the 3D buildings being raised: the publishing chain first, then its
        // catalogue, their work after it.
        loop {
            let p = plan(&m, &done, &on(&["a", "b"]));
            assert!(p.work.iter().any(|w| w.step == "bldprep"), "{:?}", steps(&p));
            let w = p.work[0].clone();
            if w.step == "catalog" {
                break;
            }
            assert!(
                CHAIN.contains(&w.step.as_str())
                    || ["slope-hi", "slope-lo", "trees", "trees-lo"].contains(&w.step.as_str())
            );
            if w.step.starts_with("slope") {
                terrain_did(&mut m, &mut done, &w);
            } else {
                did(&mut m, &mut done, &w);
            }
        }
        // Only their sources' fetch left (failing, say, once the release has left S3): it holds
        // nothing back.
        let tt = bld_targets(&crate::agent::build::KeyCtx::new(
            &c,
            "d",
            &m,
            &inputs,
            None,
            &crate::agent::tiles::TerrainTiles::default(),
        ));
        done.record("bldprep", &tt.prep);
        done.record("bldtiles", &tt.tiles);
        done.record("bldfield-lo", &tt.lo.iter().map(|(q, k, _)| (q.clone(), k.clone())).collect::<Vec<_>>());
        let p = plan(&m, &done, &on(&["a", "b"]));
        assert!(p.work.iter().any(|w| w.step == "bld-fetch"), "{:?}", p.work);
        assert_eq!(p.work[0].step, "catalog");
        // A tile of theirs made: a catalogue with it, once the minute has passed.
        done.record("catalog", &p.work[0].targets);
        let tile = tt.tiles[0].0.replace('/', "-");
        let pack = format!("layers/buildings/hi/{tile}");
        m.insert(pack.clone(), format!("{pack}.1111111111111111.pack"));
        assert_eq!(plan(&m, &done, &on(&["a", "b", "c"])).work[0].step, "catalog");
    }

    #[test]
    fn the_records_keep_what_this_app_doesnt_know() {
        // A newer app's step's records, saved again by this one: kept as they were.
        let json = r#"{"unit": {"6/1/1": "k"}, "bldtiles": {"6/2/2": "b"}, "someday": {"6/3/3": "s"}, "catalog": "c"}"#;
        let mut k: Keys = serde_json::from_str(json).unwrap();
        assert_eq!((k.bldtiles.get("6/2/2").map(String::as_str), k.other.len()), (Some("b"), 1));
        k.record("unit", &[("6/4/4".to_string(), "k4".to_string())]);
        let v: serde_json::Value = serde_json::to_value(&k).unwrap();
        assert_eq!(
            (&v["someday"]["6/3/3"], &v["bldtiles"]["6/2/2"], &v["unit"]["6/4/4"]),
            (&serde_json::json!("s"), &serde_json::json!("b"), &serde_json::json!("k4"))
        );
    }

    /// The spoken job's key: the pass's outlines and the languages' accepted version (none: no job).
    #[test]
    fn the_spoken_job_follows_the_languages_accepted_version() {
        let mut m = BTreeMap::from([("sources/osm/d/outlines".to_string(), "o1".to_string())]);
        let mut done = Keys::default();
        assert!(spoken_work(&crate::agent::build::PassCtx::default().ctx("d", &m), &done).is_none());
        m.insert(
            inputs::inputs::logical(inputs::inputs::languages::UNIT),
            "sources/inputs/languages/@index.0123456789abcdef.json".into(),
        );
        let w = spoken_work(&crate::agent::build::PassCtx::default().ctx("d", &m), &done).unwrap();
        done.lo.insert("spoken".into(), w.targets[0].1.clone());
        assert!(spoken_work(&crate::agent::build::PassCtx::default().ctx("d", &m), &done).is_none());
        m.insert(
            inputs::inputs::logical(inputs::inputs::languages::UNIT),
            "sources/inputs/languages/@index.fedcba9876543210.json".into(),
        );
        assert!(spoken_work(&crate::agent::build::PassCtx::default().ctx("d", &m), &done).is_some());
        assert!(spoken_work(&crate::agent::build::PassCtx::default().ctx("e", &m), &done).is_none());
    }

    /// The outlines step's key: its version, the pass, its outline set and the previous outlines;
    /// made again when missing, never without the set.
    #[test]
    fn the_outlines_step_follows_its_set_previous_and_version() {
        let mut m = BTreeMap::new();
        let mut done = Keys::default();
        assert!(
            outlines_work(&crate::agent::build::PassCtx::default().ctx("2026-09-28", &m), &done).is_none(),
            "no set, no job"
        );
        m.insert("sources/osm/2026-09-28/sets/outlines".to_string(), "s1".to_string());
        let w = outlines_work(&crate::agent::build::PassCtx::default().ctx("2026-09-28", &m), &done).unwrap();
        assert_eq!((w.step.as_str(), w.targets[0].0.as_str()), ("outlines", "outlines"));
        // Made under its key (the outlines and the record): nothing to do.
        let k = w.targets[0].1.clone();
        m.insert("sources/osm/2026-09-28/outlines".to_string(), "o1".to_string());
        done.record("outlines", &w.targets);
        assert_eq!(done.lo.get("outlines"), Some(&k));
        assert!(outlines_work(&crate::agent::build::PassCtx::default().ctx("2026-09-28", &m), &done).is_none());
        // Outlines made before the step (by the pass, no record): made again, once.
        assert!(
            outlines_work(&crate::agent::build::PassCtx::default().ctx("2026-09-28", &m), &Keys::default()).is_some()
        );
        // Missing again, or another set, or another previous pass's outlines: made again.
        let gone = BTreeMap::from([("sources/osm/2026-09-28/sets/outlines".to_string(), "s1".to_string())]);
        assert!(outlines_work(&crate::agent::build::PassCtx::default().ctx("2026-09-28", &gone), &done).is_some());
        let mut set = m.clone();
        set.insert("sources/osm/2026-09-28/sets/outlines".to_string(), "s2".to_string());
        assert!(outlines_work(&crate::agent::build::PassCtx::default().ctx("2026-09-28", &set), &done).is_some());
        let mut prev = m.clone();
        prev.insert("sources/osm/2026-03-28/outlines".to_string(), "p1".to_string());
        assert!(outlines_work(&crate::agent::build::PassCtx::default().ctx("2026-09-28", &prev), &done).is_some());
        // A newer pass's outlines aren't this one's previous ones.
        let mut newer = m.clone();
        newer.insert("sources/osm/2027-03-28/outlines".to_string(), "n1".to_string());
        assert_eq!(outlines_key(&crate::agent::build::PassCtx::default().ctx("2026-09-28", &newer)), Some(k.clone()));
        // The version and the date are in the key.
        assert_ne!(
            outlines_key(&crate::agent::build::PassCtx::default().ctx(
                "2026-09-29",
                &BTreeMap::from([("sources/osm/2026-09-29/sets/outlines".to_string(), "s1".to_string())])
            )),
            Some(k.clone())
        );
        let cx = crate::agent::build::PassCtx::default();
        assert_eq!(Some(k), crate::agent::steps::key("outlines", "outlines", &cx.ctx("2026-09-28", &m)));

        // The rest waits for it while the pass has none, else until it has failed OUTLINES_HOLDS times.
        assert!(
            outlines_hold(false, 99)
                && outlines_hold(true, 0)
                && outlines_hold(true, OUTLINES_HOLDS - 1)
                && !outlines_hold(true, OUTLINES_HOLDS)
        );
    }

    /// The edge tree meets the edges the grid's cells do (buildstore::coverage's tests) on a real
    /// coverage (`SCENIC_BENCH_ROOT`, read only): each shape, every z6 tile's box grown as the
    /// targets ask and, of the z6 tiles near it, a sample of z9–12 tiles' boxes.
    #[test]
    #[ignore]
    fn the_edge_tree_agrees_on_a_real_coverage() {
        let Ok(root) = std::env::var("SCENIC_BENCH_ROOT") else { return };
        let nr = store::nasfs::NasRoot::from_arg(root);
        let m: BTreeMap<String, String> = buildstore::out::read_record(&nr.join("state/build/manifest.json")).unwrap();
        let a = inputs::inputs::regions::read::source(&nr, &m).unwrap();
        let cov = inputs::inputs::regions::read::accepted_coverage(&nr, &a, None).unwrap();
        let wide = |b: [i32; 4]| [b[0] as i64, b[1] as i64, b[2] as i64, b[3] as i64];
        let mut boxes: Vec<[i64; 4]> = Vec::new();
        for x in 0..64u32 {
            for y in 0..64u32 {
                boxes.push(wide(grown_e7(6, x, y, roadcore::geo::NEAR_COVERAGE_KM)));
            }
        }
        for &(x, y) in coverage_tiles(&cov).values().flatten() {
            for z in 9..=12u8 {
                let s = 1u32 << (z - 6);
                for k in 0..8u32 {
                    let (dx, dy) =
                        (k.wrapping_mul(2654435761u32.wrapping_mul(z as u32 + 1)) % s, (k * 40503 + z as u32) % s);
                    boxes.push(wide(grown_e7(z, x * s + dx, y * s + dy, roadcore::geo::NEAR_COVERAGE_KM)));
                }
            }
        }
        let mut n = 0;
        for sh in cov.shapes.iter().chain(&cov.depth_only) {
            n += buildstore::coverage::testkit::tree_agrees(sh, boxes.iter().copied());
        }
        eprintln!("the edge tree agreed on {n} boxes of {} shapes", cov.shapes.len() + cov.depth_only.len());
    }

    /// The plan's phases timed on a real root, read only (`SCENIC_BENCH_ROOT`: the NAS's project
    /// folder; `SCENIC_BENCH_IDX`: a copy of an agent's `pack-idx`, which the terrain indexes are
    /// read from and kept in). Twice over one coverage, as the agent's loops reuse theirs. With
    /// `SCENIC_BENCH_CACHE` (a folder of this Mac's disk), the coverage is read as the agent reads it,
    /// from its file there (made first when it isn't); without, made from the geometry files.
    /// `SCENIC_BENCH_BRIEF`: a file holding what the plan reads that isn't named by content: the
    /// records, the pass, the planner's inputs and the base packs' extents the reaches read
    /// (`codecs::extents`, brought in line with the kept manifest). Read from when it's there, else
    /// written with those read now, so two runs, of one build or two, plan the same state whatever
    /// the NAS holds meanwhile (the rest is read by the content names the manifest gives). Each lap
    /// says the process's footprint and its peak.
    #[test]
    #[ignore]
    fn bench_plan_on_a_real_root() {
        let Ok(root) = std::env::var("SCENIC_BENCH_ROOT") else { return };
        // (The real root, read only: not a test's stand-in, which refuses the NAS.)
        let nr = store::nasfs::NasRoot::from_arg(root);
        let t = std::time::Instant::now();
        let lap = |what: &str, t: &mut std::time::Instant| {
            let r = jobrt::sys::rusage(std::process::id() as i32);
            let mb = |b: Option<u64>| b.map_or("?".into(), |b| format!("{} MB", b >> 20));
            eprintln!(
                "bench: {what}: {:.2} s (footprint {}, peak {})",
                t.elapsed().as_secs_f64(),
                mb(r.map(|r| r.footprint)),
                mb(r.map(|r| r.peak))
            );
            *t = std::time::Instant::now();
        };
        let mut t = t;
        // (What the plan reads that isn't named by content, as the agent reads it now, or kept.)
        #[derive(Serialize, Deserialize)]
        struct Frozen {
            brief: agentcore::pool::records::Brief,
            date: String,
            inputs: BTreeMap<String, String>,
            extents: codecs::extents::Extents,
        }
        let kept = std::env::var("SCENIC_BENCH_BRIEF").ok().map(std::path::PathBuf::from);
        let frozen: Frozen = match kept.as_ref().filter(|p| p.exists()) {
            Some(p) => serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap_or_else(|e| {
                panic!("{}: not this bench's kept file (brief, date, inputs, extents): delete it ({e})", p.display())
            }),
            None => {
                let brief = agentcore::pool::records::Brief::now(&nr).unwrap();
                let date = inputs::osmpass::latest_pass_by(&nr, false).unwrap();
                let inputs = crate::agent::theplan::key_inputs(&nr, &brief.manifest);
                // (The lead's file brought in line with the kept manifest, as its planning keeps it.)
                let (extents, _) = codecs::extents::fill(&nr, &brief.manifest, codecs::extents::load(&nr)).unwrap();
                let f = Frozen { brief, date, inputs, extents };
                if let Some(p) = &kept {
                    std::fs::write(p, serde_json::to_vec(&f).unwrap()).unwrap();
                }
                f
            }
        };
        let Frozen {
            brief: agentcore::pool::records::Brief { manifest: m, keys, epoch, seq, .. },
            date,
            inputs,
            extents,
        } = frozen;
        let a = inputs::inputs::regions::read::source(&nr, &m).unwrap();
        lap(&format!("reading records (term {epoch}, seq {seq}, regions {})", a.version), &mut t);
        let cache = std::env::var("SCENIC_BENCH_CACHE").ok().map(std::path::PathBuf::from);
        let read = || inputs::inputs::regions::read::accepted_coverage(&nr, &a, cache.as_deref()).unwrap();
        if cache.is_some() {
            // (Its file made when it isn't there, then read as a restarted agent reads it.)
            drop(read());
            lap("the coverage's file", &mut t);
        }
        let cov = read();
        let each = cov.by_region();
        lap(
            &format!(
                "{} the coverage ({} shapes, {} regions; digest {}, version {})",
                if cache.is_some() { "reading" } else { "making" },
                cov.shapes.len(),
                each.len(),
                cov.digest(),
                cov.version()
            ),
            &mut t,
        );
        // (With the kept extents, not the lead's file as it is now.)
        let reach =
            roads::reach::Reaches::load(&nr, &m, &date).ok().flatten().map(|r| roads::reach::Reaches { extents, ..r });
        let mut tiles = TerrainTiles::new(std::env::var("SCENIC_BENCH_IDX").ok().map(std::path::PathBuf::from));
        tiles.load(&nr, &m);
        lap("reading reaches and terrain indexes", &mut t);
        for round in 1..=2 {
            let k = keys.clone();
            let dg = |v: String| store::naming::hash16(v.as_bytes());
            let n = dg(format!("{:?}", pois_units(&cov, &date, &m)));
            lap(&format!("[{round}] pois_keys ({n})"), &mut t);
            let n = dg(format!(
                "{:?}",
                super::unit_keys(&crate::agent::build::KeyCtx::new(
                    &cov,
                    &date,
                    &m,
                    &std::collections::BTreeMap::new(),
                    reach.as_ref(),
                    &tiles
                ))
            ));
            lap(&format!("[{round}] unit_keys ({n})"), &mut t);
            // (The regions' counts worked out alone, as the counts' thread did before task #880:
            // the plan's below are the same.)
            let alone = region_states_alone(&KeyCtx::new(&cov, &date, &m, &inputs, reach.as_ref(), &tiles), &each, &k);
            lap(&format!("[{round}] region_states_alone ({})", dg(format!("{alone:?}"))), &mut t);
            // (The terrain's and slope's targets, as the checklist reads them: the same before and
            // after task #894's edge tree and kept answers.)
            let n = dg(format!("{:?}", coverage_tiles(&cov)));
            lap(&format!("[{round}] coverage_tiles ({n})"), &mut t);
            let n = dg(serde_json::to_string(&terrain_slope_targets_made(&crate::agent::build::KeyCtx::new(
                &cov,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &tiles,
            )))
            .unwrap());
            lap(&format!("[{round}] terrain_slope_targets_made ({n})"), &mut t);
            let n = dg(serde_json::to_string(&terrain_slope_targets(&crate::agent::build::KeyCtx::new(
                &cov,
                "d",
                &m,
                &std::collections::BTreeMap::new(),
                None,
                &tiles,
            )))
            .unwrap());
            lap(&format!("[{round}] terrain_slope_targets ({n})"), &mut t);
            // (Without the plan's keys: the plan below makes it again with them.)
            let x = crate::agent::build::KeyCtx::new(&cov, &date, &m, &inputs, reach.as_ref(), &tiles);
            let n = dg(format!("{:?}", super::checklist(&x, &k, false, &[])));
            lap(&format!("[{round}] checklist ({n})"), &mut t);
            let on_map = BTreeMap::new();
            let memo = KeyMemo::default();
            let p = super::plan_with(
                &memo,
                &cov,
                &date,
                &m,
                &k,
                &inputs,
                reach.as_ref(),
                &tiles,
                Publish {
                    each: &each,
                    on_map: &on_map,
                    served: &BTreeMap::new(),
                    since_catalogue: Some(0),
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            );
            lap(&format!("[{round}] plan ({}; keys {})", dg(format!("{p:?}")), dg(format!("{k:?}"))), &mut t);
            let total =
                |s: &BTreeMap<String, RegionState>| s.values().fold((0, 0), |a, r| (a.0 + r.built, a.1 + r.total));
            eprintln!(
                "bench: [{round}] the plan's counts {:?} of {} regions, alone {:?}",
                total(&p.built),
                p.built.len(),
                total(&alone)
            );
            assert_eq!(p.built, alone, "the plan's regions' counts are those worked out alone");
            // (The chains' work as the forecast takes it, from a fresh context and from the plan's
            // memo, as the Planner hands it on: the same.)
            let fresh = chains_left(&x, &k);
            lap(&format!("[{round}] chains_left, a fresh context ({})", dg(format!("{fresh:?}"))), &mut t);
            let kept = chains_left(&x.memo(&memo), &k);
            lap(&format!("[{round}] chains_left, the plan's memo ({})", dg(format!("{kept:?}"))), &mut t);
            assert_eq!(fresh, kept);
            // (Every work's step, target and key, a line each, to `SCENIC_BENCH_PLAN_OUT`.<round>: two
            // builds' plans diffed.)
            if let Ok(out) = std::env::var("SCENIC_BENCH_PLAN_OUT") {
                let lines: Vec<String> = p
                    .work
                    .iter()
                    .chain(&p.backfill)
                    .flat_map(|w| w.targets.iter().map(move |(t, k)| format!("{}\t{t}\t{k}", w.step)))
                    .collect();
                std::fs::write(format!("{out}.{round}"), lines.join("\n") + "\n").unwrap();
                // (The whole plan as its digest above reads it, and the chains' work left.)
                std::fs::write(format!("{out}.{round}.plan"), format!("{p:#?}")).unwrap();
                std::fs::write(format!("{out}.{round}.chains"), format!("{fresh:#?}")).unwrap();
            }
            // (Every derived key of the plan's work from one context with a key memo, as the plan
            // derives them, and from a fresh one per target without: the same, on this state.)
            let memo = KeyMemo::default();
            let shared = KeyCtx::new(&cov, &date, &m, &inputs, reach.as_ref(), &tiles).memo(&memo);
            let (mut n, mut differ) = (0, Vec::new());
            for w in p.work.iter().chain(&p.backfill) {
                for (t, _) in &w.targets {
                    let fresh = KeyCtx::new(&cov, &date, &m, &inputs, reach.as_ref(), &tiles);
                    let (a, b) = (
                        crate::agent::steps::derived_key(&w.step, t, &shared),
                        crate::agent::steps::derived_key(&w.step, t, &fresh),
                    );
                    n += 1;
                    if a != b {
                        differ.push(format!("{} {t}: {a:?} {b:?}", w.step));
                    }
                }
            }
            lap(
                &format!("[{round}] {n} keys from one memoized context and fresh ones, {} differ", differ.len()),
                &mut t,
            );
            assert!(differ.is_empty(), "{differ:?}");
            eprintln!("bench: [{round}] the coverage's memos hold {} KB", buildstore::coverage::memo_bytes() >> 10);
        }
        // (Task #1590: one hi pack landing under lake-depth records, as the lead's plan meets it:
        // the probe of the warms due (theplan's `start_reask`), those records asked on the plan's
        // thread as a plan with no pass asks them, then the plan.)
        let lake = "work/asked/lake-depth/";
        let hi = m
            .keys()
            .filter_map(|l| l.strip_prefix(lake))
            .map(|t| format!("layers/terrain/hi/{t}"))
            .find(|l| m.contains_key(l));
        let other = m.iter().find(|(l, _)| l.starts_with("layers/terrain/hi/") && Some(*l) != hi.as_ref());
        if let (Some(hi), Some((_, c))) = (hi, other) {
            let mut landed = m.clone();
            landed.insert(hi.clone(), c.clone());
            let found = std::sync::Arc::new(buildstore::asked::Found::default());
            let probe = tiles.for_probe(found.clone());
            crate::agent::idents::ask_due(&KeyCtx::new(&cov, &date, &landed, &inputs, reach.as_ref(), &probe));
            let found = found.take();
            let bytes: u64 = found.iter().map(|n| n.size).sum();
            lap(&format!("{hi} landed: the probe, {} records found ({} MB)", found.len(), bytes >> 20), &mut t);
            crate::agent::idents::warm_all(&KeyCtx::new(&cov, &date, &landed, &inputs, reach.as_ref(), &tiles));
            lap(&format!("{hi} landed: its records asked again on the plan's thread"), &mut t);
            let on_map = BTreeMap::new();
            let p = super::plan_with(
                &KeyMemo::default(),
                &cov,
                &date,
                &landed,
                &keys,
                &inputs,
                reach.as_ref(),
                &tiles,
                Publish {
                    each: &each,
                    on_map: &on_map,
                    served: &BTreeMap::new(),
                    since_catalogue: Some(0),
                    held_for: None,
                    held: false,
                    way: Default::default(),
                },
            );
            lap(&format!("{hi} landed: the plan ({})", store::naming::hash16(format!("{p:?}").as_bytes())), &mut t);
        }
        // (The terrain-deep targets, those with data past z12 (not hollow), and the latter's tiles
        // by zoom, z13 to z16: after the plans, which work them out cold.)
        let deep = tiles.deep(&m, &cov).unwrap();
        let (mut n, mut run, mut by) = (0, 0, [0usize; 4]);
        for &t6 in coverage_tiles(&cov).values().flatten() {
            for &t in deep.targets_in(t6).iter() {
                n += 1;
                if terrain::terrain_zoom::hollow(&deep.sets, t.0, t.1) {
                    continue;
                }
                run += 1;
                for (z, ts) in terrain::terrain_deep::levels(&cov, &deep.sets, t) {
                    by[(z - terrain::terrain_deep::FIRST_Z) as usize] += ts.len();
                }
            }
        }
        lap(&format!("deep targets {n}, {run} with data; their tiles z13-16 {by:?}"), &mut t);
    }
}
