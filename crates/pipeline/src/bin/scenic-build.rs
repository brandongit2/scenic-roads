//! The build steps of the new pipeline (docs/steps.md), writing to the NAS project folder.
//!
//! usage: scenic-build <step> --root <nas project folder> --scratch <local dir> [options]
//!
//!   pack [--cache dir] [T …]     pack(T) for z6 tiles T (default: every tile with ways): road and
//!                                rail hi packs (z9–14) and hidata
//!   lo [--cache dir] [Q …]       lo packs (z4–8 road and rail tiles) for z3 tiles Q (default: all)
//!   osm-pass --planet <p> --date <d>  the OSM pass (extracts, sets, basemap, road values); resumable
//!   planet-fetch --date <d>      the declared OSM planet of that date onto the NAS once
//!                                (inputs::planet::fetch), resumably, checked against its MD5
//!   outlines [--pass d]          the pass's administrative and ISO 3166 outlines from its outline
//!                                set (inputs::osmpass::make_outlines)
//!   patch-ferries [--pass d] [--near-coverage]  the pass's extracts given the standalone ferry ways
//!                                its filtered planet lacked (inputs::osmpass::patch_ferries), all
//!                                or those meeting the regions (10 km round); run by hand
//!   z6 tile [U …] [--pass d] [--layers-root r] [--regions dir] [--cache-dir dir] [--buildings dir]
//!                                base(U) from the pass's extracts (the z6 tile's programs on a z6 tile folder):
//!                                default every z6 tile whose extract meets the coverage
//!   unit-snap U --out d --cache c [--carry]  z6 tile U's folder built from the records into d, nothing
//!                                written to the NAS, snapshotted around each step's program (for
//!                                tools/check/same.py)
//!   roadunits                    the road → z6 tiles index from the z6 tiles' road ids
//!   terrain-hi [T …] [--regions dir] [--pass d] [--raw dir] [--expect-same T,…]  the terrain of
//!                                z6 tiles T (or --pieces-of Q,…: every z6 tile of z3 tiles Q) by
//!                                the one pyramid's rule (terrain::terrain_pack): each one's hi
//!                                pack, z9–12, its z10 tiles' deep mids taken in, and its mid;
//!                                --expect-same, those made again as the manifest has them, else it
//!                                fails, uploading nothing
//!   terrain-deep <10/x/y …> [--raw dir]  z10 tiles' terrain past z12 (deep packs, z13–16) by the
//!                                same rule, and their mids; one with none now has its deep pack
//!                                and mid dropped
//!   terrain-lo <Q …> [--raw dir]  z3 tiles Q's zoomed-out terrain (lo packs, z3–8) from their
//!                                z6 tiles' mids and the relief
//!   slope-hi [T …] [--regions dir] [--expect-same T,…]  the shading from the terrain packs: of z6
//!                                tiles T (each one's hi pack, z9–12, its z10 tiles' deep mids taken
//!                                in, and its mid), or of z3 tiles' whole, their deep levels, z6
//!                                tiles then their assembly (default: all of them)
//!   slope-deep <10/x/y …>        z10 tiles' shading down to the terrain's deep levels (deep packs,
//!                                z13–16, and the deep mids their z6 tiles take in)
//!   slope-lo <Q …>               z3 tiles Q's zoomed-out slope (lo packs, z3–8) from their z6 tiles'
//!                                mids and the lo pack as it is
//!   terrain-root, slope-root     their z0–2 root packs, from the lo packs' z3 tiles
//!   lake-depth <6/x/y …> [--regions dir]  the lakes' estimated depth of z6 tiles
//!                                (terrain::depth::lakes): a pack a source it makes; one with no
//!                                lake there, or a tile no target now, has its pack dropped
//!   depth-root                   the depth layers' z0–2 root packs, from the lo packs' z3 tiles
//!   polar-terrain <s/4/x/y …>    polar blocks' terrain (z4–9) from the elevation pool (terrain::polar)
//!   polar-slope <s/4/x/y …>      polar blocks' shading from their and their neighbours' terrain packs
//!   polar-root <s …> [--regions dir] [--pass d]  a pole's z0–3 of both, from its blocks; those no longer built dropped
//!   polar-points <n|s …> [--pass d]  what the caps draw past 85.05° (labels, landmarks, roads;
//!                                landmarks::polar) from the filtered planet cut to the poles
//!   pyramids-fill <6/x/y …> [--into dir] [--sizes]  the pyramids read tile by tile (GSI's) stored
//!                                on the NAS (terrain::pyramids): the tiles those z6 tiles'
//!                                terrain runs read, each fetched once and packed; the lead's
//!                                step (--into: a scratch store, by hand)
//!   raw-pack [--from-tar -] [--cache dir]  AWS's raw tiles packed into the NAS's archives
//!                                (buildstore::rawpack): a tar of them on stdin (tools/nas/raw-pack.sh),
//!                                else those waiting in the cache
//!   prune <target …>             drops from the manifest what the coverage no longer builds:
//!                                "z6 tile U" (its base pack, road values, English), "pois U" (its
//!                                candidates, peaks), "pack T" (hidata, road and rail hi packs),
//!                                "lo Q" (road and rail lo packs), "bldprep T" (its normalized
//!                                buildings and their side file), "bldtiles T" (its 3D buildings'
//!                                hi pack)
//!   buildings [--workers n]      the world's roadside buildings (bld::buildtiles):
//!                                the declared release, in z8 tiles, onto the NAS with their index
//!   bld-fetch [--pass d]         the 3D buildings' sources onto the NAS (bld::bld::fetch):
//!                                the pinned Overture release's files and GHSL's tiles within 20 km
//!                                of the coverage; what's there already skipped
//!   bldprep <T …>                the 3D buildings' normalized files of z6 tiles T (bld::bld::prep:
//!                                the downloaded Overture row groups and the GHSL windows under T),
//!                                as work/bld/6-x-y, and their side files as work/bldsrc/6-x-y
//!   bldtiles <T …> [--pass d] [--regions dir]  the 3D buildings' tiles of z6 tiles T
//!                                (bld::bld::job): the buildings touching the coverage, their
//!                                heights filled, z14, as the hi pack layers/buildings/hi/6-x-y;
//!                                under the agent, some z8 tiles offered to workers as tasks
//!                                with the field (levels 14–9) as layers/buildings-field/hi/6-x-y and
//!                                its level-8 planes as work/bldfield-mid/6-x-y
//!   bldfield-lo <Q …>            z3 tiles Q's zoomed-out buildings field (levels 8–4, the lo pack
//!                                layers/buildings-field/lo/3-x-y) from their z6 tiles' mids
//!   bldtile-task <8/x/y | 6/x/y> --out dir [--pass d] [--regions dir]  a z8 tile's task folder
//!                                as a bldtiles job cuts it (bld::bld::task; a z6 tile: its
//!                                densest z8 tile), for the `bldtile` program and the checks
//!   trees <T …> [--pass d] [--dem dir] [--chm dir] [--expect-same T,…]  the tree cover layers
//!                                (trees::treepacks), clipped to the coverage: of z6 tiles T (a
//!                                z6 tile: its hi packs and its mid; --expect-same, those made again
//!                                as the manifest has them, else it fails, uploading nothing), or a
//!                                z3 tile's whole (by hand, and a lease of the old scheme)
//!   trees-lo <Q …> [--pass d]    z3 tiles Q's zoomed-out tree cover (lo packs) from their z6 tiles'
//!                                mids
//!   trees-coverage <Q> --out <file> [--pass d]  the coverage the trees program reads for z3 tile
//!                                Q (its cov.json), to run it by hand; nothing written to the NAS
//!   treeblock-task <6/x/y> --row y --out dir [--pass d]  a row of tree cover blocks' task folder as a
//!                                z6 tile's run cuts it (trees::trees::task: out/task/u/), its
//!                                arguments (out/task.json: the blocks, the canopy squares the NAS
//!                                has there) and the blocks' tiles as the manifest's packs and mid
//!                                have them (out/packs/8-x-y/, as `trees --blocks` writes them), for
//!                                the checks; nothing written to the NAS
//!   terrain-same <6/x/y>         z6 tile 6/x/y made as its job makes it, its hi pack and mid
//!                                written locally; or <3/x/y>, a z3 tile's lo pack; or <10/x/y>,
//!                                a z10 tile's deep pack and mid. Their content names beside the
//!                                manifest's. Nothing written to the NAS
//!   terrainsub-task <6/x/y> --out dir [--group 8/x/y] [--pass d]  a terrain z6 tile's z8 subtrees
//!                                in their groups, each group's task file as the z6 tile's run cuts
//!                                it (terrain::terrain_task: out/<x>-<y>/u/in.sect), for the
//!                                checks; nothing written to the NAS
//!   reach [--pass d] [U …]       every z6 tile's reach (roads::reach): the boxes of its extract's
//!                                roads, rail and ferries, owned and all (z6 tiles named: printed,
//!                                nothing written)
//!   labels [--pass d]            the labels by importance, worldwide, from the pass's labels set
//!                                (landmarks::labels), as the labels layer's packs
//!   water [--pass d] [--basemap f] [--only x/y,…] [--archive f]  the water layer
//!                                (inputs::water): each pixel's share of sea and inland water,
//!                                z0–9, drawn from the pass's basemap's z14 water, as the water
//!                                layer's packs (`--basemap`: a local archive; `--only`: those z5
//!                                tiles; `--archive`: into that local file, the NAS untouched)
//!   stations --pass d [--geojson f]  the rail stops of the pass's rail set within the coverage,
//!                                as the stations' tiles
//!   ferries --pass d [--gtfs-index i]  the pass's ferries set (landmarks::ferries, with the ferry
//!                                feeds and the static timetables of index i, else the records'
//!                                accepted one), as the ferries' blocks
//!   rail-feeds [--pass d] [--feeds-index i]  the timetable feeds (the declarations of index i,
//!                                else the records' accepted one; landmarks::railfeeds), each
//!                                fetched once into the rail sources
//!   rail [--pass d] [--cache dir] [--gtfs-index i]  trains a day on the coverage's rail ways
//!                                (landmarks::gtfs::railcount on the feeds and the static
//!                                timetables of index i, else the records' accepted one, then
//!                                railfreq on the pass's rail set), as global/railfreq
//!   terrain-water [--pass d]     the depth's water digests (codecs::terrain_water::WaterIdx):
//!                                what each depth z6 tile and assembly near the coverage reads of
//!                                the latest basemap's water, as work/water-idx/<hash16 of its
//!                                pin>; those made before for the same reads kept
//!   inputs <unit> [--full] [--listing f]  a gate unit's inputs folder checked (inputs::inputs::gate): its clean
//!                                changes taken in as its next accepted version, the held ones
//!                                reported (`--full`: every file hashed, not only those whose size
//!                                or time changed)
//!   put <logical> <ext> <file>   upload a file under a logical name
//!   catalogue                      publish a catalogue of the build manifest
//!   regions-check --dir d [--declarations d] [--only ids] [--report f] [--geometry d] [--keep d [--keep-mb n]]
//!                                the regions' check on a scratch folder, in memory: findings and
//!                                sizes. Reads only, but for the pieces it keeps in --keep's folder
//!
//! `--cache` is where base packs are kept locally (copied from the NAS when missing). `--help` (or
//! `-h`) on any step prints its usage and does nothing; a flag the step doesn't take or an argument
//! too many is refused before anything runs (agentcore::cli::build, the steps' command lines).

use anyhow::{bail, Context, Result};
use buildstore::out::Out;
use codecs::basepack::BasePack;
use codecs::hipack::{self, b, meets, tile_bounds};
use codecs::legacy::{self, Legacy};
use codecs::tile::TileId;
use jobrt::timings::phase;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use terrain::layers::{self, LayerOut};

/// Stage `k` (from 0) of a step's `n` starting: its progress line, which the agent's status shows
/// ("2 of 4 steps (what's being done)"). Within a part (`Parts`), its steps.
fn stage(k: u64, n: u64, what: &str) {
    jobrt::jobs::stage(k, n, &format!("steps ({what})"));
}

/// A step's parts, in order: each marked as it begins (jobrt::jobs::part: the status lists
/// them under the job, done, under way and to come), with its progress line ("2 of 4 parts").
struct Parts(&'static [&'static str]);

impl Parts {
    fn start(&self, i: usize) {
        jobrt::jobs::part(i, self.0);
        jobrt::jobs::stage(i as u64, self.0.len() as u64, &format!("parts ({})", self.0[i]));
    }
}

/// Whether a flag that takes no value (`--full`) is given, as clap read the line.
fn flag(args: &[String], name: &str) -> bool {
    agentcore::cli::build::flag(args, name)
}

/// The coastline's land of the pass `--pass` names (inputs::inputs::regions::land), copied into
/// `scratch` and open: what the data-available layers are cut to (terrain::available::cut).
fn pass_land(
    out: &buildstore::out::Out,
    args: &[String],
    scratch: &Path,
) -> Result<::inputs::inputs::regions::land::Land> {
    use ::inputs::inputs::regions::land;
    let date = opt(args, "--pass").context("--pass <date>: the pass whose coastline cuts the layers")?;
    let l = land::logical(&date);
    let c = out.get(&l).with_context(|| format!("no {l} (the pass's regions-land step makes it)"))?;
    std::fs::create_dir_all(scratch)?;
    let local = scratch.join("regions-land.bin");
    out.path(c).copy_data_to_local(&local).with_context(|| format!("copy {c}"))?;
    let f = std::fs::File::open(&local).with_context(|| format!("open {}", local.display()))?;
    // (Unlinked while open: it goes when the step does.)
    std::fs::remove_file(&local).ok();
    land::Land::open(f).with_context(|| format!("read {c}"))
}

/// A flag's value (`--pass`), as clap read the line.
fn opt(args: &[String], name: &str) -> Option<String> {
    agentcore::cli::build::values(args, name).into_iter().next()
}

/// The step's arguments (not flags or their values), as clap read the line.
fn positional(args: &[String]) -> Vec<String> {
    agentcore::cli::build::targets(args).1
}

#[path = "tools/mod.rs"]
mod tools;

fn main() -> std::process::ExitCode {
    use std::process::Termination;
    let args: Vec<String> = std::env::args().collect();
    // `scenic-build tool <name> …`: one of the programs folded in (tools; jobrt::sys::TOOLS).
    if args.get(1).is_some_and(|a| a == "tool") {
        if let Some(code) = tools::run(&args[2..]) {
            return code;
        }
    }
    let r = build_main(args);
    let ok = r.is_ok();
    // (The targets it failed on noted for its agent, which holds only those against this Mac.)
    if let Err(e) = &r {
        note_failed(e);
    }
    // (Its error in its log first: its agent reads it once it takes the job as ended.)
    let code = r.report();
    // (Its end said to its agent first when its exit may not end: jobrt::control::ending.)
    jobrt::control::ending(if ok { 0 } else { 1 });
    code
}

fn build_main(args: Vec<String>) -> Result<()> {
    // (Its command line checked first, agentcore::cli::build: `--help` or a flag the step doesn't
    // take runs nothing. The steps read their flags from the line it checked: `opt`, `positional`.)
    if let Err(e) = agentcore::cli::build::command().try_get_matches_from(&args) {
        e.exit();
    }
    let step = agentcore::cli::build::targets(&args).0;
    // (Run by hand, its limit is the shell's, 256 on macOS: an agent's jobs inherit its raised one.)
    jobrt::sys::raise_open_files();
    // Its phases' times (jobrt::timings: the log's table, the agent's record), however it ends.
    // (A pause any step stops on, at a piece it kept, ends the job as paused, exit 75, wherever the
    // step itself didn't: jobrt::control::piece_saved.)
    job_measured(&step, || step_main(&args, &step).map_err(|e| jobrt::control::stop_if_paused(&step, e)))
}

/// A job of `step`, `f`, timed (jobrt::timings::job) and its memory sampled from its start, its
/// first target's window (`write_cost_line`: the sampler starts with it); past its last cost line,
/// its tail's (`note_cost_tail`) where it ends well (a failed job's last stretch is the target it
/// failed on's, not the last line's).
fn job_measured<T>(step: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    jobrt::sys::reset_group_peak();
    let r = jobrt::timings::job(step, f);
    if r.is_ok() {
        note_cost_tail();
    }
    r
}

/// inputs <unit> [--full] [--listing f]: a gate unit's inputs folder checked against its accepted version
/// (inputs::inputs::gate; docs/inputs.md §4.3): the clean changes taken in, the held ones
/// reported, both handed off as records changes. `--listing <file>`: the listing and acceptances
/// the agent's key was made from, so the key recorded is the one of what was checked; by hand, the
/// inputs folder listed now. `--forget`: a unit off the gate, its records removed.
fn inputs_step(out: &mut Out, args: &[String]) -> Result<()> {
    let unit =
        positional(args).first().map(|u| u.trim_start_matches("inputs/").to_string()).context("inputs <unit>")?;
    if flag(&args, "--forget") {
        eprintln!("inputs: {}", ::inputs::inputs::gate::forget(out, &unit)?);
        return Ok(());
    }
    let planned = opt(args, "--listing")
        .map(|f| -> Result<::inputs::inputs::Planned> {
            Ok(serde_json::from_slice(&std::fs::read(&f).with_context(|| format!("read {f}"))?)?)
        })
        .transpose()?;
    // (Where the Python the translations' checker runs in is: the app's copy of dem/.)
    if let Some(dem) = opt(args, "--dem") {
        ::inputs::inputs::lint::set(::inputs::inputs::lint::Python::uv(
            &std::fs::canonicalize(&dem).with_context(|| format!("--dem {dem}"))?,
            &out.scratch_file("lint"),
        ));
    }
    // (Its cost noted, as every step's: measured, a check goes beside running jobs, agentcore::coord.)
    let target = format!("inputs/{unit}");
    let c = cost_start("inputs", &target);
    let said = ::inputs::inputs::gate::run(out, &unit, flag(&args, "--full"), planned)?;
    eprintln!("inputs: {said}");
    note_cost("inputs", &target, c);
    Ok(())
}

fn step_main(args: &[String], step: &str) -> Result<()> {
    let args: Vec<String> = args.to_vec();
    let step = step.to_string();
    if step == "pyenv" {
        // pyenv [--dem dir]: the Python environment of dem/'s lock file, made if it's missing
        // (jobrt::pyenv; tools/app/install.sh runs it); its folder printed.
        let dem = PathBuf::from(opt(&args, "--dem").unwrap_or_else(|| "dem".into()));
        let py = {
            let _p = phase("finding or making the environment");
            jobrt::pyenv::python(&dem)?
        };
        println!("{}", py.parent().and_then(Path::parent).unwrap_or(&py).display());
        return Ok(());
    }
    if step == "geoid-offsets" {
        // geoid-offsets --sources <folder of geoid declarations> --from <reference> --at <lon,lat>[;…]
        // [--store <sources/fetched/>]: the offsets the elevation step adds to heights in the
        // reference to bring them to EGM2008 (inputs::dem::geoid), each hop's too, read from the
        // declarations' grids (by range; a grid declared `store` from the store). Writes nothing.
        use ::inputs::dem::geoid;
        use ::inputs::inputs::sources;
        let dir = PathBuf::from(opt(&args, "--sources").context("--sources <folder of geoid declarations>")?);
        let from = opt(&args, "--from").context("--from <height reference>")?;
        let at: Vec<(f64, f64)> = opt(&args, "--at")
            .context("--at <lon,lat>[;<lon,lat>…]")?
            .split(';')
            .map(|p| {
                let (x, y) = p.split_once(',').context("--at: lon,lat")?;
                Ok((x.trim().parse()?, y.trim().parse()?))
            })
            .collect::<Result<_>>()?;
        let mut srcs = Vec::new();
        let mut names: Vec<PathBuf> =
            std::fs::read_dir(&dir)?.map(|e| e.map(|e| e.path())).collect::<Result<_, _>>()?;
        names.sort();
        for p in names.into_iter().filter(|p| p.extension().is_some_and(|e| e == "toml")) {
            let b = std::fs::read(&p)?;
            let d = sources::parse(&b).map_err(|w| anyhow::anyhow!("{}: {}", p.display(), w.join("; ")))?;
            if d.data.role != sources::GEOID {
                continue;
            }
            let id = p.file_stem().unwrap().to_string_lossy().into_owned();
            srcs.push(sources::Source { id, data: d.data, keyed: store::naming::hash16(&b), index: Vec::new() });
        }
        let c = geoid::conversion(&from, &srcs)?.context("heights in EGM2008 already: no offset")?;
        let fetch = buildstore::fetch::Fetcher::from_env();
        let o = ::inputs::dem::generic::Opts {
            fetch: &fetch,
            store: opt(&args, "--store").map(|s| store::nasfs::NasRoot::from_arg(s).path()),
            local: None,
        };
        let grids = geoid::Grids::new(&o);
        let (lon, lat): (Vec<f64>, Vec<f64>) = at.iter().copied().unzip();
        let mut hops = Vec::new();
        for h in &c.hops {
            let one = geoid::Conversion { hops: vec![h.clone()], digest: String::new() };
            hops.push((format!("{}→{}", h.from, h.to), grids.offsets(&one, &lon, &lat)?));
        }
        let total = grids.offsets(&c, &lon, &lat)?;
        for (i, (x, y)) in at.iter().enumerate() {
            let parts: Vec<String> = hops.iter().map(|(n, v)| format!("{n} {:+.3}", v[i])).collect();
            println!("{x:.4},{y:.4}  {from}→{} {:+.3} m  ({})", geoid::TARGET, total[i], parts.join(", "));
        }
        return Ok(());
    }
    let root = store::nasfs::NasRoot::from_arg(opt(&args, "--root").context("--root <nas project folder>")?);
    // (Before the scratch folder: it writes nothing.)
    if step == "regions-check" {
        // regions-check --root <nas project folder> --dir <folder of region files>
        // [--declarations <folder of source declarations>] [--report <file.json>]: the regions'
        // check run on a scratch folder in memory, against the records' current pass (and the
        // datasets the declarations name, else the accepted ones): its findings and each region's
        // size (inputs::inputs::regions::read::check_folder). Reads only; writes the report (and the
        // pieces it keeps, with --keep).
        let dir = PathBuf::from(opt(&args, "--dir").context("--dir <folder of region files>")?);
        // (`--max-mb n`: stopped, saying so, once its footprint (compressed and swapped memory
        // included) passes n MB; else the regions' check's own limit.)
        if let Some(max) = opt(&args, "--max-mb").and_then(|v| v.parse::<u64>().ok()) {
            jobrt::sys::footprint_guard("regions-check", max);
        }
        let decl = opt(&args, "--declarations").map(PathBuf::from);
        // (`--land <file>`: the coastline's land from a local file (a `regions-land` step's output,
        // made by hand), with --declarations; else the records' for the current pass.)
        let land = opt(&args, "--land").map(PathBuf::from);
        let m = buildstore::records::read_manifest(&root)?;
        // (`--geometry <dir>`: each region resolved written there as <id>.rgeo, to look at.)
        let geometry = opt(&args, "--geometry").map(PathBuf::from);
        // (`--only <id or path,…>`: those regions checked, with the regions their findings need,
        // and only their findings kept: for an edit's loop; the input check is always whole.)
        let only: Vec<String> = opt(&args, "--only")
            .map(|v| v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect())
            .unwrap_or_default();
        // (`--keep <dir> [--keep-mb n]`: the resolution's pieces kept in a lasting folder, those
        // whose reads are as they were taken back, the folder held to n MB after, the least recently
        // used deleted first: kept::Lasting.)
        let keep_mb = match opt(&args, "--keep-mb") {
            Some(v) => v.parse::<u64>().context("--keep-mb <n>: a whole number of MB")?,
            None => ::inputs::inputs::regions::kept::KEEP_MB,
        };
        let keep = opt(&args, "--keep").map(PathBuf::from);
        let rep = ::inputs::inputs::regions::read::check_folder(
            &root,
            &m,
            &dir,
            decl.as_deref(),
            land.as_deref(),
            geometry.as_deref(),
            &only,
            keep.as_deref().map(|d| (d, keep_mb)),
        )?;
        let n = rep["findings"].as_array().map_or(0, Vec::len);
        println!(
            "regions-check: {} files, {} regions, {} resolved, {:.0} km² of the Earth's {:.0}; {n} findings",
            rep["files"],
            rep["regions"],
            rep["resolved"],
            rep["km2"].as_f64().unwrap_or(0.0),
            rep["earth_km2"].as_f64().unwrap_or(0.0)
        );
        if let Some(p) = opt(&args, "--report") {
            std::fs::write(&p, serde_json::to_vec_pretty(&rep)?)?;
        }
        return Ok(());
    }
    if step == "regions-land" && opt(&args, "--set").is_some() {
        // regions-land --set <coastline.osm.pbf> --to <file> [--pass <date>]: the coastline's land
        // made from a local coastline set into a local file, for a scratch regions-check's --land.
        // Writes only that file.
        use ::inputs::inputs::regions::land;
        let set = PathBuf::from(opt(&args, "--set").unwrap());
        let to = PathBuf::from(opt(&args, "--to").context("--to <file>")?);
        let t = std::time::Instant::now();
        let (bytes, n, stats) = land::make(&set, opt(&args, "--pass").as_deref().unwrap_or("-"))?;
        std::fs::write(&to, &bytes)?;
        eprintln!(
            "regions-land: {n} cells, {} MB in {:.0} s, peak resident {} MB; {stats:?}",
            bytes.len() / 1_000_000,
            t.elapsed().as_secs_f64(),
            jobrt::sys::peak_rss() / 1_000_000
        );
        return Ok(());
    }
    if step == "regions-fixture" {
        // regions-fixture --root <scratch folder> <id> <lon,lat,km>: an accepted version of one
        // region, a circle, its index named in the folder's records (a scratch run's: the pool's
        // two-Mac procedure, tools/check/pool-two-macs.sh); never the project folder.
        anyhow::ensure!(!root.display().to_string().contains("/projects/scenic-roads"), "not the project folder");
        let pos = positional(&args);
        let (Some(id), Some(at)) = (pos.first(), pos.get(1)) else {
            bail!("regions-fixture --root <folder> <id> <lon,lat,km>")
        };
        let path = root.join("state/build/manifest.json");
        let mut m: BTreeMap<String, String> = buildstore::out::read_record(&path).unwrap_or_default();
        let r = buildstore::recipes::Recipe { id: id.clone(), name: id.clone(), outline: vec![format!("place:{at}")] };
        let name = ::inputs::inputs::regions::accept_fixture(&root, (&root.path()).into(), &[r], &mut m);
        path.write_whole(&serde_json::to_vec(&m)?)?;
        println!("regions-fixture: {name}");
        return Ok(());
    }
    if step == "store-fetch" {
        // store-fetch <id> --index <file.geojson>: every file (and fill mask) of that tile index
        // that dataset <id>'s store (sources/fetched/<id>/) lacks, as published
        // (inputs::dem::store_fetch). Restartable; writes nothing else.
        use ::inputs::dem::store_fetch as sf;
        // (The dataset's id: the step's argument, not the line's second word, which is the step's
        // name: the store went in sources/fetched/store-fetch/ before.)
        let id = positional(&args).into_iter().next().context("store-fetch <dataset id> --index <file.geojson>")?;
        let index = opt(&args, "--index").context("--index <the dataset's tile index>")?;
        let urls = sf::urls(&std::fs::read(&index).with_context(|| index.clone())?)?;
        let done = sf::run(
            &buildstore::fetch::Fetcher::from_env(),
            &urls,
            &root.join("sources/fetched").join(&id),
            sf::AT_ONCE,
            &|l| eprintln!("{l}"),
        )?;
        eprintln!(
            "store-fetch: {id}: stored {} ({:.1} GiB), {} already there, {} the server hasn't, {} failed",
            done.stored,
            done.bytes as f64 / (1u64 << 30) as f64,
            done.skipped,
            done.none,
            done.failed.len()
        );
        for (n, why) in &done.failed {
            eprintln!("  failed: {n}: {why}");
        }
        anyhow::ensure!(done.failed.is_empty(), "{} files failed: run it again", done.failed.len());
        return Ok(());
    }
    if step == "planet-fetch" {
        // planet-fetch --date <d>: the declared OSM planet of that date onto the NAS once
        // (inputs::planet::fetch), from the accepted declaration the records name now: the one the
        // agent planned it by, or it fails. Resumable; writes nothing else.
        let date = opt(&args, "--date").context("--date YYYY-MM-DD: the declared planet's")?;
        let m = buildstore::records::read_manifest(&root)?;
        let p = ::inputs::planet::declared(&root, &m)?
            .context("no planet is declared (inputs/sources/, the osm-planet role)")?;
        anyhow::ensure!(p.date == date, "the declared planet is now of {}, not {date}", p.date);
        // (Its cost noted for its date, as the pass's: what the NAS budget weighs its next run by.)
        let c = cost_start("planet-fetch", &date);
        ::inputs::planet::fetch(&root, &p, &|l| eprintln!("planet-fetch: {l}"))?;
        note_cost("planet-fetch", &date, c);
        return Ok(());
    }
    if step == "names-todo" {
        // names-todo --translations-index <index> --descriptions-index <index> [--out <dir>]: the
        // translations' and descriptions' to-do lists from the newest catalogue (landmarks::namestodo)
        // and those inputs' accepted versions the agent names (their indexes' content names), into
        // the inputs folders' todo/ under the root (or --out); it writes nothing else.
        let out = opt(&args, "--out").map_or_else(|| root.clone(), store::nasfs::NasRoot::from_arg);
        let accepted = |unit: &str| -> Result<::inputs::inputs::Accepted> {
            let index = opt(&args, &format!("--{unit}-index"))
                .with_context(|| format!("--{unit}-index <its accepted index's content name>"))?;
            let m = std::collections::BTreeMap::from([(::inputs::inputs::logical(unit), index)]);
            ::inputs::inputs::open(&root, &m, unit)?.with_context(|| format!("no accepted version of {unit}"))
        };
        let (tr, de) =
            (accepted(::inputs::inputs::translations::UNIT)?, accepted(::inputs::inputs::descriptions::UNIT)?);
        let t0 = std::time::Instant::now();
        let scratch = PathBuf::from(opt(&args, "--scratch").unwrap_or_else(|| "/tmp/scenic-build".into()));
        let lease = jobrt::budget::lease::Leasing::for_job();
        let r = landmarks::namestodo::run(&root, &out, &tr, &de, &scratch, lease.as_ref(), &|what, done, total| {
            jobrt::jobs::report(done, total, what)
        })?;
        eprintln!(
            "names-todo: {} in {:.0} s",
            serde_json::json!({"langs": r.langs, "read": r.read, "own": r.own, "lined": r.lined, "settlements": r.settlements, "english": r.english, "nowhere": r.nowhere, "landmarks": r.landmarks, "areas": r.areas}),
            t0.elapsed().as_secs_f64()
        );
        return Ok(());
    }
    let scratch = PathBuf::from(opt(&args, "--scratch").unwrap_or_else(|| "/tmp/scenic-build".into()));
    // (It puts and removes only its step's outputs: the function the lead's merge checks by.)
    let mut out = pipeline::out::open(&root, &scratch, &step)?;
    let t0 = std::time::Instant::now();
    match step.as_str() {
        "pack" => {
            let cache = PathBuf::from(opt(&args, "--cache").unwrap_or_else(|| "/tmp/scenic-cache".into()));
            let mirror = opt(&args, "--mirror").map(PathBuf::from);
            pack(&mut out, &cache, mirror.as_deref(), opt(&args, "--pass"), &positional(&args))?
        }
        "lo" => {
            let cache = PathBuf::from(opt(&args, "--cache").unwrap_or_else(|| "/tmp/scenic-cache".into()));
            let mirror = opt(&args, "--mirror").map(PathBuf::from);
            lo(&mut out, &cache, mirror.as_deref(), opt(&args, "--pass"), &positional(&args))?
        }
        "osm-pass" => {
            let planet = PathBuf::from(opt(&args, "--planet").context("--planet <path>")?);
            let date = opt(&args, "--date").context("--date YYYY-MM-DD")?;
            let planetiler = PathBuf::from(opt(&args, "--planetiler").unwrap_or_else(|| "tools/planetiler.jar".into()));
            ::inputs::osmpass::check_tools(&planetiler)?;
            // Room first: caches the pass makes worthless or can refill (the pack cache), through
            // their accessor, which passes over every file another job holds (store::cachefile).
            for dir in agentcore::cli::build::values(&args, "--clear").into_iter().map(PathBuf::from) {
                if dir.exists() {
                    let t = store::cachefile::remove_tree(&dir);
                    eprintln!(
                        "osm-pass: cleared {}: {} MB freed, {} MB left (held by another job)",
                        dir.display(),
                        t.freed >> 20,
                        t.left >> 20
                    );
                }
            }
            ::inputs::osmpass::run_pass(&mut out, &planet, &date, &scratch, &own_bin()?, &planetiler)?
        }
        "patch-ferries" => {
            let date = opt(&args, "--pass")
                .or_else(|| ::inputs::osmpass::latest_pass(out.root()))
                .context("no complete OSM pass")?;
            // --near-coverage: the extracts meeting the regions, 10 km round (as their candidates read them).
            let cov = if flag(&args, "--near-coverage") { Some(coverage_of(&out, &args)?) } else { None };
            let near = |u: TileId| {
                cov.as_ref().is_none_or(|c| {
                    let b = roadcore::geo::tile_box_grown(u.z, u.x, u.y, 10.0);
                    let e7 = |v: f64| (v * 1e7).round() as i32;
                    c.meets_rect([e7(b[0]), e7(b[1]), e7(b[2]), e7(b[3])])
                })
            };
            let (pieces, ways) = ::inputs::osmpass::patch_ferries(&mut out, &date, &scratch, &near)?;
            eprintln!("patch-ferries: {pieces} pieces of the {date} pass gained {ways} ferry ways");
        }
        // catalogue [--held <dir>] [--ready <ids>] [--post <file>]: the map built from the records,
        // posted whole to the lead's agent (`--post`, its agent's: agentcore::agent::publish::POSTED),
        // which appends its batch to the map's log (docs/building.md §2, 5); held, it goes into the
        // lead's agent's held maps instead (`--held`, agentcore::agent::publish::HELD), which no
        // server follows (a build to compare before it's switched to: the pool's setting
        // hold-catalog);
        // `--ready`, the regions it records as built (comma-separated; the agent's plan says which),
        // the others as the last catalogue had them (without it: every region as its recipe is now);
        // `--building`, the regions still building with their z6 tiles built of their total (the
        // plan's), recorded as their recipes are now with that count, unless the last catalogue had
        // them built (with an older outline, or z6 tiles rebuilt: on the map as they were).
        // Each file's size as the records or the map have it, the NAS looked at for the others.
        store::catalogue::NAME => {
            // (`<id>=<outline digest>` each, or a bare id: a region built with the outline it has now.)
            let ready: Option<BTreeMap<String, Option<String>>> = opt(&args, "--ready").map(|v| {
                v.split(',')
                    .filter(|s| !s.is_empty())
                    .map(|e| match e.split_once('=') {
                        Some((id, d)) => (id.to_string(), Some(d.to_string())),
                        None => (e.to_string(), None),
                    })
                    .collect()
            });
            // (`<id>=<built>/<total>` each: a region still building, its z6 tiles built of its total.)
            let building: BTreeMap<String, buildstore::coverage::Tiles> = opt(&args, "--building")
                .map(|v| {
                    v.split(',')
                        .filter(|s| !s.is_empty())
                        .map(|e| {
                            let (id, bt) = e.split_once('=').with_context(|| format!("--building {e:?}"))?;
                            let (b, t) = bt.split_once('/').with_context(|| format!("--building {e:?}"))?;
                            Ok((id.to_string(), buildstore::coverage::Tiles { built: b.parse()?, total: t.parse()? }))
                        })
                        .collect::<Result<_>>()
                })
                .transpose()?
                .unwrap_or_default();
            catalogue(
                &mut out,
                opt(&args, "--held").map(PathBuf::from).as_deref(),
                ready.as_ref(),
                &building,
                opt(&args, "--post").map(PathBuf::from).as_deref(),
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs(),
            )
            .map(|st| eprintln!("{}", st.line()))?
        }
        "unit" => unit_step(&mut out, &args, &scratch)?,
        "unit-snap" => unit_snap(&out, &args)?,
        "pois" => pois_step(&mut out, &args, &scratch)?,
        "roadunits" => roadunits(&mut out)?,
        "terrain-hi" => terrain_step(&mut out, &args)?,
        "terrain-deep" => terrain_deep_step(&mut out, &args)?,
        "pyramids-fill" => {
            // (By hand into a scratch store, or its sizes: nothing of the records saved.)
            if pyramids_fill(&out, &args)? {
                return Ok(());
            }
        }
        "raw-pack" => {
            // raw-pack [--from-tar - [--expect n]] [--cache dir] | --order | --check [--every n]:
            // AWS's raw tiles packed into the NAS's archives (buildstore::rawpack): a tar stream of
            // them on stdin (the NAS's own: tools/nas/raw-pack.sh), the files listed for it `n`,
            // else the cache's tiles waiting to go. --order: tile paths on stdin, those the archives
            // lack put in their shards' order on stdout (for the stream; a run again streams only
            // what's left). --check: every archive the index names read
            // and matched against its name, and one tile in n of each against the NAS's loose copy.
            let store = out.root().join("sources/aws-terrarium");
            let dir = PathBuf::from(
                opt(&args, "--cache")
                    .unwrap_or_else(|| out.scratch.join("aws-terrarium").to_string_lossy().into_owned()),
            );
            if flag(&args, "--order") {
                let mut paths = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin().lock(), &mut paths)?;
                let have = buildstore::rawpack::packed(&store)?;
                let list = buildstore::rawpack::order(&paths, |a, k| have.get(a).is_some_and(|s| s.contains(&k)));
                eprintln!(
                    "raw-pack: {} of {} files already in the archives",
                    paths.lines().count() - list.lines().count(),
                    paths.lines().count()
                );
                print!("{list}");
            } else if flag(&args, "--check") {
                let every = opt(&args, "--every").map(|n| n.parse()).transpose()?.unwrap_or(0);
                let c = buildstore::rawpack::check(&store, every)?;
                eprintln!(
                    "raw-pack: {} archives of {} tiles; {} bad; {} tiles matched against the loose ones, {} differ",
                    c.archives,
                    c.tiles,
                    c.bad.len(),
                    c.sampled,
                    c.differ.len()
                );
                for b in c.bad.iter().chain(&c.differ) {
                    eprintln!("  {b}");
                }
                anyhow::ensure!(c.bad.is_empty() && c.differ.is_empty(), "the archives aren't right");
            } else if opt(&args, "--from-tar").as_deref() == Some("-") {
                let expect = opt(&args, "--expect").map(|n| n.parse()).transpose()?;
                let r = buildstore::rawpack::pack_tar(std::io::stdin().lock(), &dir, &store, out.root(), expect)?;
                eprintln!(
                    "raw-pack: {} files in the stream, {} tiles, {} new to their archives",
                    r.files, r.tiles, r.added
                );
            } else {
                let n = buildstore::rawpack::pack_local(&dir, &store, out.root(), true)?;
                eprintln!("raw-pack: {n} tiles from {} packed", dir.display());
            }
        }
        "inputs" => inputs_step(&mut out, &args)?,
        "regions-extract" => {
            // regions-extract --pass <date> --ids r1,w2,…: the regions' extract of those ids (and
            // those the pass's extract has) from the pass's planet (docs/inputs.md §6.1.6).
            let date = opt(&args, "--pass").context("--pass <date>")?;
            let ids: std::collections::BTreeSet<::inputs::inputs::regions::extract::Id> = opt(&args, "--ids")
                .context("--ids r<id>,w<id>,…")?
                .split(',')
                .map(str::parse)
                .collect::<Result<_>>()?;
            eprintln!("{}", ::inputs::inputs::regions::extract::run(&mut out, &date, &ids)?);
        }
        "summits" => summits_step(&mut out, &args, &scratch)?,
        "peaks" => peaks_step(&mut out, &args, &scratch)?,
        "marks" => marks_step(&mut out, &args)?,
        "items" => items_step(&mut out, &args, &scratch)?,
        "heritage" => heritage_step(&mut out, &args, &scratch)?,
        "heritage-sites" => heritage_sites_step(&mut out, &args, &scratch)?,
        "overlays" => {
            // overlays [--pass <date>]: the area overlays and parks from the pass's heritage
            // outputs, the World Heritage outlines with the marks job's dots (ovconv::overlays).
            let date = opt(&args, "--pass")
                .or_else(|| ::inputs::osmpass::latest_pass(out.root()))
                .context("no complete OSM pass")?;
            let src = landmarks::markconv::heritage_source(&date);
            stage(0, 1, "making the area overlays' tiles");
            let p = phase("reading the marks' heritage dots");
            let dots = landmarks::ovconv::marks_dots(&out, &src)?;
            drop(p);
            // (Dots of an older heritage: its record indexes aren't these. The overlays kept as
            // they are; the marks' run on this heritage writes new dots, which the overlays' key
            // follows, so they run again then.)
            match dots {
                Some(dots) => drop(landmarks::ovconv::overlays(&mut out, &src, &dots)?),
                None => eprintln!(
                    "overlays: the marks' dots are of an older heritage than {src}'s; kept until the marks run"
                ),
            }
            out.save()?;
        }
        "slope-hi" => slope_step(&mut out, &args)?,
        "slope-deep" => slope_deep_step(&mut out, &args)?,
        "terrain-lo" => terrain_lo_step(&mut out, &args)?,
        "slope-lo" => slope_lo_step(&mut out, &args)?,
        "labels" => labels_step(&mut out, &args, &scratch)?,
        "spoken" => {
            // spoken [--pass <date>] --languages-index <index>: the languages spoken where
            // (names::spoken), from the pass's outlines and the languages input's accepted version
            // the agent names (its index's content name), as global/spoken, which the servers read.
            let date = opt(&args, "--pass")
                .or_else(|| ::inputs::osmpass::latest_pass(out.root()))
                .context("no complete OSM pass")?;
            let table = {
                let unit = ::inputs::inputs::languages::UNIT;
                let index = opt(&args, "--languages-index")
                    .context("--languages-index <the languages' accepted index's content name>")?;
                let m = std::collections::BTreeMap::from([(::inputs::inputs::logical(unit), index)]);
                let a = ::inputs::inputs::open(out.root(), &m, unit)?
                    .with_context(|| format!("no accepted version of {unit}"))?;
                ::inputs::inputs::languages::table_of(&a)?
            };
            let outlines = out.path(out.get(&format!("sources/osm/{date}/outlines")).context("the pass's outlines")?);
            // (The outlines read from the NAS as it works through them: one phase.)
            let p = phase("working out the languages spoken where from the outlines");
            let s = buildstore::outlines::Outlines::open(&outlines)?.spoken(&table)?;
            std::fs::create_dir_all(&scratch)?;
            let local = scratch.join("spoken.bin");
            std::fs::write(&local, s.to_bytes())?;
            drop(p);
            let p = phase("uploading");
            let name = out.put_file("global/spoken", "bin", &local)?;
            drop(p);
            std::fs::remove_file(&local).ok();
            out.save()?;
            eprintln!("spoken: {} regions, {name}", s.regions().count());
        }
        "lakefill" => lakefill_step(&mut out, &args, &scratch)?,
        "water" => water_step(&mut out, &args, &scratch)?,
        "terrain-water" => terrain_water_step(&mut out, &args)?,
        "pass-sets" => {
            // pass-sets [--pass <date>]: the sets the pass lacks in their current filters
            // (osmpass::SETS versions), from its kept filtered planet: copied here first when
            // there's room, since osmium reads it two or three times a set (from the NAS over
            // Wi-Fi that took hours a set; over the LAN, 65 min for one set).
            let date = opt(&args, "--pass")
                .or_else(|| ::inputs::osmpass::latest_pass(out.root()))
                .context("no complete OSM pass")?;
            let wanted = !::inputs::osmpass::missing_sets(&out, &date).is_empty();
            let (src, local) = filtered_planet(&out, &date, &scratch, wanted, "then the sets")?;
            let n = ::inputs::osmpass::make_missing_sets(&mut out, &date, &src, &scratch)?;
            let p = phase("removing the copy");
            std::fs::remove_file(&local).ok();
            drop(p);
            eprintln!("pass-sets: {n} made");
        }
        "polar-points" => polar_points_step(&mut out, &args, &scratch)?,
        "outlines" => {
            // outlines [--pass <date>]: the pass's administrative and ISO 3166 outlines from its
            // outline set (inputs::osmpass::make_outlines), as sources/osm/<date>/outlines.
            let date = opt(&args, "--pass")
                .or_else(|| ::inputs::osmpass::latest_pass(out.root()))
                .context("no complete OSM pass")?;
            let s = ::inputs::osmpass::make_outlines(&mut out, &date, &scratch)?;
            eprintln!("outlines: {} made ({} repaired, {} stale)", s.outlines, s.repaired.len(), s.stale.len());
        }
        "trailends" => {
            // trailends [--pass <date>]: every hiking route's ends, worldwide, from the hikes set.
            let date = opt(&args, "--pass")
                .or_else(|| ::inputs::osmpass::latest_pass(out.root()))
                .context("no complete OSM pass")?;
            let set = out.path(
                out.get(&::inputs::osmpass::set_name(&date, "hikes"))
                    .context("the pass has no hikes set (pass-sets makes it)")?,
            );
            std::fs::create_dir_all(&scratch)?;
            let local = scratch.join("set-hikes.osm.pbf");
            let parts = Parts(&["Copying the hiking routes", "Finding their ends", "Uploading"]);
            parts.start(0);
            let p = phase("copying the hikes set here");
            p.count(set.copy_data_to_local(&local).with_context(|| format!("copy {}", set.display()))?, 1);
            drop(p);
            parts.start(1);
            let p = phase("finding their ends");
            let ends = codecs::trailends::ends(&local)?;
            drop(p);
            parts.start(2);
            let file = scratch.join("trailends.jsonl.zst");
            let p = phase("writing");
            codecs::trailends::write(&file, &ends)?;
            drop(p);
            let p = phase("uploading");
            out.put_file(&format!("work/trailends/{date}"), "jsonl.zst", &file)?;
            drop(p);
            out.save()?;
            std::fs::remove_file(&local).ok();
            eprintln!("trailends: {} ends", ends.len());
        }
        "regions-land" => {
            // regions-land [--pass <date>]: the coastline's land by 2° cell, from the pass's
            // coastline set (inputs::inputs::regions::land).
            use ::inputs::inputs::regions::land;
            let date = opt(&args, "--pass")
                .or_else(|| ::inputs::osmpass::latest_pass(out.root()))
                .context("no complete OSM pass")?;
            let set = out.path(
                out.get(&::inputs::osmpass::set_name(&date, "coastline"))
                    .context("the pass has no coastline set (pass-sets makes it)")?,
            );
            std::fs::create_dir_all(&scratch)?;
            let local = scratch.join("set-coastline.osm.pbf");
            let parts = Parts(&["Copying the coastline", "Assembling the land", "Uploading"]);
            parts.start(0);
            let p = phase("copying the coastline set here");
            p.count(set.copy_data_to_local(&local).with_context(|| format!("copy {}", set.display()))?, 1);
            drop(p);
            parts.start(1);
            let p = phase("assembling the land and cutting it by cell");
            let (bytes, n, stats) = land::make(&local, &date)?;
            drop(p);
            parts.start(2);
            let file = scratch.join("regions-land.bin");
            std::fs::write(&file, &bytes)?;
            let p = phase("uploading");
            out.put_file(&land::logical(&date), "bin", &file)?;
            drop(p);
            out.save()?;
            std::fs::remove_file(&local).ok();
            std::fs::remove_file(&file).ok();
            eprintln!("regions-land: {n} cells, {} MB; {stats:?}", bytes.len() / 1_000_000);
        }
        "reach" => reach_step(&mut out, &args, &scratch)?,
        "buildings" => {
            let workers = opt(&args, "--workers").map(|w| w.parse()).transpose()?.unwrap_or(::bld::buildtiles::WORKERS);
            ::bld::buildtiles::build(&mut out, &scratch, workers)?;
        }
        "bld-fetch" => bld_fetch_step(&mut out, &args)?,
        "bldprep" => bldprep_step(&mut out, &args)?,
        "bldtiles" => bldtiles_step(&mut out, &args)?,
        "bldfield-lo" => {
            // bldfield-lo <Q …>: each z3 tile's zoomed-out field of the 3D buildings (levels 8–4,
            // its lo pack) from its z6 tiles' mids (bld::bld::job::build_lo).
            let qs: Vec<TileId> = positional(&args)
                .iter()
                .map(|t| TileId::parse(t).filter(|u| u.z == 3).with_context(|| format!("not a z3 tile: {t}")))
                .collect::<Result<_>>()?;
            for (k, &q) in qs.iter().enumerate() {
                jobrt::control::safe_point("bldfield-lo");
                jobrt::jobs::report(k as u64, qs.len() as u64, "z3 tiles");
                let t = cost_start("bldfield-lo", &q.slash());
                ::bld::bld::job::build_lo(&mut out, q).map_err(|e| jobrt::control::stop_if_paused("bldfield-lo", e))?;
                jobrt::control::done("bldfield-lo", &q.slash());
                note_cost("bldfield-lo", &q.slash(), t);
            }
            jobrt::jobs::report(qs.len() as u64, qs.len() as u64, "z3 tiles");
        }
        "bldtile-task" => bldtile_task_step(&mut out, &args)?,
        "lake-depth" => lake_depth_step(&mut out, &args)?,
        "depth-lo" | "depth" => depth_step(&mut out, &args, step.as_str())?,
        "available" => {
            // available <available-<theme> …>: the data-available layers of each theme
            // (terrain::available; docs/steps.md §14) from the source extents' accepted version the
            // records name: the z6 tiles where a piece moved made again, the root from them, the
            // polar caps.
            use ::inputs::inputs::extents;
            let m = out.manifest.clone();
            let a = ::inputs::inputs::open(out.root(), &m, extents::UNIT)?
                .with_context(|| format!("no accepted version of {}", extents::UNIT))?;
            let p = phase("reading the pass's land");
            let land = pass_land(&out, &args, &scratch)?;
            drop(p);
            let targets = positional(&args);
            for (k, t) in targets.iter().enumerate() {
                let theme = t
                    .strip_prefix("available-")
                    .filter(|th| extents::THEMES.contains(th))
                    .with_context(|| format!("{t}: not a data-available target (available-<theme>)"))?;
                stage(k as u64, targets.len() as u64, &format!("the {theme} layers"));
                let p = phase("reading the pieces");
                let mut pieces = Vec::new();
                let mut specs = Vec::new();
                for (path, _) in a.files() {
                    if let extents::Kind::Pieces(th, id) = extents::kind(path) {
                        if th == theme {
                            let geojson = a.read(path)?;
                            pieces.extend(terrain::available::pieces(id, &geojson)?);
                            // (Its mask pieces, drawn from the build's own data: bld::bld::extents.)
                            specs.extend(::bld::bld::extents::specs(id, &geojson)?);
                        }
                    }
                }
                drop(p);
                // (The mask pieces' cells: the normalized buildings' files the records' own record
                // doesn't name read.)
                let p = phase("reading the build's own data for its mask pieces");
                // (The tiles left out, said on the progress line: the build page shows it.)
                let unit = |left: usize| {
                    format!("buildings' files ({left} z6 tiles left out: no side file of their normalized file's)")
                };
                let m = ::bld::bld::extents::masks(&mut out, theme, &specs, &|d, n, left| {
                    jobrt::jobs::report(d, n, &unit(left))
                })?;
                if !specs.is_empty() {
                    // (Every tile's, the left out too: said when nothing was to read.)
                    let all = (m.read + m.kept + m.left_out.len()) as u64;
                    jobrt::jobs::report(all, all, &unit(m.left_out.len()));
                    eprintln!(
                        "available {theme}: {} mask pieces; {} files read, {} as the record had them; {} z6 tiles left out, their side file missing or another file's (bldprep writes it){}",
                        specs.len(),
                        m.read,
                        m.kept,
                        m.left_out.len(),
                        if m.left_out.is_empty() { String::new() } else { format!(": {:?}", &m.left_out[..m.left_out.len().min(20)]) }
                    );
                }
                for ((holds, dataset), n) in &m.undeclared {
                    eprintln!(
                        "available {theme}: {n} buildings' {holds} of {dataset:?}, which no overture block declares"
                    );
                }
                let masks = m.masks;
                // (The water's side with the water layer's inland water: terrain::available::inland.)
                let water = terrain::available::inland::from_records(out.root(), &out.manifest);
                let cut = terrain::available::Cut::of_theme(&land, theme, water)?;
                drop(p);
                let p = phase("drawing the pieces' tiles");
                let made = terrain::available::build(&mut out, theme, &pieces, &masks, &cut, &|d, n| {
                    jobrt::jobs::report(d, n, "z6 tiles")
                })
                .map_err(|e| jobrt::control::stop_if_paused("available", e))?;
                drop(p);
                out.save()?;
                eprintln!(
                    "available {theme}: {} pieces; {} z6 tiles made again, {} dropped; {} packs, {} tiles; root {}; poles {:?}",
                    pieces.len() + masks.len(),
                    made.remade.len(),
                    made.dropped.len(),
                    made.packs,
                    made.tiles,
                    if made.root { "made again" } else { "as it was" },
                    made.poles
                );
            }
        }
        "available-built" => {
            // available-built [available-built-terrain]: the data-available layers of the data
            // built into the map (terrain::available::built; docs/steps.md §14) from the elevation
            // datasets' accepted version the records name.
            use terrain::available::built;
            let m = out.manifest.clone();
            let a = ::inputs::inputs::open(out.root(), &m, ::inputs::inputs::elevation::UNIT)?
                .with_context(|| format!("no accepted version of {}", ::inputs::inputs::elevation::UNIT))?;
            let want = codecs::available::layer(built::THEME, codecs::available::BUILT);
            for t in positional(&args) {
                anyhow::ensure!(t == want, "{t}: not the built set's target ({want})");
            }
            let p = phase("reading the datasets and the pass's land");
            let ds = built::datasets(&a, out.root())?;
            let land = pass_land(&out, &args, &scratch)?;
            let cut = terrain::available::Cut::new(&land, terrain::available::cut::side_of(built::THEME)?)?;
            drop(p);
            let p = phase("drawing where each dataset was used");
            let made = built::build(&mut out, &ds, &cut, &|d, n| jobrt::jobs::report(d, n, "z6 tiles"))
                .map_err(|e| jobrt::control::stop_if_paused("available-built", e))?;
            drop(p);
            out.save()?;
            eprintln!(
                "available-built: {} datasets; {} z6 tiles made again, {} dropped; {} packs, {} tiles; root {}; poles {:?}",
                ds.len(),
                made.remade.len(),
                made.dropped.len(),
                made.packs,
                made.tiles,
                if made.root { "made again" } else { "as it was" },
                made.poles
            );
        }
        "region-tiles" => {
            // region-tiles [region-tiles]: the region layer (terrain::regionlayer; docs/steps.md §15)
            // from the regions' accepted version the records name.
            let src = ::inputs::inputs::regions::read::source(out.root(), &out.manifest)?;
            let p = phase("reading the regions' geometry");
            let regions = terrain::regionlayer::regions(out.root(), &src)?;
            drop(p);
            let p = phase("drawing the regions' borders");
            let made = terrain::regionlayer::build(&mut out, &regions, &|d, n, what| {
                stage(d, n, what);
            })?;
            drop(p);
            out.save()?;
            eprintln!(
                "region-tiles: {} regions, {} arcs ({} border edges, {} split at a T-junction, {} with no region on one side); {} tiles, {} MB; {} packs written, {} as they were, {} dropped",
                regions.len(),
                made.topology.arcs,
                made.topology.borders,
                made.topology.split,
                made.topology.one_sided,
                made.tiles.iter().sum::<u64>(),
                made.bytes.iter().sum::<u64>() >> 20,
                made.written.len(),
                made.kept,
                made.dropped.len()
            );
        }
        "depth-root" => {
            let n = terrain::depth::build::build_root(&mut out)?;
            eprintln!("depth root: {n} tiles");
        }
        "trees" => {
            // trees <tile …> [--pass d] [--chm dir] [--expect-same T,…]: the tree cover
            // of z6 tiles (z6 tiles: their hi packs and mids; trees::treepacks::build_piece), or a
            // z3 tile's whole (by hand, and a lease of the old scheme: treepacks::build_with).
            // `--expect-same`: those z6 tiles made again as they are (their mids backfilled), each
            // pack as the manifest has it, else the job fails, uploading nothing for it.
            let cov = coverage_of(&out, &args)?;
            let chm = PathBuf::from(opt(&args, "--chm").unwrap_or_else(|| "data/cache/chm10".into()));
            let workers: usize = std::env::var("RAYON_NUM_THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(8);
            let ts: Vec<TileId> = positional(&args)
                .iter()
                .map(|t| {
                    TileId::parse(t)
                        .filter(|u| u.z == 3 || u.z == 6)
                        .with_context(|| format!("not a z3 or z6 tile: {t}"))
                })
                .collect::<Result<_>>()?;
            let same: BTreeSet<String> = opt(&args, "--expect-same")
                .map(|v| v.split(',').filter(|t| !t.is_empty()).map(String::from).collect())
                .unwrap_or_default();
            let named: BTreeSet<String> = ts.iter().filter(|u| u.z == 6).map(|u| u.slash()).collect();
            anyhow::ensure!(
                same.is_subset(&named),
                "--expect-same names z6 tiles not given: {:?}",
                same.difference(&named).collect::<Vec<_>>()
            );
            // Its parts, for the status (as terrain's): each tile's tree cover mapped (the trees
            // program, which says how far it is), then written.
            let n = ts.len();
            let of = |k: usize| if n > 1 { format!(" ({} of {n})", k + 1) } else { String::new() };
            let mut names: Vec<String> = Vec::new();
            for (k, u) in ts.iter().enumerate() {
                let what = if u.z == 3 { "the z3 tile's".to_string() } else { format!("{}'s", u.slash()) };
                names.push(format!("Mapping {what} tree cover{}", of(k)));
                names.push(format!("Writing {what} tree cover to the NAS{}", of(k)));
            }
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            for (k, &u) in ts.iter().enumerate() {
                // (A z6 tile the coverage has left: its "none" target, a drop.)
                if u.z == 6 && !cov.meets_rect(codecs::hipack::tile_bounds(6, u.x, u.y)) {
                    anyhow::ensure!(
                        !same.contains(&u.slash()),
                        "{}: the coverage has left it, so it can't be made as it is",
                        u.slash()
                    );
                    let n = run_drop("trees", &u.slash(), || ::trees::treepacks::drop_piece(&mut out, u))?;
                    eprintln!("trees {}: the coverage has left it; {n} files dropped", u.slash());
                    continue;
                }
                jobrt::control::safe_point("trees");
                jobrt::jobs::part(2 * k, &names);
                let t = cost_start("trees", &u.slash());
                let writing = || jobrt::jobs::part(2 * k + 1, &names);
                if u.z == 3 {
                    ::trees::treepacks::build_with(&mut out, &cov, u, &chm, &scratch, workers, &writing)?;
                } else {
                    // (What it reads of the coverage that could change what it makes, its mask in
                    // its blocks' live cells, recorded with its packs: its key moves only once
                    // that does, buildstore::asked.)
                    use ::trees::treepacks::{mask_answer, mask_question};
                    let reask = |q: &str| mask_answer(&cov, u, q);
                    let mut asked = Some(buildstore::asked::Run::start_target(
                        &out,
                        "trees",
                        &u.slash(),
                        &cov,
                        pipeline::agent::idents::inside_geo(&cov, u),
                        &reask,
                    )?);
                    ::trees::treepacks::build_piece(
                        &mut out,
                        &cov,
                        u,
                        &chm,
                        &scratch,
                        workers,
                        same.contains(&u.slash()),
                        &writing,
                        &mut |out, live| {
                            let q = mask_question(live);
                            let a = mask_answer(&cov, u, &q).context("a mask question")?;
                            asked.take().context("a run's record put once")?.put(out, vec![(q, a)])
                        },
                    )
                    // (The trees program paused at a row it kept, exiting PAUSED_EXIT: the job
                    // ends paused, the z6 tile resumed from its rows.)
                    .map_err(|e| jobrt::control::stop_if_paused("trees", e))?;
                }
                jobrt::control::done("trees", &u.slash());
                note_cost("trees", &u.slash(), t);
            }
        }
        "trees-lo" => {
            // trees-lo <z3 tile …> [--pass d]: each z3 tile's zoomed-out tree cover (its lo packs)
            // assembled from its z6 tiles' mids (trees::treepacks::build_lo).
            let cov = coverage_of(&out, &args)?;
            let workers: usize = std::env::var("RAYON_NUM_THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(8);
            let qs: Vec<TileId> = positional(&args)
                .iter()
                .map(|t| TileId::parse(t).filter(|u| u.z == 3).with_context(|| format!("not a z3 tile: {t}")))
                .collect::<Result<_>>()?;
            for (k, &q) in qs.iter().enumerate() {
                jobrt::jobs::report(k as u64, qs.len() as u64, "z3 tiles");
                // (A z3 tile with no z6 tile the coverage meets: its "none" assembly, a drop.)
                if ::trees::treepacks::listed(&cov, &out.manifest).pieces_of(&q.slash()).next().is_none() {
                    let n = run_drop("trees-lo", &q.slash(), || ::trees::treepacks::drop_lo(&mut out, q))?;
                    eprintln!("trees-lo {}: no z6 tile; {n} lo packs dropped", q.slash());
                    continue;
                }
                jobrt::control::safe_point("trees-lo");
                let t = cost_start("trees-lo", &q.slash());
                ::trees::treepacks::build_lo(&mut out, &cov, q, &scratch, workers)?;
                jobrt::control::done("trees-lo", &q.slash());
                note_cost("trees-lo", &q.slash(), t);
            }
            jobrt::jobs::report(qs.len() as u64, qs.len() as u64, "z3 tiles");
        }
        "trees-coverage" => {
            // trees-coverage <z3 tile> --out <file> [--pass d]: the coverage the trees program reads
            // there (its cov.json), to run it by hand. It only reads: nothing is saved.
            let cov = coverage_of(&out, &args)?;
            let t = positional(&args).first().cloned().context("a z3 tile")?;
            let q = TileId::parse(&t).filter(|u| u.z == 3).with_context(|| format!("not a z3 tile: {t}"))?;
            let f = PathBuf::from(opt(&args, "--out").context("--out <file>")?);
            std::fs::write(&f, serde_json::to_vec(&::trees::treepacks::coverage_json(&cov, q))?)?;
            return Ok(());
        }
        "treeblock-task" => {
            // treeblock-task <6/x/y> --row y --out dir [--pass d]: a row's task folder (z6 tile
            // 6/x/y's blocks in zoom-8 row y that the coverage meets), its arguments and its blocks'
            // tiles as the NAS has them (for tools/check/treeblock-same.mjs). It only reads.
            let cov = coverage_of(&out, &args)?;
            let t = positional(&args)
                .first()
                .and_then(|t| TileId::parse(t))
                .filter(|u| u.z == 6)
                .context("treeblock-task <6/x/y> --row y")?;
            let y: u32 = opt(&args, "--row").context("--row y")?.parse()?;
            let shapes = ::trees::trees::mask::Shapes::parse(&serde_json::to_string(
                &::trees::treepacks::coverage_json(&cov, t),
            )?)?;
            let row: Vec<(u32, u32)> = ::trees::trees::task::rows_of(&::trees::trees::blocks_of(&shapes, 6, t.x, t.y))
                .into_iter()
                .flatten()
                .filter(|b| b.1 == y)
                .collect();
            anyhow::ensure!(!row.is_empty(), "{}: no block of row {y} meets the coverage", t.slash());
            let dir = PathBuf::from(opt(&args, "--out").context("--out dir")?);
            treeblock_task(&out, &cov, &row, &dir)?;
            return Ok(());
        }
        "terrainsub-task" => {
            // terrainsub-task <6/x/y> --out dir [--group 8/x/y] [--pass d]: z6 tile 6/x/y's z8 subtrees
            // as groups (terrain::terrain_task::groups), each group's task file as the
            // z6 tile's run cuts it (out/<x>-<y>/u/in.sect, by its first subtree; `--group`: that
            // group's alone), a line each said (its subtrees, tiles, bytes, predicted memory). It
            // only reads (AWS's raw tiles copied to this Mac's cache, as a terrain run does).
            let cov = coverage_of(&out, &args)?;
            let t = positional(&args)
                .first()
                .and_then(|t| TileId::parse(t))
                .filter(|u| u.z == 6)
                .context("terrainsub-task <6/x/y> --out dir")?;
            let dir = PathBuf::from(opt(&args, "--out").context("--out dir")?);
            let only = opt(&args, "--group")
                .map(|g| terrain::terrain_task::parse_subtrees(&g))
                .transpose()?
                .and_then(|v| v.first().copied());
            let raw_dir = PathBuf::from(
                opt(&args, "--raw").unwrap_or_else(|| out.scratch.join("aws-terrarium").to_string_lossy().into_owned()),
            );
            let raw = raw_tiles(&out, &raw_dir)?;
            let sets = zoom_sets(&out)?;
            let pool = base_pool(&out, 6, &[(t.x, t.y)])?;
            let levels = terrain::terrain_pack::piece_levels(&cov, &sets, (t.x, t.y));
            let t0 = std::time::Instant::now();
            let groups = terrain::terrain_task::groups(&levels);
            println!(
                "{}",
                serde_json::json!({ "piece": t.slash(), "tiles": levels.iter().map(|(_, v)| v.len()).sum::<usize>(), "groups": groups.iter().map(|g| terrain::terrain_task::subtrees_arg(g)).collect::<Vec<_>>(), "secs": t0.elapsed().as_secs_f64() })
            );
            for g in &groups {
                if only.is_some_and(|f| !g.contains(&f)) {
                    continue;
                }
                let lv = terrain::terrain_task::levels_of(&levels, &g.iter().copied().collect(), true);
                let path = dir.join(format!("{}-{}", g[0].0, g[0].1)).join("u").join(terrain::terrain_task::INPUT);
                let t0 = std::time::Instant::now();
                let c = with_fills(&raw, &pool, &cov, &sets, &|_, _| false, |tiles, src| {
                    terrain::terrain_task::cut((t.x, t.y), g, &lv, tiles, src, &path)
                })?;
                println!(
                    "{}",
                    serde_json::json!({ "group": terrain::terrain_task::subtrees_arg(g), "tiles": c.tiles, "made": c.made.len(), "raw": c.raw, "bytes": c.bytes, "mem_mb": terrain::terrain_task::mem_mb(c.bytes, &lv), "secs": t0.elapsed().as_secs_f64() })
                );
            }
            return Ok(());
        }
        "terrain-same" => {
            // terrain-same <6/x/y | 3/x/y | 10/x/y> [--raw dir] [--pass d] [--regions dir]:
            // z6 tile 6/x/y made as its job makes it (terrain::terrain_pack::make_piece), its hi
            // pack and mid written in the scratch folder only; or z3 tile 3/x/y's lo tiles as its
            // terrain-lo job makes them (make_lo),
            // its lo pack written there; or z10 tile 10/x/y's deep pack and mid as its terrain-deep
            // job makes them (terrain::terrain_deep). Their content names said beside the
            // manifest's (the same inputs give the same bytes), with the time. It only reads the NAS
            // (AWS's raw tiles copied to this Mac's cache, as a terrain run does).
            let cov = coverage_of(&out, &args)?;
            let t = positional(&args)
                .first()
                .and_then(|t| TileId::parse(t))
                .filter(|u| u.z == 6 || u.z == 3 || u.z == terrain::terrain_deep::PACK_Z)
                .context("terrain-same <6/x/y | 3/x/y | 10/x/y>")?;
            let raw_dir = PathBuf::from(
                opt(&args, "--raw").unwrap_or_else(|| out.scratch.join("aws-terrarium").to_string_lossy().into_owned()),
            );
            let raw = raw_tiles(&out, &raw_dir)?;
            if t.z == terrain::terrain_deep::PACK_Z {
                return terrain_same_deep(&out, &raw, &cov, (t.x, t.y));
            }
            let lo = t.z == 3;
            let t0 = std::time::Instant::now();
            let (made, mid) = if lo {
                let [(q, ts)]: [(TileId, Vec<(u32, u32)>); 1] =
                    z3s_named(&cov, &args, "terrain-same")?.try_into().ok().context("terrain-same <3/x/y>")?;
                anyhow::ensure!(!ts.is_empty(), "{} has no z6 tile near the coverage", q.slash());
                let sets = zoom_sets(&out)?;
                let pool = base_pool(&out, 3, &[(q.x, q.y)])?;
                let (lo, _) = with_fills(&raw, &pool, &cov, &sets, &|_, _| false, |tiles, src| {
                    terrain::terrain_pack::make_lo(&out, tiles, (q.x, q.y), &ts, src, &|_, _, _| {})
                })?;
                (lo, None)
            } else {
                let sets = zoom_sets(&out)?;
                let deep = terrain::terrain_deep::read_mids(&out, (t.x, t.y))?;
                let keys = |x: u32, y: u32| deep.quads.contains_key(&(x, y));
                let mut pool = base_pool(&out, 6, &[(t.x, t.y)])?;
                pyramids_arg(&mut pool, &args);
                let levels = terrain::terrain_pack::piece_levels(&cov, &sets, (t.x, t.y));
                // (On its threads file's grant as it changes, as its terrain-hi target runs it:
                // jobrt::control::on_grant_live; without the file, as it is.)
                let (hi, mid) = with_fills(&raw, &pool, &cov, &sets, &keys, |tiles, src| {
                    jobrt::control::on_grant_live(|| {
                        eprintln!("terrain-same {}: making its levels", t.slash());
                        terrain::terrain_pack::make_piece_from(tiles, src, levels, deep.clone())
                    })
                })?;
                (hi, Some(mid))
            };
            let secs = t0.elapsed().as_secs_f64();
            let n = made.len();
            let mut it = made.into_iter().map(|(z, x, y, b)| {
                let n = b.len() as u32;
                (z, x, y, b, n)
            });
            let kind = if lo { "lo" } else { "hi" };
            let pack = layers::write_pack_local(
                &out,
                "terrain",
                codecs::terrain_codec::ENCODING,
                false,
                kind,
                (t.z, t.x, t.y),
                &mut it,
            )?;
            let made = pack.as_ref().map(|p| p.content_name()).transpose()?;
            let pl = format!("layers/terrain/{kind}/{}-{}-{}", t.z, t.x, t.y);
            let mut said = serde_json::json!({ "tile": t.slash(), "tiles": n, "secs": secs, "fetched_bytes": buildstore::fetch::fetched_bytes(), kind: made, format!("{kind}_manifest"): out.get(&pl) });
            if let Some(mid) = mid {
                let ml = terrain::terrain_pack::mid_logical(t.x, t.y);
                let mid_path = out.scratch_file(&format!("{ml}.sect"));
                terrain::terrain_pack::write_mid(&mid_path, (t.x, t.y), &mid)?;
                let mid_made = store::naming::content_name(&ml, &store::naming::hash16_file(&mid_path)?, "sect");
                said["mid"] = mid_made.into();
                said["mid_manifest"] = out.get(&ml).into();
            }
            println!("{said}");
            return Ok(());
        }
        "prune" => prune_step(&mut out, &args)?,
        "stations" => {
            // stations --pass <date> [--geojson file]: the pass's rail set's stops as the stations' tiles.
            let date = opt(&args, "--pass").context("--pass <date>")?;
            let gj = opt(&args, "--geojson").map(PathBuf::from);
            stage(0, 1, "making the rail stops' tiles");
            let (n, tiles) = landmarks::ovconv::stations_job(&mut out, &date, gj.as_deref())?;
            eprintln!("stations: {n} stops in {tiles} tiles");
        }
        "ferries" => {
            // ferries --pass <date> [--gtfs-index <index>]: the pass's ferries set (landmarks::ferries),
            // as blocks.
            let date = opt(&args, "--pass").context("--pass <date>")?;
            let statics = static_timetables(&out, &args)?;
            stage(0, 1, "finding the ferries and their blocks");
            let n = landmarks::ovconv::ferries_job(&mut out, &date, &statics)?;
            eprintln!("ferries: {n} blocks");
        }
        "rail-feeds" => rail_feeds_step(&mut out, &args, &scratch)?,
        "rail" => rail_step(&mut out, &args, &scratch)?,
        "timetables-todo" => {
            // timetables-todo [--pass d] [--regions dir] [--out dir]: the timetables' to-do list
            // into the static timetables' todo/ under the root (or --out), and the report of the
            // routes matching nothing on the map (roads::timetables), from the rail and ferries
            // jobs' z6 tiles.
            let cov = coverage_of(&out, &args)?;
            let to = opt(&args, "--out").map_or_else(|| out.root().clone(), store::nasfs::NasRoot::from_arg);
            let asked = buildstore::asked::Run::start(&out, "timetables-todo", &cov, &buildstore::asked::no_questions)?;
            let lease = jobrt::budget::lease::Leasing::for_job();
            let r = roads::timetables::run(&mut out, asked.asking(), &to, lease.as_ref())?;
            asked.put(&mut out, Vec::new())?;
            out.save()?;
            eprintln!("timetables-todo: {} rail and {} ferry lines with no timetable ({:.0} km), {} routes matching nothing on the map", r.rail, r.ferry, r.km, r.unmatched);
        }
        "terrain-root" => {
            // terrain-root: the root pack (z0–2) from the lo packs' z3 tiles, a quarter outside
            // every region the relief's (terrain::terrain_pack::build_root).
            let cov = coverage_of(&out, &args)?;
            let raw_dir = PathBuf::from(
                opt(&args, "--raw").unwrap_or_else(|| out.scratch.join("aws-terrarium").to_string_lossy().into_owned()),
            );
            let p = phase("opening the relief's tiles");
            let raw = raw_tiles(&out, &raw_dir)?;
            let sets = zoom_sets(&out)?;
            let pool = base_pool(&out, 0, &[(0, 0)])?;
            drop(p);
            // (Paused mid-sampling: nothing of it put.)
            let n = with_fills(&raw, &pool, &cov, &sets, &|_, _| false, |tiles, src| {
                terrain::terrain_pack::build_root(&mut out, tiles, src)
            })
            .map_err(|e| jobrt::control::stop_if_paused("terrain-root", e))?;
            eprintln!("terrain root: {n} tiles");
            pack_raw(&out, &raw_dir);
        }
        "slope-root" => {
            let n = terrain::slope_pack::build_root(&mut out)?;
            eprintln!("slope root: {n} tiles");
        }
        // The polar caps (terrain::polar; docs/polar.md): blocks named "s/4/x/y", roots by pole.
        "polar-terrain" | "polar-slope" => {
            let ts: Vec<_> = positional(&args)
                .iter()
                .map(|t| terrain::polar::parse_target(t).with_context(|| format!("{t}: not a polar block (s/4/x/y)")))
                .collect::<Result<_>>()?;
            if step == "polar-terrain" {
                terrain::polar::terrain_step(&mut out, &ts)?;
            } else {
                terrain::polar::slope_step(&mut out, &ts)?;
            }
        }
        "polar-root" => {
            let cov = coverage_of(&out, &args)?;
            for p in positional(&args) {
                let pole = roadcore::polar::Pole::of_letter(&p).with_context(|| format!("{p}: not a pole (n or s)"))?;
                // (A pole's failure named its own: jobrt::control::failed_on.)
                terrain::polar::root_step(&mut out, pole, &terrain::polar::built(&cov, pole))
                    .map_err(|e| jobrt::control::failed_on(e, "polar-root", &[&terrain::polar::root_target(pole)]))?;
            }
        }
        "put" => {
            // put <logical> <ext> <file>: upload a file under a logical name (manual operations).
            let p = positional(&args);
            let (Some(l), Some(ext), Some(f)) = (p.first(), p.get(1), p.get(2)) else {
                bail!("put <logical> <ext> <file>")
            };
            let tmp = scratch.join(format!("put-{}", std::path::Path::new(f).file_name().unwrap().to_string_lossy()));
            std::fs::create_dir_all(&scratch)?;
            store::sys::copy_data(f, &tmp)?;
            let name = out.put_file(l, ext, &tmp)?;
            eprintln!("{l} -> {name}");
        }
        s => bail!("unknown step {s:?} (see the usage at the top of scenic-build.rs)"),
    }
    out.save()?;
    eprintln!("{step}: done in {:.0?}", t0.elapsed());
    Ok(())
}

// ---- road values ---------------------------------------------------------------------------

/// A z6 tile's road values file: the values per way, and the ways by road (sorted (road, way index)
/// pairs, for the server's whole-road lookups).
fn put_roads(out: &mut Out, u: TileId, recs: &[codecs::legacy::RoadRec]) -> Result<String> {
    let mut byroad: Vec<[u64; 2]> = recs.iter().enumerate().map(|(i, r)| [r.road, i as u64]).collect();
    byroad.sort_unstable();
    put_sect(
        out,
        &format!("global/roads/{}", u.dash()),
        serde_json::json!({"fmt": 1, "unit": u.slash()}),
        &[("roads", b(recs)), ("byroad", b(&byroad))],
    )
}

/// A z6 tile's road ids (`buildstore::out::ROAD_IDS`): its road values' roads, sorted, each once, as
/// section "ids" (u64); what the road → z6 tiles index reads of it (`roadunits`).
fn put_road_ids(out: &mut Out, u: TileId, recs: &[codecs::legacy::RoadRec]) -> Result<String> {
    let ids = road_ids(recs);
    put_sect(
        out,
        &format!("{}{}", buildstore::out::ROAD_IDS, u.dash()),
        serde_json::json!({"fmt": 1, "unit": u.slash()}),
        &[("ids", b(&ids))],
    )
}

/// Road values' roads, sorted, each once.
fn road_ids(recs: &[codecs::legacy::RoadRec]) -> Vec<u64> {
    let mut ids: Vec<u64> = recs.iter().map(|r| r.road).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn put_sect(out: &mut Out, logical: &str, meta: serde_json::Value, sections: &[(&str, &[u8])]) -> Result<String> {
    let local = sect_local(out, logical, meta, sections)?;
    out.put_file(logical, "sect", &local)
}

/// `put_sect`, its upload put off (buildstore::out::Out::put_file_later).
fn put_sect_later(out: &mut Out, logical: &str, meta: serde_json::Value, sections: &[(&str, &[u8])]) -> Result<()> {
    let local = sect_local(out, logical, meta, sections)?;
    out.put_file_later(logical, "sect", &local)
}

/// A sectioned file (store::sect) written in the scratch folder, to upload as `logical`.
fn sect_local(out: &Out, logical: &str, meta: serde_json::Value, sections: &[(&str, &[u8])]) -> Result<PathBuf> {
    let local = out.scratch_file(&format!("{logical}.sect"));
    let mut w = store::sect::SectWriter::create(&local, meta)?;
    for (n, bytes) in sections {
        w.add(n, bytes)?;
    }
    w.finish()?;
    Ok(local)
}

// ---- base packs, locally ------------------------------------------------------------------

/// Every z6 tile's base pack and road values, copied into `cache` when missing, opened.
/// Every z6 tile's base pack and road values, opened from local copies: this Mac's mirror's when it
/// has them (`mirror`, the server's: same content names, so no second copy), else the cache's,
/// copied from the NAS when missing. Cached files no z6 tile uses any more go first, so the cache
/// holds at most one copy of what the mirror lacks.
/// The z6 tiles of the manifest owning tiles `only` (z`z`: `build::owners_of`, the owners their keys
/// read), by the reaches of pass `pass` (else the latest) and every base pack's extent
/// (codecs::extents: the lead's, those it lacks read from their headers): None (every z6 tile)
/// when no tiles are named, the reaches or extents can't be read, or a z6 tile isn't in the reaches
/// (said).
fn owners_here(out: &Out, pass: Option<String>, z: u8, only: &[TileId]) -> Option<BTreeSet<TileId>> {
    if only.is_empty() {
        return None;
    }
    let date = pass.or_else(|| ::inputs::osmpass::latest_pass(out.root()))?;
    let mut reach = match roads::reach::Reaches::load(out.root(), &out.manifest, &date) {
        Ok(Some(r)) => r,
        Ok(None) => {
            eprintln!("no reaches for the pass of {date}: every unit's base pack opened");
            return None;
        }
        Err(e) => {
            eprintln!("the pass's reaches ({e:?}): every unit's base pack opened");
            return None;
        }
    };
    // (A z6 tile the reaches don't know: where its ways lie isn't known, so neither are the owners.)
    if let Some(u) = out
        .manifest
        .keys()
        .filter_map(|k| k.strip_prefix("base/").and_then(TileId::parse))
        .find(|&u| reach.get(u).is_none())
    {
        eprintln!("unit {} isn't in the reaches of the pass of {date}: every unit's base pack opened", u.slash());
        return None;
    }
    let p = phase("reading the base packs' extents");
    // (The lead's kept extents, those it lacks read here from this job's packs' headers: in memory
    // only, the lead keeps the file.)
    reach.extents = match codecs::extents::fill(out.root(), &out.manifest, std::mem::take(&mut reach.extents)) {
        Ok((e, read)) => {
            if read > 0 {
                eprintln!("extents: {read} base packs' headers read (not kept yet by the lead)");
            }
            e
        }
        Err(e) => {
            eprintln!("the base packs' extents ({e:#}): every unit's base pack opened");
            return None;
        }
    };
    drop(p);
    let bad = outside_their_ways(&out.manifest, &reach);
    if !bad.is_empty() {
        eprintln!(
            "WARNING: base packs of {} lie outside where the reaches put their ways (built by other reaches?): their own extents taken in, as the tiles' keys take them in",
            bad.iter().map(|u| u.slash()).collect::<Vec<_>>().join(", ")
        );
    }
    let tiles: Vec<(u8, u32, u32)> = only.iter().map(|t| (z, t.x, t.y)).collect();
    debug_assert!(only.iter().all(|t| t.z == z));
    Some(pipeline::agent::build::owners_of(Some(&reach), &out.manifest, &tiles))
}

/// The manifest's z6 tiles whose base pack's extent (kept with `reach`) isn't all inside where
/// `reach` puts their ways (`build::unit_ways`): z6 tiles built by other reaches.
fn outside_their_ways(m: &BTreeMap<String, String>, reach: &roads::reach::Reaches) -> Vec<TileId> {
    m.iter()
        .filter_map(|(l, c)| Some((l.strip_prefix("base/").and_then(TileId::parse)?, reach.extents.get(c)?)))
        .filter(|(u, e)| {
            let w = pipeline::agent::build::unit_ways(Some(reach), *u);
            !(e[0] >= w[0] && e[1] >= w[1] && e[2] <= w[2] && e[3] <= w[3])
        })
        .map(|(u, _)| u)
        .collect()
}

/// The base packs a pack or lo job of tiles `only` (z`z`) reads: its tiles' owners
/// (`owners_here`), every z6 tile when they can't be told; each read only where its ways reach the
/// tiles (`open_units`).
fn open_for_tiles(
    out: &Out,
    cache: &Path,
    mirror: Option<&Path>,
    pass: Option<String>,
    z: u8,
    only: &[TileId],
) -> Result<(Vec<BasePack>, Reads)> {
    let boxes: Vec<hipack::Bounds> = only.iter().map(|t| tile_bounds(t.z, t.x, t.y)).collect();
    let boxes = (!only.is_empty()).then_some(&boxes[..]);
    open_units(out, cache, mirror, owners_here(out, pass, z, only).as_ref(), boxes)
}

/// The files a job read its base packs into (`open_units`), deleted when it's dropped (the job
/// done or failed; a job killed leaves them in its scratch, for room-making), and the bytes it read
/// from the NAS and the seconds it took (at least 1): the rate the job weighed on the NAS as it read.
struct Reads {
    files: Vec<PathBuf>,
    bytes: u64,
    secs: u64,
}

impl Reads {
    /// Notes the job's NAS reads on the target being measured (buildstore::costin: `nas_read` and
    /// `nas_secs`, the same on each of its targets, so each says the job's own rate as it read:
    /// agentcore::needs::nas_rate).
    fn note(&self) {
        buildstore::costin::set("nas_read", self.bytes);
        buildstore::costin::set("nas_secs", self.secs);
    }
}

impl Drop for Reads {
    fn drop(&mut self) {
        for p in &self.files {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// The base packs (with their road values) of the manifest's z6 tiles, of only those in `owning`
/// when given, each only where its ways reach `boxes` (all of it: None): from this Mac's mirror
/// when it has them (whole, mapped), else read in part from the NAS (codecs::basepart: the byte
/// ranges of the chunks of ways meeting the z6 tiles, copied into sparse files at the top of the
/// job's scratch, where the agent counts the disk it takes, and mapped; deleted as the `Reads`
/// returned is dropped). Their way indexes are kept in `cache` by content name
/// (`basepart::index_path`), a few kB each; whatever else is there (whole packs as jobs copied
/// them before Task #396, indexes of packs replaced since) goes.
fn open_units(
    out: &Out,
    cache: &Path,
    mirror: Option<&Path>,
    owning: Option<&BTreeSet<TileId>>,
    boxes: Option<&[hipack::Bounds]>,
) -> Result<(Vec<BasePack>, Reads)> {
    let _p = phase("getting the z6 tiles' base packs here");
    std::fs::create_dir_all(cache)?;
    let mut all: Vec<(String, String, String)> = Vec::new();
    for (k, v) in &out.manifest {
        if let Some(u) = k.strip_prefix("base/") {
            let roads = out.get(&format!("global/roads/{u}")).with_context(|| format!("no road values for {u}"))?;
            all.push((u.to_string(), v.clone(), roads.to_string()));
        }
    }
    // (Every z6 tile's index kept: another job's tiles may need it. One a running job holds stays
    // anyway: prune_cache.)
    let kept: Vec<String> = all.iter().map(|(_, b, _)| format!("{b}.idx")).collect();
    prune_cache(cache, &kept.iter().map(String::as_str).collect())?;
    let units: Vec<&(String, String, String)> = all
        .iter()
        .filter(|(u, _, _)| owning.is_none_or(|o| TileId::parse(u).is_some_and(|u| o.contains(&u))))
        .collect();
    let mut reads = Reads { files: Vec::new(), bytes: 0, secs: 0 };
    let read0 = std::time::Instant::now();
    let mut packs = Vec::with_capacity(units.len());
    let mut read = codecs::basepart::Read::default();
    let mut said = std::time::Instant::now();
    for (k, (u, base, roads)) in units.iter().enumerate() {
        if k == 0 || said.elapsed() >= std::time::Duration::from_secs(1) {
            said = std::time::Instant::now();
            jobrt::jobs::report(k as u64, units.len() as u64, "z6 tiles' base packs here");
        }
        // (The mirror renames a file into place only once it's copied and checked, and deletes
        // one only under an exclusive lock: held here under a shared one, it stays.)
        let mut local = Vec::new();
        for name in [base, roads] {
            if let Some(m) = mirror.map(|m| m.join(name)) {
                if let Some(m) =
                    store::cachefile::hold_untouched(&m).with_context(|| format!("hold {}", m.display()))?
                {
                    local.push(m);
                }
            }
        }
        if let [b, r] = &local[..] {
            packs.push(BasePack::open(b, r).with_context(|| format!("unit {u}"))?);
            continue;
        }
        let to = [base, roads].map(|n| out.scratch_file(&format!("read/{n}")));
        reads.files.extend(to.iter().cloned());
        // (Read through basepart's watched copies, by path: tests/nas_access.rs.)
        let (bp, n) = codecs::basepart::open(
            &out.path(base).unchecked_path(),
            &out.path(roads).unchecked_path(),
            &codecs::basepart::index_path(cache, base),
            [&to[0], &to[1]],
            boxes,
        )
        .with_context(|| format!("unit {u}: its base pack read from the NAS"))?;
        jobrt::timings::count(n.bytes, 2);
        reads.bytes += n.bytes;
        read += n;
        packs.push(bp);
    }
    reads.secs = read0.elapsed().as_secs().max(1);
    jobrt::jobs::report(units.len() as u64, units.len() as u64, "z6 tiles' base packs here");
    let whole: u64 = packs.iter().map(|bp| bp.bytes()).sum();
    eprintln!(
        "base packs: {} units, {} MB read from the NAS in {} reads (their files: {} MB)",
        packs.len(),
        read.bytes >> 20,
        read.reads,
        whole >> 20
    );
    Ok((packs, reads))
}

/// Removes from `cache` every file not in `keep` (content names relative to it), and leftovers of
/// interrupted copies, but those a running job holds (store::cachefile::try_remove).
fn prune_cache(cache: &Path, keep: &BTreeSet<&str>) -> Result<()> {
    let mut stack = vec![cache.to_path_buf()];
    let mut freed = 0u64;
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir)?.flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(p);
                continue;
            }
            let rel = p.strip_prefix(cache).unwrap_or(&p).to_string_lossy().into_owned();
            // (Not one another job uses: store::cachefile.)
            if !keep.contains(rel.as_str()) {
                if let store::cachefile::Removed::Freed(n) = store::cachefile::try_remove(&p) {
                    freed += n;
                }
            }
        }
    }
    if freed > 0 {
        eprintln!("cache: {} MB of replaced base packs removed", freed >> 20);
    }
    Ok(())
}

/// The z-level tiles any way of `packs` touches.
fn tiles_touched(packs: &[BasePack], z: u8) -> Result<BTreeSet<TileId>> {
    let mut set = BTreeSet::new();
    for bp in packs {
        for bb in bp.bboxes()? {
            let a = TileId::of_point(z, [bb[0], bb[3]]);
            let c = TileId::of_point(z, [bb[2], bb[1]]);
            for x in a.x..=c.x {
                for y in a.y..=c.y {
                    set.insert(TileId { z, x, y });
                }
            }
        }
    }
    Ok(set)
}

fn parse_tiles(list: &[String], z: u8) -> Result<Vec<TileId>> {
    list.iter()
        .map(|s| TileId::parse(s).filter(|u| u.z == z).with_context(|| format!("not a z{z} tile: {s}")))
        .collect()
}

// ---- pack(T) --------------------------------------------------------------------------------

fn pack(out: &mut Out, cache: &Path, mirror: Option<&Path>, pass: Option<String>, only: &[String]) -> Result<()> {
    let parts = Parts(&["Getting the z6 tiles' base packs here", "Drawing the map tiles"]);
    parts.start(0);
    let only = parse_tiles(only, 6)?;
    // (Only the tiles' owners: no other z6 tile's ways come into them.)
    let (packs, reads) = open_for_tiles(out, cache, mirror, pass, 6, &only)?;
    let refs: Vec<&BasePack> = packs.iter().collect();
    let p = phase("finding the tiles they touch");
    let ts: Vec<TileId> = if only.is_empty() { tiles_touched(&packs, 6)?.into_iter().collect() } else { only };
    drop(p);
    eprintln!("pack: {} tiles from {} units", ts.len(), packs.len());
    parts.start(1);
    let n = ts.len() as u64;
    // (Within a tile: its ways read, then its tiles drawn, then written.)
    let at = |k: usize, f: f64| jobrt::jobs::report_f(k as f64 + f, n, "map tiles");
    // (Each tile's uploads go on beside the next tile's work: it's noted done once they've landed.)
    let mut landing = Landing::default();
    for (k, t) in ts.iter().enumerate() {
        // (A safe point before each tile: with the build pausing, the job ends here.)
        landing.safe_point(out, "pack", || ())?;
        // (What each tile takes, for the lead's offers by the measures: docs/pool.md §7.7.)
        let c = cost_start("pack", &t.slash());
        at(k, 0.0);
        let tb = tile_bounds(t.z, t.x, t.y);
        // (Each stage of a tile's: one phase over the tiles.)
        let p = phase("gathering ways from the base packs");
        let near: Vec<&BasePack> = refs.iter().copied().filter(|bp| meets(bp.extent, tb)).collect();
        let in_t = landing.after(out, |_| hipack::ways_in(&near, tb))?;
        drop(p);
        // (Its inputs' measures: the base packs it meets, their bytes, its ways.)
        buildstore::costin::set("units", near.len() as u64);
        buildstore::costin::add("bytes", near.iter().map(|bp| bp.bytes()).sum());
        buildstore::costin::set("ways", in_t.len() as u64);
        // (What the job read from the NAS, and over what time: needs::HALO_STEPS.)
        reads.note();
        if in_t.is_empty() {
            // No ways here (any more): what an earlier build made for the tile goes.
            drop_entries(out, &pipeline::agent::build::pack_files(*t))?;
            note_cost("pack", &t.slash(), c);
            jobrt::control::done("pack", &t.slash());
            continue;
        }
        let p = phase("drawing road and rail tiles");
        let win = landing.after(out, |_| hipack::way_inputs(&near, &in_t))?;
        at(k, 0.25);
        let (roads, rails) = hipack::tiles(&win, 6, t.x, t.y, 9..=14);
        drop(p);
        at(k, 0.6);
        // (Its packs' uploads put off: they go on beside its hidata's making and the next tile's
        // work, and it's noted done once they've landed.)
        let p = phase("writing road and rail packs");
        for (layer, enc) in pipeline::agent::build::MAP_TILE_LAYERS.into_iter().zip([&roads, &rails]) {
            let mut it = enc.iter().map(|e| {
                let (z, x, y) = roadcore::archive::tile_zxy(e.key);
                (z, x, y, e.gz.clone(), e.raw_len as u32)
            });
            match layers::write_pack_local(out, layer, "rt7", true, "hi", (6, t.x, t.y), &mut it)? {
                Some(lp) => out.put_file_later(&lp.logical, "pack", &lp.local)?,
                None => drop_entries(out, &[layers::hi_logical(layer, t.x, t.y)])?,
            }
        }
        drop(p);
        at(k, 0.75);
        let p = phase("making hidata");
        let hd = landing.after(out, |_| hipack::hidata(*t, &near, &in_t))?;
        // The zoomed-out summaries (docs/phase5.md), from the same parts.
        let ls = roadcore::lsum::build(&hd.parts, &hd.psamples, &hd.pch, &hd.here, &hd.railinfo);
        drop(p);
        let p = phase("writing hidata");
        put_sect_later(
            out,
            &pipeline::agent::build::hidata_logical(*t),
            serde_json::json!({"fmt": 1, "tile": t.slash(), "here": hd.here.len(), "parts": hd.parts.len(), "lsum": roadcore::lsum::LSUM_V}),
            &[
                ("here", b(&hd.here)),
                ("ends", b(&hd.ends)),
                ("parts", b(&hd.parts)),
                ("psamples", b(&hd.psamples)),
                ("pch", b(&hd.pch)),
                ("railinfo", b(&hd.railinfo)),
                ("railstr", &hd.railstr),
                ("lparts", b(&ls.lparts)),
                ("lbins", b(&ls.lbins)),
                ("lrparts", b(&ls.lrparts)),
                ("lrbins", b(&ls.lrbins)),
            ],
        )?;
        drop(p);
        let said = format!(
            "pack {} ({}/{}): {} ways, {} road tiles, {} parts",
            t.slash(),
            k + 1,
            ts.len(),
            in_t.len(),
            roads.len(),
            hd.parts.len()
        );
        landing.then(out, "pack", &t.slash(), said, c)?;
    }
    landing.land(out)?;
    jobrt::jobs::report(n, n, "map tiles");
    Ok(())
}

/// Drops logical names from the manifest (outputs a step no longer makes), saving when any went.
fn drop_entries(out: &mut Out, logicals: &[String]) -> Result<()> {
    let gone: Vec<&String> = logicals.iter().filter(|l| out.get(l).is_some()).collect();
    for l in &gone {
        out.remove(l);
    }
    if !gone.is_empty() {
        out.save()?;
    }
    Ok(())
}

// ---- lo packs -------------------------------------------------------------------------------

fn lo(out: &mut Out, cache: &Path, mirror: Option<&Path>, pass: Option<String>, only: &[String]) -> Result<()> {
    let parts = Parts(&["Getting the z6 tiles' base packs here", "Drawing the zoomed-out tiles"]);
    parts.start(0);
    let only = parse_tiles(only, 3)?;
    let (packs, reads) = open_for_tiles(out, cache, mirror, pass, 3, &only)?;
    let refs: Vec<&BasePack> = packs.iter().collect();
    let p = phase("finding the tiles they touch");
    let qs: Vec<TileId> = if only.is_empty() { tiles_touched(&packs, 3)?.into_iter().collect() } else { only };
    drop(p);
    eprintln!("lo: {} tiles from {} units", qs.len(), packs.len());
    parts.start(1);
    let t0 = std::time::Instant::now();
    let n = qs.len() as u64;
    let at = |k: usize, f: f64| jobrt::jobs::report_f(k as f64 + f, n, "zoomed-out tiles");
    for (k, q) in qs.iter().enumerate() {
        jobrt::control::safe_point("lo");
        let c = cost_start("lo", &q.slash());
        at(k, 0.0);
        let qb = tile_bounds(q.z, q.x, q.y);
        let p = phase("gathering ways from the base packs");
        let near: Vec<&BasePack> = refs.iter().copied().filter(|bp| meets(bp.extent, qb)).collect();
        let ways = hipack::count_ways_in(&near, qb)?;
        drop(p);
        buildstore::costin::set("units", near.len() as u64);
        buildstore::costin::add("bytes", near.iter().map(|bp| bp.bytes()).sum());
        buildstore::costin::set("ways", ways);
        reads.note();
        if ways == 0 {
            drop_entries(out, &pipeline::agent::build::lo_files(*q))?;
            note_cost("lo", &q.slash(), c);
            jobrt::control::done("lo", &q.slash());
            continue;
        }
        let p = phase("drawing road and rail tiles");
        // (Each run of LO_TILES tiles drawn a piece kept, task #889: a resumed z3 tile draws only
        // those its last run didn't keep.)
        let id = jobrt::resume_log::job_id(
            "lo",
            &pipeline::agent::build::LO_V.to_string(),
            &q.slash(),
            &[
                &jobrt::resume_log::names(out, near.iter().map(|bp| format!("base/{}", bp.unit.slash()))),
                &format!("{LO_TILES} tiles a piece"),
            ],
        );
        let mut pieces =
            jobrt::resume_log::Pieces::open(&out.scratch, (q.z, q.x, q.y), "lo", &id, jobrt::resume_log::on());
        // (The packs written as their tiles come, in key order: a zoom at a time, each by column
        // then row, LO_TILES tiles at a time, task #1182; never the z3 tile's ways or pieces at
        // once.)
        let [road_layer, rail_layer] = pipeline::agent::build::MAP_TILE_LAYERS;
        let mut roads = layers::LocalPackWriter::create(out, road_layer, "rt7", true, "lo", (3, q.x, q.y))?;
        let mut rails = layers::LocalPackWriter::create(out, rail_layer, "rt7", true, "lo", (3, q.x, q.y))?;
        let total: usize = (4..=8u8).map(|z| 1usize << (2 * (z - 3))).sum();
        let (mut drawn, mut road_tiles) = (0usize, 0usize);
        for z in 4..=8u8 {
            let sh = z - 3;
            let ts: Vec<(u32, u32)> = ((q.x << sh)..((q.x + 1) << sh))
                .flat_map(|x| ((q.y << sh)..((q.y + 1) << sh)).map(move |y| (x, y)))
                .collect();
            for run in ts.chunks(LO_TILES) {
                let kept = pieces
                    .piece((z, run[0].0, run[0].1), || {
                        let (r, l) = hipack::tiles_one_by_one(&near, qb, z, run)?;
                        Ok(put_encoded(&[&r, &l]))
                    })
                    .and_then(|p| get_encoded(&p))
                    .map_err(|e| jobrt::control::stop_if_paused("lo", e))?;
                let [r, l]: [Vec<codecs::tiling::Encoded>; 2] =
                    kept.try_into().map_err(|_| anyhow::anyhow!("a kept run of tiles: not two layers"))?;
                road_tiles += r.len();
                for (enc, w) in [(&r, &mut roads), (&l, &mut rails)] {
                    for e in enc {
                        let (z, x, y) = roadcore::archive::tile_zxy(e.key);
                        w.add(z, x, y, &e.gz, e.raw_len as u32)?;
                    }
                }
                drawn += run.len();
                at(k, 0.05 + 0.8 * drawn as f64 / total as f64);
            }
        }
        drop(p);
        let p = phase("writing road and rail packs to the NAS");
        for (layer, w) in [(road_layer, roads), (rail_layer, rails)] {
            match w.finish()? {
                Some(lp) => {
                    out.put_file(&lp.logical, "pack", &lp.local)?;
                }
                None => drop_entries(out, &[layers::lo_logical(layer, q.x, q.y)])?,
            }
        }
        drop(p);
        out.save()?;
        pieces.finish();
        note_cost("lo", &q.slash(), c);
        jobrt::control::done("lo", &q.slash());
        eprintln!(
            "lo {} ({}/{}): {} ways, {} road tiles ({:.0?})",
            q.slash(),
            k + 1,
            qs.len(),
            ways,
            road_tiles,
            t0.elapsed()
        );
    }
    jobrt::jobs::report(n, n, "zoomed-out tiles");
    Ok(())
}

/// The tiles of a zoom a lo piece draws and keeps (`lo`): a z3 tile's z4 and z5 tiles a piece
/// each, its z6, z7 and z8 tiles in 4, 16 and 64.
const LO_TILES: usize = 16;

/// Lists of encoded tiles as a kept piece's payload (jobrt::resume_log::Put).
fn put_encoded(lists: &[&[codecs::tiling::Encoded]]) -> Vec<u8> {
    let mut p = jobrt::resume_log::Put::default();
    p.u64(lists.len() as u64);
    for l in lists {
        p.u64(l.len() as u64);
        for e in *l {
            p.u64(e.key);
            p.bytes(&e.gz);
            p.u64(e.raw_len as u64);
        }
    }
    p.0
}

/// `put_encoded`'s lists read back.
fn get_encoded(p: &[u8]) -> Result<Vec<Vec<codecs::tiling::Encoded>>> {
    let mut g = jobrt::resume_log::Get(p);
    let lists = (0..g.count(8)?)
        .map(|_| {
            (0..g.count(24)?)
                .map(|_| {
                    Ok(codecs::tiling::Encoded { key: g.u64()?, gz: g.bytes()?, raw_len: usize::try_from(g.u64()?)? })
                })
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    g.end()?;
    Ok(lists)
}

// ---- catalogue --------------------------------------------------------------------------------

/// The map's meta, added up from the z6 tiles' summaries: each base pack's own, else worked out from
/// its sections once (packs without it) and kept in `state/build/summaries.json` by content
/// name (a content name never changes).
/// `now`: the catalogue's moment (seconds since the epoch), its `built`.
fn units_meta(out: &Out, base: &BTreeMap<String, String>, now: u64) -> Result<serde_json::Value> {
    use codecs::summary::Summary;
    let path = out.root().join("state/build/summaries.json");
    let mut known: BTreeMap<String, Summary> =
        path.read_replaced().ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut total = Summary::default();
    let mut used: std::collections::BTreeSet<String> = Default::default();
    let mut made = 0;
    for logical in base.values() {
        let content = out.get(logical).with_context(|| format!("no file for {logical}"))?.to_string();
        if !known.contains_key(&content) {
            let r = store::sect::SectReader::open(out.path(&content).open_plain()?)?;
            let s = match r.meta().get("summary").and_then(|v| serde_json::from_value::<Summary>(v.clone()).ok()) {
                Some(s) => s,
                None => {
                    let (ways, verts) = (r.read_pod::<roadcore::WayRec>("ways")?, r.read_pod::<[i32; 2]>("verts")?);
                    Summary::of(&ways, &verts, roadcore::elev::Elevs(&r.read_pod::<u16>("elevu")?))
                }
            };
            known.insert(content.clone(), s);
            made += 1;
        }
        total.add(&known[&content]);
        used.insert(content);
    }
    if made > 0 || known.len() != used.len() {
        known.retain(|c, _| used.contains(c));
        path.write_whole(&serde_json::to_vec(&known)?)?;
        eprintln!("map update: {made} unit summaries made from their packs");
    }
    let mut m = total.meta();
    m["built"] = serde_json::json!(now);
    Ok(m)
}

/// Names the bundles (docs/formats.md "Bundles"; task #449) in the catalogue for every key they hold,
/// over any pack or file of that key from before: each layer bundle (`layers`: a layer, its
/// bundle's logical name) for the root, lo and hi keys of its tiles, the markdata's for its tiles.
/// The keys are the last catalogue's when it named the same file (by content name: the same bytes),
/// else read from the bundle's index on the NAS (its header and index: a read or two).
fn bundled(
    out: &Out,
    last: Option<&store::catalogue::Catalogue>,
    layer_bundles: &[(String, String)],
    markdata_bundle: Option<&str>,
    layers: &mut BTreeMap<String, LayerOut>,
    markdata: &mut BTreeMap<String, String>,
) -> Result<()> {
    let same = |logical: &str| {
        last.filter(|c| c.files.get(logical).is_some_and(|f| Some(&f.file) == out.manifest.get(logical)))
    };
    let index = |logical: &str| -> Result<store::pack::PackIndex> {
        let p = out.path(&out.manifest[logical]);
        let f = p.open_plain().with_context(|| format!("open {}", p.display()))?;
        store::pack::PackIndex::read_from(&f).with_context(|| format!("read {}", p.display()))
    };
    for (layer, logical) in layer_bundles {
        let keys = match same(logical).and_then(|c| c.layers.get(layer)) {
            Some(l) => terrain::layers::BundleKeys {
                root: l.root.as_deref() == Some(logical.as_str()),
                lo: l.lo.iter().filter(|(_, v)| *v == logical).map(|(k, _)| k.clone()).collect(),
                hi: l.hi.iter().filter(|(_, v)| *v == logical).map(|(k, _)| k.clone()).collect(),
            },
            None => terrain::layers::bundle_keys(&index(logical)?),
        };
        let x = layers.entry(layer.clone()).or_insert_with(|| LayerOut::new(layer_encoding(layer)));
        // (Only the bundle's own: a pack of before at a key it doesn't hold isn't the step's now.)
        x.root = None;
        x.lo.clear();
        x.hi.clear();
        x.add_bundle(logical, &keys);
        if let Some(zs) = layer_zooms(layer) {
            (x.minzoom, x.maxzoom) = zs;
        }
    }
    if let Some(logical) = markdata_bundle {
        let tiles: Vec<String> = match same(logical) {
            Some(c) => c.markdata.iter().filter(|(_, v)| *v == logical).map(|(k, _)| k.clone()).collect(),
            None => index(logical)?
                .entries
                .iter()
                .map(|e| {
                    let (z, x, y) = e.zxy();
                    format!("{z}/{x}/{y}")
                })
                .collect(),
        };
        markdata.clear();
        markdata.extend(tiles.into_iter().map(|t| (t, logical.to_string())));
    }
    Ok(())
}

/// A layer's tiles' encoding, as the catalogue lists it.
fn layer_encoding(layer: &str) -> &'static str {
    match layer {
        "roads" | "rails" => "rt7",
        "terrain" => codecs::terrain_codec::ENCODING,
        "slope" => codecs::shade_codec::ENCODING,
        "labels" => "mvt",
        "water" => "water-png",
        l if l.starts_with("trees-") => "terrarium-webp",
        l if l.starts_with("grid-") => "u8-zstd",
        l if l.starts_with("marks-") => "rdmt",
        l if l.starts_with("ov-") || l == "stations" || l == "buildings" => "mvt",
        "ferries" => "geojson-gz",
        "buildings-field" => ::bld::bld::field::ENCODING,
        terrain::depth::LAYER => terrain::depth::ENCODING,
        terrain::depth::CLASS_LAYER => terrain::depth::CLASS_ENCODING,
        terrain::depth::SHADE_LAYER => codecs::shade_codec::ENCODING,
        l if l.starts_with("polar-terrain-") => codecs::terrain_codec::ENCODING,
        l if l.starts_with("polar-slope-") => codecs::shade_codec::ENCODING,
        l if codecs::available::of_layer(l).is_some() => codecs::available::ENCODING,
        codecs::regionlayer::LAYER => codecs::regionlayer::ENCODING,
        _ => "unknown",
    }
}

/// A layer's zoom range as its builders make it.
fn layer_zooms(layer: &str) -> Option<(u8, u8)> {
    Some(match layer {
        "roads" | "rails" => (4, 14),
        "terrain" | "labels" => (0, 12),
        // Stored to z9; the server makes deeper ones on demand (inputs::water).
        "water" => (0, ::inputs::water::STORED_MAXZ),
        // To z12, and past it where the terrain has deep levels (their packs: its maxzoom below).
        "slope" => (0, 12),
        l if l.starts_with("trees-") => (4, 12),
        // Analysis grids, not served.
        l if l.starts_with("grid-") => (11, 11),
        // Thinned tiles; z6 blocks come from markdata.
        l if l.starts_with("marks-") => (0, 5),
        l if l.starts_with("ov-") || l == "stations" => (0, landmarks::ovconv::MAXZ),
        // Blocks at zooms 0, 3 and 6 (the app picks one by the view's zoom).
        "ferries" => (0, 6),
        // The 3D buildings: z14 hi packs (bld::bld).
        "buildings" => (::bld::bld::ZOOM, ::bld::bld::ZOOM),
        // Their field: levels 9–14 in the hi packs, 4–8 in the lo (bld::bld::field).
        "buildings-field" => (::bld::bld::field::LEVEL_MIN, ::bld::bld::field::LEVEL_MAX),
        // Depth: z0–2 in the root, z3–8 in the lo packs, z9–16 in the hi where a source has that
        // detail; the server makes the others from their ancestors (terrain::depth).
        terrain::depth::LAYER | terrain::depth::CLASS_LAYER | terrain::depth::SHADE_LAYER => {
            (terrain::depth::build::ROOT.0, terrain::depth::ZOOMS.1)
        }
        // The polar caps: z0–3 in the root, z4 to the cap's finest in the blocks (terrain::polar),
        // the deepest the map stores at most.
        l if l.starts_with("polar-") => (0, terrain::terrain_zoom::DEEPEST),
        // The region layer: z0–2 in the root, z3–8 in the lo packs, z9–12 in the hi.
        codecs::regionlayer::LAYER => (0, codecs::regionlayer::MAXZ),
        // The data-available layers: z0–5 in the root, z6–12 in the z6 packs; a pole's z0–3 in its
        // root (codecs::available).
        l => (0, codecs::available::maxz(codecs::available::of_layer(l)?.2)),
    })
}

/// The catalogue's `global` names besides `global/…` files: the latest pass's outlines, for the
/// Regions panel and the modules (exactly `sources/osm/<date>/outlines`: the pass's outline set,
/// sets/outlines, is its input), and the lakes filled from Canada's own data made from the latest
/// pass's basemap, which the server draws into the water's deeper zooms
/// (inputs::lakefill::current).
fn worldwide_globals(m: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut g = BTreeMap::new();
    if let Some(l) =
        m.keys().filter(|k| matches!(k.split('/').collect::<Vec<_>>()[..], ["sources", "osm", _, "outlines"])).max()
    {
        g.insert("outlines".to_string(), l.clone());
    }
    if let Some((l, _)) = ::inputs::lakefill::current(m) {
        g.insert("lakefill".to_string(), l);
    }
    g
}

/// Whether the catalogue lists logical `l` among its files: only what the map reads (build sources,
/// the planet's extracts, sets and road values, stay out, or every Mac's mirror would copy them).
fn served_file(l: &str, basemap: &[String], global: &BTreeMap<String, String>) -> bool {
    (l.starts_with("layers/") && (!l.starts_with("layers/basemap/") || basemap.iter().any(|b| b == l)))
        || l.starts_with("base/")
        || l.starts_with("hidata/")
        || l.starts_with("markdata/")
        || l.starts_with("ovdata/")
        || served_global(l)
        || global.values().any(|g| g == l)
}

/// Whether `l` is a worldwide file the catalogue serves: one under `global/` that a step of today's
/// build makes (pipeline::agent::steps::made). Another name there that the manifest still holds,
/// made by an older pipeline, isn't listed: no Mac's mirror copies it, the map never reads it.
fn served_global(l: &str) -> bool {
    l.starts_with("global/") && pipeline::agent::steps::made(l)
}

/// The map built from the records (docs/building.md §2, 5), as a catalogue: posted whole to `post`
/// (the lead's agent's `maplog/posted.json.zst`, which appends its batch: agentcore::agent::publish),
/// or, held, written into the folder `held` for review (the lead's agent's held maps). Its number
/// is the map's next; each
/// file's size the records' or the map's (the same content name, the same bytes), the NAS looked at
/// for a file neither has. `now`: its moment (seconds since the epoch), its `created` and its meta's
/// `built`.
fn catalogue(
    out: &mut Out,
    held: Option<&Path>,
    ready: Option<&BTreeMap<String, Option<String>>>,
    building: &BTreeMap<String, buildstore::coverage::Tiles>,
    post: Option<&Path>,
    now: u64,
) -> Result<agentcore::pubtimes::CatalogueStats> {
    anyhow::ensure!(held.is_some() || post.is_some(), "a map update posts its map to the lead's agent (--post)");
    // (Stored phase name: old spelling, task #547.)
    let p = phase("sorting the manifest's files into the catalog's");
    let mut layers: BTreeMap<String, LayerOut> = BTreeMap::new();
    let (mut base, mut roads, mut hidata, mut global, mut basemap) =
        (BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), Vec::new());
    let mut markdata = BTreeMap::new();
    let mut ovdata = BTreeMap::new();
    // Bundles (docs/formats.md "Bundles"): a layer's (layer, logical), and the markdata's; named
    // for the keys they hold once the last catalogue is read (`bundled`), over any pack or file of
    // the same key from before.
    let mut layer_bundles: Vec<(String, String)> = Vec::new();
    let mut markdata_bundle: Option<String> = None;
    // The basemap: the newest pass's worldwide archive.
    let world = out.manifest.keys().filter(|k| k.starts_with("layers/basemap/world-")).max().cloned();
    for logical in out.manifest.keys() {
        let parts: Vec<&str> = logical.split('/').collect();
        match parts.as_slice() {
            ["layers", "basemap", _] => {
                if world.as_deref() == Some(logical.as_str()) {
                    basemap.push(logical.clone());
                }
            }
            ["layers", layer, "all"] => {
                layer_bundles.push((layer.to_string(), logical.clone()));
            }
            // (A layer's packs by their scopes; any other folder isn't served.)
            ["layers", layer, scope @ ("root" | "lo" | "hi" | "deep" | "polar"), key] => {
                let u = TileId::parse(key).context("pack key")?;
                let enc = layer_encoding(layer);
                let zs = match *scope {
                    "root" => (0, 2),
                    "lo" => (3, 8),
                    "deep" => (terrain::terrain_deep::FIRST_Z, terrain::terrain_deep::MAX_Z),
                    "polar" => (terrain::polar::BLOCK_Z, terrain::terrain_zoom::DEEPEST),
                    _ => (9, 14),
                };
                layers.entry(layer.to_string()).or_insert_with(|| LayerOut::new(enc)).add(
                    scope,
                    (u.z, u.x, u.y),
                    logical.clone(),
                    zs,
                );
            }
            ["base", u] => {
                base.insert(TileId::parse(u).context("unit")?.slash(), logical.clone());
            }
            ["global", "roads", u] => {
                roads.insert(TileId::parse(u).context("unit")?.slash(), logical.clone());
            }
            ["hidata", t] => {
                hidata.insert(TileId::parse(t).context("tile")?.slash(), logical.clone());
            }
            ["markdata", "all"] => markdata_bundle = Some(logical.clone()),
            ["markdata", t] => {
                markdata.insert(TileId::parse(t).context("tile")?.slash(), logical.clone());
            }
            ["ovdata", t] => {
                ovdata.insert(TileId::parse(t).context("tile")?.slash(), logical.clone());
            }
            ["global", ..] if served_global(logical) => {
                global.insert(logical.trim_start_matches("global/").to_string(), logical.clone());
            }
            _ => {}
        }
    }
    // Zoom ranges as each layer is defined (whichever packs exist yet), else the packs' scopes.
    for (l, x) in layers.iter_mut() {
        if let Some(zs) = layer_zooms(l) {
            (x.minzoom, x.maxzoom) = zs;
        }
    }
    // (The terrain's native zoom by deep pack, where it has them, and so its maxzoom:
    // terrain::terrain_deep.)
    if let Some(x) = layers.get_mut("terrain").filter(|x| !x.deep.is_empty()) {
        let sets =
            terrain::terrain_zoom::Declared::read(out.root(), &out.manifest)?.map(|f| f.sets).unwrap_or_default();
        x.native_zoom = x
            .deep
            .keys()
            .filter_map(|k| {
                let u = TileId::parse(k).filter(|u| u.z == terrain::terrain_deep::PACK_Z)?;
                Some((k.clone(), terrain::terrain_deep::native_zoom(&sets, (u.x, u.y))))
            })
            .collect();
        x.maxzoom = x.native_zoom.values().copied().fold(x.maxzoom, u8::max);
    }
    // (The polar caps' to their finest zoom: terrain::polar::finest.)
    for (l, x) in layers.iter_mut().filter(|(l, _)| l.starts_with("polar-")) {
        let pole =
            roadcore::polar::Pole::of_letter(l.rsplit('-').next().unwrap_or("")).context("a polar layer's pole")?;
        x.maxzoom = terrain::polar::finest_now(out, pole)?;
    }
    // (The terrain's shading goes as deep: terrain::slope_pack.)
    let deepest = layers.get("terrain").map(|x| x.maxzoom);
    if let (Some(x), Some(z)) = (layers.get_mut("slope").filter(|x| !x.deep.is_empty()), deepest) {
        x.maxzoom = x.maxzoom.max(z);
    }
    global.extend(worldwide_globals(&out.manifest));
    drop(p);
    let p = phase("reading the units' summaries");
    let mut meta = units_meta(out, &base, now)?;
    // (The depth's sources as the map says them: grids::DepthSource::catalogue_entry.)
    if layers.contains_key(terrain::depth::CLASS_LAYER) {
        let d = terrain::depth::grids::declared(out.root(), &out.manifest)?;
        let list: Vec<serde_json::Value> = d.iter().map(|s| s.catalogue_entry()).collect();
        if let Some(o) = meta.as_object_mut() {
            o.insert("depth".into(), serde_json::json!({"sources": list}));
        }
    }
    drop(p);
    let p = phase("drawing the coverage and finding the credits");
    let units: Vec<String> = base.keys().cloned().collect();
    // The coverage it's built for, drawn from the outlines it lists, and the credits of the sources
    // its data comes from: where the coverage is, and where the z6 tiles' ways are.
    // The map now, the lead's (coordwire::map_now); held, the last held one (the
    // first held one goes by the served one).
    let map = coordwire::map_now(out.root()).context("the map now")?;
    let seq = map.as_ref().map_or(0, |m| m.seq);
    let held_last = match held {
        Some(dir) => store::map::newest_in(dir).context("the last held map")?.map(|(m, _)| m),
        None => None,
    };
    let last: Option<store::catalogue::Catalogue> =
        held_last.or(map).map(|m| m.catalogue()).transpose().context("the map as a catalogue")?;
    bundled(out, last.as_ref(), &layer_bundles, markdata_bundle.as_deref(), &mut layers, &mut markdata)?;
    let regions = catalogue_coverage(out, global.get("outlines").map(String::as_str), ready, building, last.as_ref())?;
    // (The inputs' accepted descriptions' credits beside the table's: inputs::inputs::credits;
    // one that can't be read now fails the catalogue, as the agent's plan waits then, rather than
    // publish credits without it.)
    let described = ::inputs::inputs::credits::described(out.root(), &out.manifest)?;
    // (The depth's sources whose grids meet the depth's packs: credited wherever they are.)
    let depth_credited: Vec<(String, String)> = if layers.contains_key(terrain::depth::LAYER) {
        let packs: Vec<[f64; 4]> = out
            .manifest
            .keys()
            .filter_map(|l| l.strip_prefix(&format!("layers/{}/lo/", terrain::depth::LAYER)))
            .filter_map(TileId::parse)
            .map(|u| {
                let b = codecs::hipack::tile_bounds(u.z, u.x, u.y);
                [f64::from(b[0]) * 1e-7, f64::from(b[1]) * 1e-7, f64::from(b[2]) * 1e-7, f64::from(b[3]) * 1e-7]
            })
            .collect();
        terrain::depth::grids::declared(out.root(), &out.manifest)?
            .iter()
            .filter(|s| packs.iter().any(|b| s.meeting(*b).next().is_some()))
            .map(|s| (::inputs::inputs::sources::UNIT.to_string(), format!("{}.toml", s.id)))
            .collect()
    } else {
        Vec::new()
    };
    // (And the declared timetable feeds the trains and ferries count, wherever they are: their
    // descriptions have no extent.)
    let mut credited = depth_credited;
    credited.extend(
        ::inputs::inputs::feeds::credited(out.root(), &out.manifest)?
            .unwrap_or_default()
            .into_iter()
            .map(|id| (::inputs::inputs::feeds::UNIT.to_string(), format!("{id}.toml"))),
    );
    let credits =
        ::inputs::inputs::credits::catalogue_credits_with(&regions, &unit_extents(out, &base), &described, &credited);
    eprintln!(
        "map update: {} regions, {} credits (of the table's {} and {} description{})",
        regions.len(),
        credits.len(),
        ::inputs::rules::CREDITS.len(),
        described.len(),
        if described.len() == 1 { "" } else { "s" }
    );
    // Only what the map reads: build sources (the planet's extracts, sets and road values) stay out,
    // or every Mac's mirror would copy them. A file looked at and missing on the NAS stops it.
    let served = |l: &str| served_file(l, &basemap, &global);
    drop(p);
    // (Each file's size as the records have it (buildstore::out::SIZES, from its job's hand-off) or the
    // map does (by content name: the same name, the same bytes), the NAS looked at only for a file
    // neither has: one written before the records kept sizes, once; the map has it after.)
    let p = phase("reading the records' sizes");
    let recorded = out.recorded_sizes()?;
    let mut known: BTreeMap<&str, u64> =
        last.iter().flat_map(|c| c.files.values().map(|f| (f.file.as_str(), f.size))).collect();
    known.extend(recorded.iter().map(|(c, n)| (c.as_str(), *n)));
    let all: Vec<(&String, &String)> = out.manifest.iter().filter(|(l, _)| served(l)).collect();
    drop(p);
    let p = phase("reading the new files' sizes");
    let listed: Vec<(&String, &String)> =
        all.iter().copied().filter(|(_, n)| !known.contains_key(n.as_str())).collect();
    let from_records = all.iter().filter(|(_, n)| recorded.contains_key(n.as_str())).count();
    eprintln!(
        "map update: {} of {} files' sizes from the records, {} more from the map at {seq}, {} looked at on the NAS",
        from_records,
        all.len(),
        all.len() - listed.len() - from_records,
        listed.len()
    );
    // (Many at once: over SMB each look waits a round trip, 5 to 17 ms, and the share answers
    // thirty-odd together about as fast as one; the first missing, in the manifest's order, stops it.)
    let total = listed.len() as u64;
    let done = std::sync::atomic::AtomicU64::new(0);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let sizes: Vec<std::sync::OnceLock<std::io::Result<u64>>> =
        (0..listed.len()).map(|_| std::sync::OnceLock::new()).collect();
    std::thread::scope(|s| {
        for _ in 0..32 {
            s.spawn(|| loop {
                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((_, n)) = listed.get(k) else { break };
                sizes[k].set(out.path(n).metadata().map(|m| m.len())).ok();
                let d = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if d % (total / 100).max(1) == 0 {
                    jobrt::jobs::report(d, total, "files checked on the NAS");
                }
            });
        }
    });
    let mut files: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for ((l, n), size) in listed.into_iter().zip(sizes) {
        let size =
            size.into_inner().context("not checked")?.with_context(|| format!("{l}: {n} is missing on the NAS"))?;
        files.insert(l.clone(), serde_json::json!({"file": n, "size": size, "fmt": 1}));
        p.count(0, 1);
    }
    let rest: Vec<(&String, &String)> = all.iter().copied().filter(|(l, _)| !files.contains_key(*l)).collect();
    for (l, n) in rest {
        files.insert(l.clone(), serde_json::json!({"file": n, "size": known[n.as_str()], "fmt": 1}));
    }
    drop(p);
    // (Phase names are stored in the job logs and their stats: the old spelling stays, task #547.)
    let _p = phase("writing the catalog");
    // (The map's next; held, the next the served map would take.)
    let n = seq + 1;
    let cat = serde_json::json!({
        "fmt": store::catalogue::FMT,
        "n": n,
        "created": utc(now as i64),
        // The published app that made it (its folder's name), or "development".
        "app": std::env::current_exe().ok().and_then(|e| e.parent().map(jobrt::sys::app_version)).unwrap_or_else(|| "development".into()),
        "files": files,
        "units": units,
        "layers": layers,
        "basemap": basemap,
        "base": base,
        "roads": roads,
        "hidata": hidata,
        "markdata": markdata,
        "ovdata": ovdata,
        "global": global,
        "meta": meta,
        "credits": credits,
        "dem_labels": ::inputs::inputs::credits::dem_labels(&described),
        // (`recorded`: this catalogue says which regions it's built for, even none of them yet; one
        // made before catalogues did has none, and the server draws the recipes for it.)
        "coverage": {"regions": regions, "recorded": true},
    });
    let catalogue: store::catalogue::Catalogue = serde_json::from_value(cat)?;
    catalogue.validate().with_context(|| format!("map {n}"))?;
    match post {
        Some(to) if held.is_none() => {
            // (Whole, under a temporary name renamed into place: the agent takes it once the job
            // has ended, agentcore::agent::publish::MapLog.)
            let b = catalogue.encode()?;
            if let Some(dir) = to.parent() {
                std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
            }
            store::whole::write(to, &b).with_context(|| format!("post the map to {}", to.display()))?;
            eprintln!("posted map {n} ({} bytes) to {}", b.len(), to.display());
        }
        _ => {
            let dir = held.context("held, or posted")?;
            store::map::write_in(dir, &store::map::Map::of(&catalogue)?)?;
            eprintln!("held map {n} written to {}", dir.join(store::map::snapshot_name(n)).display());
        }
    }
    // (What it did, for publishing's times (agentcore::pubtimes): its phases once written, the
    // write's whole.)
    drop(_p);
    Ok(agentcore::pubtimes::CatalogueStats::now(n, all.len() as u64, total))
}

/// The coverage a catalogue records: the regions built as their recipes are now (`ready`; without it
/// every recipe), each outline entry simplified for drawing (buildstore::coverage::drawn), `osm:`
/// ones from `outlines` (the catalogue's own); and a region not built yet as the last catalogue in
/// `catalogs` had it, if it had it (on the map as it was: its old outline, its z6 tiles not yet rebuilt),
/// in the recipes' order; a region still building (`building`, the plan's) the last catalogue didn't
/// have built, as its recipe is now with its tiles built of its total (`DrawnRegion::tiles`): its
/// z6 tiles are on the map, and downloadable, as they come. So the regions are those the catalogue's
/// data is built for or being built for; the Regions panel shows a recipe it lacks, or has with
/// another outline, as still to come.
/// A read that fails (the NAS) fails the catalogue, to be tried again, rather than record a region
/// without its outline or leave a region out.
fn catalogue_coverage(
    out: &Out,
    outlines: Option<&str>,
    ready: Option<&BTreeMap<String, Option<String>>>,
    building: &BTreeMap<String, buildstore::coverage::Tiles>,
    last: Option<&store::catalogue::Catalogue>,
) -> Result<Vec<buildstore::coverage::DrawnRegion>> {
    use ::inputs::inputs::regions::read;
    let _ = outlines;
    let src = read::source(out.root(), &out.manifest)?;
    let recipes = read::recipes(&src)?;
    let Some(ready) = ready else { return read::drawn(out.root(), &src, &recipes) };
    // (Built with the outline its recipe has now: one redrawn since the plan said so isn't.)
    let is_ready = |r: &buildstore::recipes::Recipe| {
        ready
            .get(&r.id)
            .is_some_and(|d| d.as_ref().is_none_or(|d| *d == buildstore::recipes::outline_digest(&r.outline)))
    };
    // (The first held catalogue keeps the regions as the served one has them: `last`, the caller's.)
    let had: BTreeMap<String, buildstore::coverage::DrawnRegion> = last
        .and_then(|c| c.coverage.regions::<buildstore::coverage::DrawnRegion>())
        .unwrap_or_default()
        .into_iter()
        .map(|d| (d.id.clone(), d))
        .collect();
    // (Still building, and not on the map built as it was: its z6 tiles as they come.)
    let progress = |r: &buildstore::recipes::Recipe| {
        building.get(&r.id).copied().filter(|_| !is_ready(r) && had.get(&r.id).is_none_or(|h| h.tiles.is_some()))
    };
    let now: Vec<_> = recipes.iter().filter(|r| is_ready(r) || progress(r).is_some()).cloned().collect();
    let mut drawn: BTreeMap<String, buildstore::coverage::DrawnRegion> = read::drawn(out.root(), &src, &now)?
        .into_iter()
        .map(|mut d| {
            d.tiles = recipes.iter().find(|r| r.id == d.id).and_then(progress);
            (d.id.clone(), d)
        })
        .collect();
    let building_n = drawn.values().filter(|d| d.tiles.is_some()).count();
    let kept = recipes.iter().filter(|r| !drawn.contains_key(&r.id) && had.contains_key(&r.id)).count();
    eprintln!(
        "map update: {} regions built as they are now, {building_n} still building, {kept} as the map had them",
        drawn.len() - building_n
    );
    Ok(recipes.iter().filter_map(|r| drawn.remove(&r.id).or_else(|| had.get(&r.id).cloned())).collect())
}

/// Where each built z6 tile's ways are (E7): its summary's extent, as units_meta left the summaries in
/// state/build/summaries.json by content name, else its tile.
fn unit_extents(out: &Out, base: &BTreeMap<String, String>) -> Vec<[i32; 4]> {
    let known: BTreeMap<String, codecs::summary::Summary> = out
        .root()
        .join("state/build/summaries.json")
        .read()
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    base.iter()
        .filter_map(|(u, logical)| match out.get(logical).and_then(|c| known.get(c)) {
            // (An empty z6 tile's extent is inverted: nothing of it is anywhere.)
            Some(s) => (s.extent[0] <= s.extent[2]).then_some(s.extent),
            None => TileId::parse(u).map(|u| tile_bounds(u.z, u.x, u.y)),
        })
        .collect()
}

/// Target `target` of `step` begins, for `note_cost`: its time; noted for the agent
/// (`SCENIC_COSTS`, a `started` line), which keeps what the job holds while a target is under way
/// as what that target takes at least (agentcore::agent::memguard). Its memory's window began with
/// the cost line before it (`write_cost_line`), or the job: what the job did between targets (a
/// halo's base packs fetched, the declared datasets read) is the next target's.
fn cost_start(step: &str, target: &str) -> std::time::Instant {
    note_started(&agentcore::coord::cost_key(step, target));
    // (A tile's area, among its inputs' measures: buildstore::costin.)
    if let Some(u) = TileId::parse(target) {
        buildstore::costin::set("km2", buildstore::costin::tile_km2(u.z, u.x, u.y));
    }
    std::time::Instant::now()
}

/// The bytes this process had added to the caches as its last target began (store::cachefile::
/// written), for the disk its next cost line notes.
static WRITTEN_AT_START: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The disk the target under way has taken so far (MB): the bytes this process added to the caches
/// since it began (store::cachefile counts what its accessors write: docs/pool.md §7.7).
fn disk_since_start() -> u64 {
    store::cachefile::written().saturating_sub(WRITTEN_AT_START.load(std::sync::atomic::Ordering::Relaxed)) >> 20
}

/// Notes that the target whose cost key is `key` begins (`SCENIC_COSTS`), its measures begun.
fn note_started(key: &str) {
    WRITTEN_AT_START.store(store::cachefile::written(), std::sync::atomic::Ordering::Relaxed);
    buildstore::costin::begin();
    note_started_line(key);
}

/// `note_started`'s line alone: a z6 tile's measures begin before it's known to have a piece.
fn note_started_line(key: &str) {
    let Some(p) = std::env::var_os("SCENIC_COSTS") else { return };
    let mut line = serde_json::json!({ "unit": key, "started": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) });
    // (The threads it runs on, where it takes its job's grant as it begins (jobrt::control::
    // on_grant): what the agent watches it on and tells its lead it runs with now, so a cut is
    // counted once a target takes it up (agentcore::agent::memguard::targets, agent::threads). A
    // live target (jobrt::control::on_grant_live) says so: it runs on its file's threads as they
    // change, which its agent watches it on instead.)
    if let Some(n) = jobrt::control::in_force() {
        line["threads"] = n.into();
    }
    if jobrt::control::is_live() {
        line["live"] = true.into();
    }
    note_cost_line(&p, key, "its start", &line);
}

/// `line` appended to the costs file `p` (`SCENIC_COSTS`), a failure said as noting `what` of `key`.
fn note_cost_line(p: &std::ffi::OsStr, key: &str, what: &str, line: &serde_json::Value) {
    let r = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
        .and_then(|mut f| std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes()));
    if let Err(e) = r {
        eprintln!("{key}: noting {what}: {e}");
    }
}

/// Notes that the live part of the target whose cost key is `key` ended (jobrt::control::
/// on_grant_live returned; `SCENIC_COSTS`): what follows (its landing beside the next target, the
/// job's packing) runs on the threads the job began on, so its agent watches it so again
/// (agentcore::agent::memguard::targets).
fn note_live_ended(key: &str) {
    let Some(p) = std::env::var_os("SCENIC_COSTS") else { return };
    note_cost_line(&p, key, "its live part's end", &serde_json::json!({ "unit": key, "live": false }));
}

/// Notes that the work of the target whose cost key is `key` ended, its uploads landing beside the
/// next target's (`Landing`; `SCENIC_COSTS`, a `landing` line): a failure meanwhile is the next's
/// work's or its landing's, which names it (`Landing::land`), so the agent counts it under way no
/// more (agentcore::agent::memguard::Targets::open).
fn note_landing(key: &str) {
    let Some(p) = std::env::var_os("SCENIC_COSTS") else { return };
    note_cost_line(&p, key, "its landing", &serde_json::json!({ "unit": key, "landing": true }));
}

/// Notes that the target whose cost key is `key` failed as the job went on (a z6 tile set aside,
/// `set_aside`, `aside`; a landing that failed under the next target's failure, `Landing::after`;
/// `SCENIC_COSTS`, a `failed` line saying `also`, and `aside`): held against this Mac whatever
/// ends the job, beside what its end names (agentcore::agent::memguard::Targets::also, `aside`:
/// a server's fault, not the Mac's).
fn note_also(key: &str, aside: bool) {
    let Some(p) = std::env::var_os("SCENIC_COSTS") else { return };
    let mut line = serde_json::json!({ "unit": key, "failed": true, "also": true });
    if aside {
        line["aside"] = true.into();
    }
    note_cost_line(&p, key, "its failure", &line);
}

/// The target uploading beside the next one's work (`Landing::then`): the uploads put off before
/// its mark (buildstore::out::Mark) are its, and its cost key; none once landed.
static UPLOADING: std::sync::Mutex<Option<(u64, String)>> = std::sync::Mutex::new(None);

/// The targets the job's error `e` names (jobrt::control::failed_on); naming none, the target
/// uploading whose upload it is (buildstore::out::UploadFailed, `UPLOADING`), wherever it surfaced
/// (the next target's save or put); each noted failed for the agent (`SCENIC_COSTS`, a `failed`
/// line), which holds those, and what failed as the job went on (`note_also`), against this Mac
/// (agentcore::agent::memguard::Targets::failed). Named none, the agent falls back on the target
/// under way, or every one not done.
fn note_failed(e: &anyhow::Error) {
    let keys: Vec<String> = match jobrt::control::failed_of(e) {
        Some(f) => f.targets.iter().map(|t| agentcore::coord::cost_key(&f.step, t)).collect(),
        None => buildstore::out::UploadFailed::of(e)
            .and_then(|seq| {
                let up = UPLOADING.lock().unwrap_or_else(|e| e.into_inner());
                up.as_ref().filter(|(mark, _)| seq < *mark).map(|(_, k)| k.clone())
            })
            .into_iter()
            .collect(),
    };
    let Some(p) = std::env::var_os("SCENIC_COSTS") else { return };
    for k in keys {
        note_cost_line(&p, &k, "its failure", &serde_json::json!({ "unit": k, "failed": true }));
    }
}

/// Target `target` of `step`, `f`, run live: on its job's grant as it changes, within the target
/// (jobrt::control::on_grant_live; its work computes on the target's turns), its live part's end
/// noted once `f` returns (`note_live_ended`). terrain-deep's, terrain-hi's, slope-hi's and
/// slope-deep's targets run so.
fn live_target(step: &str, target: &str, f: impl FnOnce() -> Result<()> + Send) -> Result<()> {
    jobrt::control::on_grant_live(f)?;
    note_live_ended(&agentcore::coord::cost_key(step, target));
    Ok(())
}

/// Target `target` of `step` run as a drop (its "none" key, pipeline::agent::build::is_none_key):
/// `drop` drops its packs, reading nothing, and says how many it dropped; then it's noted done, its
/// cost noted as a drop's (agentcore::needs::DROPS), which its step's builds' model leaves out and
/// the step's next drops are sized by. Every step's drops run through here.
fn run_drop(step: &str, target: &str, drop: impl FnOnce() -> Result<usize>) -> Result<usize> {
    jobrt::control::safe_point(step);
    let c = cost_start(step, target);
    let n = drop()?;
    buildstore::costin::set(agentcore::needs::DROPS, n.max(1) as u64);
    jobrt::control::done(step, target);
    note_cost(step, target, c);
    Ok(n)
}

/// What a job of `step` took for `target` (its time since its `cost_start`): the most memory the
/// job's processes held together over its window (`write_cost_line`) and its time, noted for the
/// coordinator (`SCENIC_COSTS`), which gives a member only work that fits its memory; with its
/// inputs' measures (buildstore::costin).
fn note_cost(step: &str, target: &str, t0: std::time::Instant) {
    write_cost_line(step, target, &done_line(step, target, t0));
}

/// Whether the job has written a cost line (`note_cost_tail`).
static COST_LINES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Writes a target's cost line (`done_line`) to `SCENIC_COSTS`, its `peak_mb` the most the job's
/// processes held together over its window (task #1586): from the job's start or the cost line
/// before it to this line, so every phase of the job falls in some target's line (a landing's,
/// written after the next target's work began, takes that too), and the job's whole-process peak is
/// the most of its lines (with `note_cost_tail`). A halo step's (agentcore::needs::HALO_STEPS)
/// window never starts again: its targets share the halo the job fetched for them all (pack's 3 GB
/// fetching the z6 tiles' base packs, before its first target, against 44-99 MB lines), so each
/// line is the job's most so far.
fn write_cost_line(step: &str, target: &str, line: &serde_json::Value) {
    let Some(p) = std::env::var_os("SCENIC_COSTS") else { return };
    let mut line = line.clone();
    let most = jobrt::sys::group_peak() >> 20;
    // (Its window's peak came after its measures were taken (a landing's, its uploads beside the
    // next target's work): its threads then too, as buildstore::costin's `threads_peak` says them.)
    if most > line["peak_mb"].as_u64().unwrap_or(0) {
        line["peak_mb"] = most.into();
        let threads = line["sizes"]["threads"].as_u64();
        if let (Some(sizes), Some(t)) = (line["sizes"].as_object_mut(), jobrt::sys::group_peak_threads()) {
            if Some(t as u64) == threads {
                sizes.remove("threads_peak");
            } else {
                sizes.insert("threads_peak".into(), (t as u64).into());
            }
        }
    }
    note_cost_line(&p, &format!("{step} {target}"), "what it cost", &line);
    COST_LINES.store(true, std::sync::atomic::Ordering::Relaxed);
    window_end(step);
}

/// The end of a target's memory window (`write_cost_line`): the job's most since it began (bytes),
/// and the next target's window begun, but a halo step's (agentcore::needs::HALO_STEPS), whose
/// targets share the job's fetch.
fn window_end(step: &str) -> u64 {
    let most = jobrt::sys::group_peak();
    if !agentcore::needs::HALO_STEPS.contains(&step) {
        jobrt::sys::reset_group_peak();
    }
    most
}

/// The job's end, past its last cost line (`write_cost_line`): the most its processes held since,
/// a `tail_mb` line its agent counts in that line (agentcore's `read_costs`: its saving, its last
/// uploads, a z6 tile's tail).
fn note_cost_tail() {
    let Some(p) = std::env::var_os("SCENIC_COSTS") else { return };
    if COST_LINES.load(std::sync::atomic::Ordering::Relaxed) {
        let line = serde_json::json!({ "tail_mb": jobrt::sys::group_peak() >> 20 });
        note_cost_line(&p, "the job", "its tail", &line);
    }
}

/// `note_cost`'s line (its inputs' measures taken: buildstore::costin).
fn done_line(step: &str, target: &str, t0: std::time::Instant) -> serde_json::Value {
    let sizes = buildstore::costin::take();
    serde_json::json!({ "unit": agentcore::coord::cost_key(step, target), "peak_mb": jobrt::sys::group_peak() >> 20, "secs": t0.elapsed().as_secs(), "v": pipeline::agent::theplan::the_plan().cost_version(step), "disk_mb": disk_since_start(), "sizes": sizes })
}

/// The raw tiles a job fetched, packed onto the NAS (buildstore::rawpack): an archive of their own an
/// shard, not a file a tile; kept here too, for the next jobs. Not packed now (the NAS away), they
/// wait in the cache for the next job or room-making.
fn pack_raw(out: &Out, dir: &Path) {
    pack_raw_with(out, dir, &|_, _, _| {})
}

/// `pack_raw`, saying how far it is (`progress` lines for the status: the tiles packed, then the
/// shards whose archives were merged).
fn pack_raw_with(out: &Out, dir: &Path, progress: buildstore::rawpack::Progress) {
    let _p = phase("packing new raw tiles onto the NAS");
    match buildstore::rawpack::pack_local_with(
        dir,
        &out.root().join("sources/aws-terrarium"),
        out.root(),
        true,
        progress,
    ) {
        Ok(_) => {}
        Err(e) => eprintln!("raw tiles: not packed now ({e:#}); they wait in the cache"),
    }
}

/// The Terrarium pyramid's raw tiles (the elevation pool's: terrain::terrain_base): the local cache
/// `dir`, where each is downloaded once, filled from the NAS's archives (`sources/aws-terrarium/packs/`)
/// when it lacks one.
fn raw_tiles(out: &Out, dir: &Path) -> Result<terrain::terrain_pack::RawTiles> {
    let url = terrain::terrain_base::terrarium_template(out.root(), &out.manifest)?;
    Ok(terrain::terrain_pack::RawTiles::with_store(dir, &out.root().join("sources/aws-terrarium"), &url))
}

/// The elevation pool over the box of tiles `ts` of zoom `z` (terrain::terrain_base::Pool): the
/// terrain's base tiles there are sampled from it.
fn base_pool(out: &Out, z: u8, ts: &[(u32, u32)]) -> Result<terrain::terrain_base::Pool> {
    terrain::terrain_base::Pool::read(out.root(), &out.manifest, terrain::terrain_base::tiles_box(z, ts))
}

/// The declared elevation datasets (terrain::terrain_zoom), read once a job: each place's finest
/// zoom; none accepted, none. Some accepted and none declared published at every zoom
/// (`[data] every_zoom`) is an error: the relief outside every region would have nothing to read,
/// and its tiles would be sea level (an accepted version from before the field: its Terrarium
/// pyramid declared so first, docs/inputs.md §6.8).
fn zoom_sets(out: &Out) -> Result<Vec<terrain::terrain_zoom::Set>> {
    let p = phase("reading the declared elevation datasets");
    let d = terrain::terrain_zoom::Declared::read(out.root(), &out.manifest)?;
    drop(p);
    let sets = d.map(|d| d.sets).unwrap_or_default();
    anyhow::ensure!(
        sets.is_empty() || !terrain::terrain_zoom::relief(&sets).is_empty(),
        "no accepted elevation dataset is declared published at every zoom (`[data] every_zoom = true`): the relief outside every region would be none"
    );
    Ok(sets)
}

/// `f` given the terrain's tiles by the rule (terrain::terrain_pack::Fills) over `pool` and its
/// relief (`Pool::relief`), the Terrarium tiles read through `raw`, and its sources: which tiles
/// are native, and `sets` (each place's finest zoom); `deep`, whether a z13 tile is
/// one the z6 tiles' runs take in from their z10 tiles' deep mids.
#[allow(clippy::too_many_arguments)]
fn with_fills<R>(
    raw: &terrain::terrain_pack::RawTiles,
    pool: &terrain::terrain_base::Pool,
    cov: &buildstore::coverage::Coverage,
    sets: &[terrain::terrain_zoom::Set],
    deep: &(dyn Fn(u32, u32) -> bool + Sync),
    f: impl FnOnce(&dyn terrain::terrain_pack::RawSource, &terrain::terrain_pack::Sources) -> Result<R>,
) -> Result<R> {
    let relief = pool.relief();
    let fill = terrain::terrain_pack::fill_of(cov, sets, deep);
    let native = |z: u8, x: u32, y: u32| terrain::terrain_pack::native_of(&fill, z, x, y);
    let src = terrain::terrain_pack::Sources { native: Some(&native), sets };
    pool.with_tiles(raw, |tiles| {
        relief.with_tiles(raw, |rt| {
            let reaching = |z: u8, x: u32, y: u32| terrain::terrain_zoom::reaching(sets, z, x, y);
            let fills = terrain::terrain_pack::Fills::new(tiles, rt, &fill, &reaching);
            f(&fills, &src)
        })
    })??
}

/// `--pyramids <dir>`: the stored pyramids (terrain::pyramids) read from that folder (a scratch
/// store's), not the root's; `--pyramids none`, not read (every tile fetched, as before them).
fn pyramids_arg(pool: &mut terrain::terrain_base::Pool, args: &[String]) {
    match opt(args, "--pyramids").as_deref() {
        Some("none") => pool.pyramids = None,
        Some(d) => pool.pyramids = Some(store::nasfs::NasRoot::from_arg(d).path()),
        None => {}
    }
}

/// pyramids-fill <6/x/y …> [--into <dir>] [--sizes]: the stored pyramids' tiles (terrain::pyramids)
/// the terrain runs of those z6 tiles read, each the store lacks fetched once and packed onto the
/// NAS: the pool's step (the lead's; its archives handed off, `SCENIC_HANDOFF`, for the lead to name
/// in their stores' indexes), a z6 tile at a time, each noted done once its archives are handed
/// off. `--into`, a scratch store instead (its folder its own root, its index changed here: run by
/// hand). `--sizes`: only each store's size. Whether it was run by hand into a scratch store (its
/// records not saved then).
fn pyramids_fill(out: &Out, args: &[String]) -> Result<bool> {
    use terrain::pyramids as py;
    let (dir, root, scratch) = match opt(args, "--into") {
        Some(d) => {
            let r = store::nasfs::NasRoot::from_arg(d.as_str());
            (r.path(), r, true)
        }
        None => (out.root().join(py::DIR), out.root().clone(), false),
    };
    if flag(args, "--sizes") {
        // (The world's pool: the pyramids declared.)
        let pyr = py::of(&base_pool(out, 0, &[(0, 0)])?.plan);
        let templates: Vec<String> = pyr.iter().map(|p| p.0.clone()).collect();
        for (f, bytes, n) in py::sizes(&dir, &templates)? {
            println!("{}", serde_json::json!({ "pyramid": f, "bytes": bytes, "archives": n }));
        }
        return Ok(true);
    }
    let ts = z6_tiles(args, "pyramids-fill")?;
    let cov = coverage_of(out, args)?;
    let sets = zoom_sets(out)?;
    let net = buildstore::fetch::Fetcher::from_env();
    let cache = out.scratch.join("pyramids");
    // (A job's archives handed off for the lead to name; a scratch store's index changed here.)
    let handoff = std::env::var_os("SCENIC_HANDOFF").map(PathBuf::from).filter(|_| !scratch);
    let names: Vec<String> =
        ts.iter().map(|t| format!("Fetching and packing {}'s elevation tiles", t.slash())).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    // (The most one z6 tile's fill has put on the NAS: the room the next must find past the owner's
    // NAS reserve, `scenic nas-room`.)
    let mut most = 0u64;
    for (k, u) in ts.iter().enumerate() {
        jobrt::control::safe_point("pyramids-fill");
        jobrt::jobs::part(k, &names);
        let room = buildstore::room::nas_room(out.root())?;
        anyhow::ensure!(
            room > most,
            "the NAS has {room} bytes free past its reserve, under the {most} a z6 tile's fill has put there: stopped before {}",
            u.slash()
        );
        let c = cost_start("pyramids-fill", &u.slash());
        let t = (u.x, u.y);
        let pool = base_pool(out, 6, &[t])?;
        let levels = terrain::terrain_pack::piece_levels(&cov, &sets, t);
        let deep = py::deep_bases(&sets, &cov, t);
        let want = py::want(&pool.plan, &levels, &deep);
        let before = buildstore::fetch::fetched_bytes();
        // (How far the z6 tile's fill is, in its part: the tiles asked of GSI of those to fetch.)
        let f = py::fill(
            &net,
            &want,
            &dir,
            &cache,
            &root,
            handoff.as_deref(),
            &|l| eprintln!("{l}"),
            &|d, t| jobrt::jobs::report(d, t, "elevation tiles"),
            // (Each tile asked a safe point: jobrt::control::reached, for the job's measure.)
            &|| {
                jobrt::control::reached();
                jobrt::control::draining_lately()
            },
        )?;
        most = most.max(f.bytes);
        // (The tiles it asked of the network, the work its time is weighed by: a z6 tile whose
        // tiles were all stored took seconds, not the hours of one fetching them, agentcore::needs::per_work.)
        buildstore::costin::set("fetched", f.fetched + f.none + f.failed.len() as u64);
        println!(
            "{}",
            serde_json::json!({ "tile": u.slash(), "wanted": want.values().map(|s| s.len()).sum::<usize>(), "had": f.had, "fetched": f.fetched, "none": f.none, "bytes": f.bytes, "net_bytes": buildstore::fetch::fetched_bytes() - before, "failed": f.failed.len(), "cut": f.cut })
        );
        for e in f.failed.iter().take(20) {
            eprintln!("  failed: {e}");
        }
        // (Paused between its chunks: what it fetched is handed off, the z6 tile not done.)
        if f.cut {
            jobrt::control::safe_point("pyramids-fill");
            break;
        }
        // (Not done while a tile couldn't be fetched: its terrain waits for the fill, and reads
        // its pyramids' tiles from the store alone, so the next try fetches those few.)
        anyhow::ensure!(
            f.failed.is_empty(),
            "{}: {} of its elevation tiles couldn't be fetched (packed the rest; tried again on the next run)",
            u.slash(),
            f.failed.len()
        );
        jobrt::control::done("pyramids-fill", &u.slash());
        note_cost("pyramids-fill", &u.slash(), c);
    }
    Ok(scratch)
}

/// Seconds since the epoch as RFC 3339 UTC (`2026-10-05T03:55:11Z`).
fn utc(s: i64) -> String {
    let (days, rem) = (s.div_euclid(86400), s.rem_euclid(86400));
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem / 60 % 60, rem % 60)
}

/// RFC 3339 UTC as `utc` writes it (a catalogue's `created`), as seconds since the epoch (tests: `utc`'s
/// round trip).
#[cfg(test)]
fn epoch_of(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z'
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86400 + hh * 3600 + mm * 60 + ss)
}

// ---- base(U) from the pass ------------------------------------------------------------------

/// The pass's road values of a z6 tile: (OSM way id, record), sorted by id.
fn pass_roads(out: &Out, date: &str, u: TileId) -> Result<Vec<(u64, codecs::legacy::RoadRec)>> {
    let Some(name) = out.get(&format!("sources/osm/{date}/roads/{}", u.dash())) else { return Ok(Vec::new()) };
    let b = out.path(name).read()?;
    Ok(b.chunks_exact(32)
        .map(|c| (u64::from_le_bytes(c[..8].try_into().unwrap()), bytemuck::pod_read_unaligned(&c[8..32])))
        .collect())
}

/// Piece `piece` of the pass copied from the NAS to `local`, counted as the phase's bytes. (Its
/// bytes are the target's input measure already: the copy counts as it reads, store::nasio, and
/// buildstore::costin takes `bytes` from there.)
fn copy_piece(piece: &store::nasfs::NasPath, local: &Path) -> Result<u64> {
    let p = phase("copying pieces from the NAS");
    let n = piece.copy_data_to_local(local).with_context(|| format!("copy {}", piece.display()))?;
    p.count(n, 1);
    Ok(n)
}

/// pois <z6 tiles…> [--pass <date>]: each z6 tile's landmark candidates (roads::candidates), from
/// its extract through `extract --candidates` with the pass's hiking-route ends, as `work/pois/<u>`.
fn pois_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    let date = match opt(args, "--pass") {
        Some(d) => d,
        None => ::inputs::osmpass::latest_pass(out.root()).context("no complete OSM pass on the NAS (--pass)")?,
    };
    let setup = phase("reading the regions and their outlines");
    let (cov, _) = regions_coverage(out, args)?;
    let trailends = out
        .get(&format!("work/trailends/{date}"))
        // (The extract program's input, read where it lies: tests/nas_access.rs.)
        .map(|c| out.path(c).unchecked_path())
        .context("no hiking-route ends for the pass (the trailends step)")?;
    let bin = own_bin()?;
    std::fs::create_dir_all(scratch)?;
    // (Spaced as the z6 tiles' extract spaces them: inputs::dem::spacing.)
    let spacing = scratch.join(::inputs::dem::spacing::FILE);
    ::inputs::dem::spacing::Fine::of_records(out.root(), &out.manifest)?.write(&spacing)?;
    let units: Vec<TileId> = positional(args).iter().filter_map(|s| TileId::parse(s)).collect();
    drop(setup);
    for (k, &u) in units.iter().enumerate() {
        jobrt::control::safe_point("pois");
        jobrt::jobs::report(k as u64, units.len() as u64, "z6 tiles");
        let Some(piece) = out.get(&format!("sources/osm/{date}/pieces/{}", u.dash())).map(|n| out.path(n)) else {
            eprintln!("pois {}: no piece", u.slash());
            continue;
        };
        // (Begun once it has a piece: one skipped isn't left under way, the target a failure is
        // taken for when it names none, agentcore::agent::memguard::Targets::open.)
        let t = cost_start("pois", &u.slash());
        let local = scratch.join(format!("piece-{}.osm.pbf", u.dash()));
        let dir = scratch.join(format!("pois-{}", u.dash()));
        // Its extract's candidates a piece kept (task #889): a run resumed after it takes them, not
        // running the extract again. (The extract is one program: no safe point inside it.)
        let id = jobrt::resume_log::job_id(
            "pois",
            &pipeline::agent::build::POIS_V.to_string(),
            &u.slash(),
            &[
                &args.join(" "),
                piece.display().to_string().as_str(),
                &trailends.to_string_lossy(),
                &std::fs::read_to_string(&spacing)?,
            ],
        );
        let mut pieces = jobrt::resume_log::Pieces::open(scratch, (6, u.x, u.y), "pois", &id, jobrt::resume_log::on());
        let pois = pieces.piece((6, 0, 0), || {
            copy_piece(&piece, &local)?;
            let p = phase("extracting candidates (extract)");
            let mut c = jobrt::sys::program(&bin, "extract");
            c.arg(&dir).arg(&spacing).arg("--candidates").arg("--trailends").arg(&trailends).arg(&local);
            let o = store::spawn::output(&mut c).context("run extract")?;
            anyhow::ensure!(
                o.status.success(),
                "extract --candidates for {}: {}\n{}",
                u.slash(),
                o.status,
                String::from_utf8_lossy(&o.stderr).lines().rev().take(8).collect::<Vec<_>>().join("\n")
            );
            drop(p);
            std::fs::remove_file(&local).ok();
            Ok(std::fs::read(dir.join("pois.json"))?)
        });
        std::fs::remove_dir_all(&dir).ok();
        let pois = pois.map_err(|e| jobrt::control::stop_if_paused("pois", e))?;
        let p = phase("keeping the candidates in the coverage and writing them");
        // (Its candidates asked of the coverage, recorded with them: its key moves only once an
        // answer does, buildstore::asked.)
        let geo = pipeline::agent::idents::clip_geo(&cov, u);
        let asked = buildstore::asked::Run::start_target(out, "pois", &u.slash(), &cov, geo, &|_| None)?;
        let cands = roads::candidates::from_pois(&pois, u, asked.asking())?;
        let file = scratch.join(format!("pois-{}.jsonl.zst", u.dash()));
        roads::candidates::write(&file, &cands)?;
        drop(p);
        let p = phase("uploading the candidates");
        out.put_file(&format!("work/pois/{}", u.dash()), "jsonl.zst", &file)?;
        asked.put(out, Vec::new())?;
        drop(p);
        out.save()?;
        pieces.finish();
        jobrt::control::done("pois", &u.slash());
        let p = phase("removing scratch files");
        std::fs::remove_file(&local).ok();
        std::fs::remove_file(&file).ok();
        drop(p);
        eprintln!("pois {}: {} candidates ({:.0?})", u.slash(), cands.len(), t.elapsed());
        note_cost("pois", &u.slash(), t);
    }
    Ok(())
}

/// A local copy of a NAS file by logical name, made once under `cache/<logical>/` (content-named,
/// so never stale; older copies go).
fn local_copy(out: &Out, logical: &str, cache: &Path) -> Result<PathBuf> {
    let content = out.get(logical).with_context(|| format!("no {logical} in the manifest"))?;
    let src = out.path(content);
    let name = Path::new(content).file_name().context("file name")?.to_string_lossy().into_owned();
    let dir = cache.join(logical.replace('/', "-"));
    let local = dir.join(&name);
    let size = src.metadata()?.len();
    // (Held for the job, copied first when it isn't here whole: store::cachefile. Content-named:
    // one here of another length was cut short.)
    let copy = &mut |tmp: &Path| {
        let n = src.copy_data_to_local(&tmp)?;
        jobrt::timings::count(n, 1);
        if n != size {
            return Err(std::io::Error::other(format!("{n} of {size} bytes copied")));
        }
        Ok(())
    };
    store::cachefile::hold(&local, copy).with_context(|| format!("copy {}", src.display()))?;
    if std::fs::metadata(&local).map(|m| m.len()).ok() != Some(size) {
        store::cachefile::discard(&local);
        store::cachefile::hold(&local, copy).with_context(|| format!("copy {}", src.display()))?;
    }
    // (Other copies go, unless a job uses them.)
    for e in std::fs::read_dir(&dir)?.flatten() {
        if e.file_name().to_string_lossy() != name {
            store::cachefile::try_remove(&e.path());
        }
    }
    // Older passes' copies of the same file go too.
    if let Some(d) = logical.split('/').find(|s| ::inputs::osmpass::is_date(s)) {
        let me = logical.replace('/', "-");
        let (pre, post) = me.split_once(d).context("date")?;
        for e in std::fs::read_dir(cache)?.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n != me
                && n.len() == me.len()
                && n.starts_with(pre)
                && n.ends_with(post)
                && ::inputs::osmpass::is_date(&n[pre.len()..pre.len() + 10])
            {
                store::cachefile::remove_tree(&e.path());
            }
        }
    }
    Ok(local)
}

/// The terrain packs' z8 (roads::peaks::z8): the lo packs the manifest names, from local copies
/// under `cache`. The packs copied of all said as the stage under way every few seconds
/// (jobrt::jobs::saying: the copies took 13 min on a busy NAS, task #1145).
fn open_z8(out: &Out, cache: &Path) -> Result<roads::peaks::z8::Z8> {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let lo = roads::peaks::z8::lo_packs(&out.manifest);
    let done = AtomicUsize::new(0);
    let say = |_| {
        let k = done.load(Relaxed);
        let n = lo.len().max(1);
        jobrt::jobs::within_doing(k as f64 / n as f64, &format!("the z8 packs copied here, {k} of {n}"));
    };
    let packs = jobrt::jobs::saying(jobrt::jobs::SAY_EVERY, say, || {
        lo.iter()
            .map(|(l, q)| {
                let p = local_copy(out, l, cache)?;
                done.fetch_add(1, Relaxed);
                Ok((*q, p))
            })
            .collect::<Result<Vec<_>>>()
    })?;
    roads::peaks::z8::Z8::open(&packs, 4096)
}

/// summits [--pass <date>] [--cache dir]: every summit worldwide (roads::summits).
fn summits_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let cache =
        PathBuf::from(opt(args, "--cache").unwrap_or_else(|| scratch.join("cache").to_string_lossy().into_owned()));
    let t = std::time::Instant::now();
    let parts = Parts(&["Copying the summits", "Reading them", "Uploading"]);
    parts.start(0);
    let p = phase("copying the summits set here");
    let set = local_copy(out, &::inputs::osmpass::set_name(&date, "summits"), &cache)?;
    drop(p);
    parts.start(1);
    let p = phase("reading the summits");
    let summits = roads::summits::read_set(&set)?;
    drop(p);
    parts.start(2);
    let p = phase("writing");
    std::fs::create_dir_all(scratch)?;
    let file = scratch.join("summits.jsonl.zst");
    roads::summits::write(&file, &summits)?;
    drop(p);
    let p = phase("uploading");
    out.put_file(&format!("work/summits/{date}"), "jsonl.zst", &file)?;
    drop(p);
    out.save()?;
    std::fs::remove_file(&file).ok();
    eprintln!("summits: {} ({:.0?})", summits.len(), t.elapsed());
    Ok(())
}

/// peaks <z6 tiles…> [--pass <date>] [--cache dir] [--coarse-threads n]: prominence and
/// isolation of each z6 tile's peak candidates (roads::peaks::unit), as `work/peaks/<u>`.
fn peaks_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use roads::peaks::unit;
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let cache =
        PathBuf::from(opt(args, "--cache").unwrap_or_else(|| scratch.join("cache").to_string_lossy().into_owned()));
    let coarse_threads: usize = opt(args, "--coarse-threads").map(|s| s.parse()).transpose()?.unwrap_or(4);
    let p = phase("copying the summits here and reading them");
    let summits = roads::summits::read(&local_copy(out, &format!("work/summits/{date}"), &cache)?)?;
    drop(p);
    let p = phase("copying the terrain packs' z8 here");
    let z8 = open_z8(out, &cache)?;
    drop(p);
    let p = phase("making the summits' z8 base");
    let base8 = unit::Z8Base::new(&summits, &z8);
    drop(p);
    std::fs::create_dir_all(scratch)?;
    let units: Vec<TileId> = positional(args).iter().filter_map(|s| TileId::parse(s)).collect();
    // Each z6 tile's candidates and z12 tiles, the next z6 tile's read while this one's peaks are measured
    // (unit::read_ahead), from the packs as the manifest had them at the start (the job writes none).
    let pois: Vec<Option<store::nasfs::NasPath>> =
        units.iter().map(|u| out.get(&format!("work/pois/{}", u.dash())).map(|c| out.path(c))).collect();
    let packs = terrain::terrain_pack::ManifestTiles::new(out, "terrain");
    // (What every z6 tile's measure reads besides its own candidates and terrain: a `job_id`'s.)
    let read = jobrt::resume_log::names(
        out,
        std::iter::once(format!("work/summits/{date}"))
            .chain(roads::peaks::z8::lo_packs(&out.manifest).into_iter().map(|(l, _)| l)),
    );
    peaks_from(out, scratch, &units, &pois, &packs, &summits, &base8, &z8, coarse_threads, &read)
}

/// `peaks_step`'s z6 tiles measured, their z12 from the packs `packs`, the summits `summits` the
/// pass's.
#[allow(clippy::too_many_arguments)]
fn peaks_from(
    out: &mut Out,
    scratch: &Path,
    units: &[TileId],
    pois: &[Option<store::nasfs::NasPath>],
    packs: &terrain::terrain_pack::ManifestTiles,
    summits: &[roads::summits::Summit],
    base8: &roads::peaks::unit::Z8Base<'_>,
    z8: &roads::peaks::z8::Z8,
    coarse_threads: usize,
    read: &str,
) -> Result<()> {
    use roads::peaks::unit;
    let read_one = |&k: &usize| -> Result<(Vec<unit::UnitPeak>, unit::UnitZ12)> {
        let u = units[k];
        let p = phase("reading the candidates");
        let pois = pois[k].as_ref().with_context(|| format!("no candidates for {} (the pois step)", u.slash()))?;
        let peaks: Vec<unit::UnitPeak> = roads::candidates::read(pois)?
            .into_iter()
            .filter(|c| c.kind == "peak")
            .filter_map(|c| Some(unit::UnitPeak { id: c.osm.clone()?, key: c.key, lon: c.lon, lat: c.lat, ele: c.ele }))
            .collect();
        drop(p);
        let want = unit::tiles_wanted(
            &peaks.iter().map(|p| (p.lon as f64 * 1e-7, p.lat as f64 * 1e-7)).collect::<Vec<_>>(),
            29.5,
        );
        Ok((peaks, unit::UnitZ12::load_from(packs, &want)?))
    };
    // (Read ahead while the z6 tile before is under way: its failure named its own.)
    let load = |k: &usize| read_one(k).map_err(|e| jobrt::control::failed_on(e, "peaks", &[&units[*k].slash()]));
    let order: Vec<usize> = (0..units.len()).collect();
    unit::read_ahead(&order, load, |k, _, (peaks, z12)| {
        let u = units[k];
        // (A safe point before each z6 tile.)
        jobrt::control::safe_point("peaks");
        jobrt::jobs::report(k as u64, units.len() as u64, "z6 tiles");
        let t = cost_start("peaks", &u.slash());
        let p = phase("measuring prominence and isolation");
        // (Its pieces kept as measured, task #889: a pause stops at the next, the z6 tile resumed
        // there; what it reads, its candidates and the terrain's hi packs within its reach.)
        let mut near = vec![format!("work/pois/{}", u.dash())];
        for dy in -1i64..=1 {
            for dx in -1i64..=1 {
                let (x, y) = (i64::from(u.x) + dx, i64::from(u.y) + dy);
                if (0..64).contains(&y) {
                    near.push(format!("layers/terrain/hi/6-{}-{y}", x.rem_euclid(64)));
                }
            }
        }
        // (Its pieces carry the z8 tiles read since task #1475: "z8 read" keeps those before apart.)
        let id = jobrt::resume_log::job_id(
            "peaks",
            &pipeline::agent::build::PEAKS_V.to_string(),
            &u.slash(),
            &[read, &jobrt::resume_log::names(out, near), "z8 read"],
        );
        // (What its coarse stage reads of the z8, the tiles by their XXH3 (with those behind the
        // z8 heights of the summits it read there), recorded with its results: its key's lo line
        // moves only once one of those does, pipeline::agent::idents::peaks_lo, and the plan's
        // waits read the lo packs they're in, idents::peaks_lo_packs. Its line worked out as the
        // plan did, from the record before it, and spelled as the plan's key lines; it asks
        // nothing of the coverage.)
        use pipeline::agent::idents::{peaks_geo, peaks_lines};
        let (geo, lines) = peaks_geo(&out.manifest);
        let reask =
            |q: &str| roads::peaks::z8::question_tile(q).map(|(x, y)| roads::peaks::z8::tile_answer(z8.hash(x, y)));
        let cov = buildstore::coverage::Coverage::default();
        let asked = buildstore::asked::Run::start_target(out, "peaks", &u.slash(), &cov, geo.clone(), &reask)?
            .spelled(|l| peaks_lines(&l, &geo, &lines).join("\n"));
        let mut pieces =
            jobrt::resume_log::Pieces::open(scratch, (u.z, u.x, u.y), "peaks", &id, jobrt::resume_log::on());
        let (res, z8_read) = unit::run(&peaks, summits, base8, &z12, z8, coarse_threads, &mut pieces)
            .map_err(|e| jobrt::control::stop_if_paused("peaks", e))?;
        drop(p);
        let file = scratch.join(format!("peaks-{}.jsonl.zst", u.dash()));
        let p = phase("writing results");
        {
            use std::io::Write;
            let mut w = zstd::Encoder::new(std::fs::File::create(&file)?, 9)?.auto_finish();
            for (key, o) in &res {
                let mut v = o.json();
                v.as_object_mut().unwrap().remove("i");
                v["key"] = key.clone().into();
                serde_json::to_writer(&mut w, &v)?;
                w.write_all(b"\n")?;
            }
        }
        drop(p);
        let p = phase("uploading results");
        out.put_file(&format!("work/peaks/{}", u.dash()), "jsonl.zst", &file)?;
        let answers = z8_read
            .iter()
            .map(|&t| (roads::peaks::z8::tile_question(t), roads::peaks::z8::tile_answer(z8.hash(t.0, t.1))))
            .collect();
        asked.put(out, answers)?;
        drop(p);
        out.save()?;
        pieces.finish();
        jobrt::control::done("peaks", &u.slash());
        std::fs::remove_file(&file).ok();
        eprintln!(
            "peaks {}: {} peaks; z12 tiles {} from the packs, {} not built ({:.0?})",
            u.slash(),
            res.len(),
            z12.from.0,
            z12.from.1,
            t.elapsed()
        );
        // (Its inputs' measures: the peaks, the z12 tiles read.)
        buildstore::costin::set("peaks", peaks.len() as u64);
        buildstore::costin::set("z12_tiles", z12.from.0 as u64);
        note_cost("peaks", &u.slash(), t);
        Ok(())
    })?;
    jobrt::jobs::report(units.len() as u64, units.len() as u64, "z6 tiles");
    Ok(())
}

/// marks [--pass <date>] [--facts file] [--views file]: the landmark points from the current z6 tiles'
/// candidates and peaks (landmarks::marksjob), with the heritage sites, as markdata and the
/// marks packs. Facts (Wikidata, by QID) and monthly pageviews: the files given, else the items
/// job's for the pass.
fn marks_step(out: &mut Out, args: &[String]) -> Result<()> {
    use serde_json::Value;
    use std::collections::HashMap;
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let cov = coverage_of(out, args)?;
    let read_json = |p: store::nasfs::Place| -> Result<Value> {
        let p = p.loc();
        Ok(serde_json::from_slice(&p.read().with_context(|| format!("read {}", p.display()))?)?)
    };
    // The items job's for this pass.
    let items = |name: &str| -> Result<store::nasfs::Place> {
        let l = format!("sources/items/{date}/{name}");
        Ok(store::nasfs::Place::Nas(out.path(out.get(&l).with_context(|| format!("no {l} (the items step)"))?)))
    };
    let facts_file = match opt(args, "--facts") {
        Some(f) => store::nasfs::Place::Local(PathBuf::from(f)),
        None => items("facts")?,
    };
    let views_file = match opt(args, "--views") {
        Some(f) => store::nasfs::Place::Local(PathBuf::from(f)),
        None => items("views")?,
    };
    let p = phase("reading the items' facts and pageviews");
    let facts: HashMap<String, Value> = serde_json::from_value(read_json(facts_file)?)?;
    let views: HashMap<String, f64> = serde_json::from_value(read_json(views_file)?)?;
    drop(p);
    let units = pipeline::agent::build::pois_units(&cov, &date, &out.manifest);
    let parts =
        Parts(&["Reading every z6 tile's candidates and peaks", "Ranking the landmarks", "Writing their tiles"]);
    parts.start(0);
    let p = phase("reading every z6 tile's candidates and peaks");
    let mut cands: Vec<(String, landmarks::marksjob::Candidate)> = Vec::new();
    let (mut with_peaks, mut missing_peaks) = (0, 0);
    for (u, _, _) in &units {
        let Some(pc) = out.get(&format!("work/pois/{}", u.dash())).map(|c| out.path(c)) else { continue };
        let mut peaks: HashMap<String, Value> = HashMap::new();
        if let Some(pk) = out.get(&format!("work/peaks/{}", u.dash())).map(|c| out.path(c)) {
            use std::io::BufRead;
            for line in std::io::BufReader::new(zstd::Decoder::new(pk.open()?)?).lines() {
                let mut v: Value = serde_json::from_str(&line?)?;
                let key = v
                    .as_object_mut()
                    .and_then(|o| o.remove("key"))
                    .and_then(|k| k.as_str().map(str::to_string))
                    .context("a peak without its key")?;
                peaks.insert(key, v);
            }
        }
        for c in roads::candidates::read(&pc)? {
            let pk = peaks.get(&c.key).cloned();
            if c.kind == "peak" {
                if pk.is_some() {
                    with_peaks += 1
                } else {
                    missing_peaks += 1
                }
            }
            cands.push((c.key.clone(), landmarks::marksjob::from_unit(&c, pk, &facts)));
        }
    }
    drop(p);
    anyhow::ensure!(missing_peaks == 0, "marks: {missing_peaks} peaks have no prominence yet (the peaks step)");
    // One order for every candidate, whichever z6 tile it came from.
    cands.sort_by(|a, b| a.0.cmp(&b.0));
    let cands: Vec<landmarks::marksjob::Candidate> = cands.into_iter().map(|c| c.1).collect();
    eprintln!("marks: {} candidates from {} units ({with_peaks} peaks)", cands.len(), units.len());
    parts.start(1);
    let p = phase("ranking the landmarks");
    let pts = landmarks::marksjob::poi_points(&cands, &views);
    let summits = landmarks::marksjob::summits_list(&pts);
    let mut all = pts;
    drop(p);
    // The pass's heritage (the heritage job's outputs).
    let p = phase("reading the heritage sites");
    let src = landmarks::markconv::heritage_source(&date);
    eprintln!("marks: heritage from {src}");
    all.extend(landmarks::markconv::heritage_marks(out, &src)?);
    drop(p);
    parts.start(2);
    let c = landmarks::markconv::write(out, &src, all, summits)?;
    eprintln!("marks: {} points, {} markdata tiles, {} thinned tiles", c.points, c.tiles, c.thinned);
    Ok(())
}

/// items [--pass <date>] [--cache dir]: facts and pageviews for the current z6 tiles'
/// candidates' Wikidata items (landmarks::items, then landmarks::pageviews, per pass epoch), as
/// sources/items/<date>/{facts,views}.
/// What landmarks::items fetched is kept on the NAS too (agentcore::answers:
/// sources/items/<date>/answers.tar.zst), made one with its cache here as it starts, and sent there
/// as it ends, finished or not, or at the next start when it was stopped (the agent's SIGTERM ends
/// it at once).
fn items_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let cov = coverage_of(out, args)?;
    let cache =
        PathBuf::from(opt(args, "--cache").unwrap_or_else(|| scratch.join("cache").to_string_lossy().into_owned()))
            .join("items");
    let (mut facts, mut views) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
    let is_qid = |q: &str| q.len() > 1 && q.starts_with('Q') && q[1..].bytes().all(|b| b.is_ascii_digit());
    const PARTS: &[&str] = &[
        "Gathering the landmark candidates' Wikidata items",
        "Fetching their facts from Wikidata",
        "Looking up their Wikipedia articles",
        "Counting their pageviews in four months of Wikipedia's dumps",
        "Uploading",
    ];
    let parts = Parts(PARTS);
    parts.start(0);
    let p = phase("gathering the candidates' items");
    // (The z6 tiles read of all said every few seconds, jobrt::jobs::saying: their candidates' files
    // took 15 min on a busy NAS, task #1145.)
    let units = pipeline::agent::build::pois_units(&cov, &date, &out.manifest);
    let read = std::sync::atomic::AtomicUsize::new(0);
    let say = |_| {
        let (k, n) = (read.load(std::sync::atomic::Ordering::Relaxed), units.len().max(1));
        jobrt::jobs::within_doing(k as f64 / n as f64, &format!("the z6 tiles' candidates read, {k} of {n}"));
    };
    jobrt::jobs::saying(jobrt::jobs::SAY_EVERY, say, || -> Result<()> {
        for (u, _, _) in &units {
            if let Some(pc) = out.get(&format!("work/pois/{}", u.dash())).map(|c| out.path(c)) {
                for c in roads::candidates::read(&pc)? {
                    let Some(q) = c.qid.as_deref() else { continue };
                    if is_qid(q) {
                        facts.insert(q.to_string());
                    }
                    let first = q.split(';').next().unwrap_or("").trim();
                    if is_qid(first) {
                        views.insert(first.to_string());
                    }
                }
            }
            read.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    })?;
    drop(p);
    // The pass's answers: this Mac's and the NAS's made one.
    // (With the budgets on: this Mac's answers held while the step runs, after the agent sending
    // them if it is, and each sync and keep under the answers' lease on the NAS.)
    let _hold = agentcore::answers::Local::for_job(cache.parent().unwrap_or(&cache))?;
    let p = phase("merging the pass's answers with the NAS's");
    let kept = agentcore::answers::items(out.root(), &cache, &date).leased(jobrt::budget::lease::Leasing::for_job());
    let answers = || agentcore::answers::items_files(&cache, &date);
    eprintln!("items: the pass's answers {}", kept.sync(&answers(), &scratch.join("answers"))?.words());
    drop(p);
    let dir = scratch.join("items-out");
    let wikidata = {
        let s = ::inputs::inputs::sources::read(out.root(), &out.manifest)?;
        s.role(::inputs::inputs::sources::WIKIDATA)?.url()?.to_string()
    };
    let p = phase("items");
    let ran = landmarks::items::run(&wikidata, &facts, &views, &date, &cache, &dir, &|i| parts.start(i));
    drop(p);
    // What it fetched, on the NAS whether or not it finished (stopped, at the next start).
    let p = phase("sending the pass's answers to the NAS");
    let sent = kept.keep(&answers(), &scratch.join("answers"));
    drop(p);
    match sent {
        Ok(true) => eprintln!("items: the pass's answers sent to the NAS"),
        Ok(false) => {}
        Err(e) => eprintln!("items: the pass's answers not sent to the NAS now ({e:#}); the next start sends them"),
    }
    ran?;
    parts.start(3);
    let months = pageview_months(out, cache.join("months"))?;
    landmarks::pageviews::items(&cache, &date, &views, facts.len(), &months, &dir)?;
    parts.start(4);
    let _p = phase("uploading");
    for name in ["facts", "views", "meta"] {
        out.put_file(&format!("sources/items/{date}/{name}"), "json", &dir.join(format!("{name}.json")))?;
    }
    out.save()?;
    eprintln!("items: {} items with facts asked, {} for views", facts.len(), views.len());
    Ok(())
}

/// heritage [--pass <date>] [--dem dir] [--cache dir]: the rest of the heritage chain
/// (landmarks::heritagewd, landmarks::heritagedetails, landmarks::areadetails, landmarks::whsshapes, landmarks::filterprops,
/// landmarks::pageviews, landmarks::interest::heritage; then the map's layers, landmarks::heritage_layers) in the stand-in root on the
/// heritage-sites job's outputs (docs/phase5.md "Heritage and area flags"), over the same cover: the pass's areas and named objects within it
/// (named with the chain's filter), and for the World Heritage parts the pass's `whs` set within
/// it (one clip per set and cover, kept in the cache: `whs_over_cover`). The park facts are the pass's answers'
/// (`areas-wikidata.json`: landmarks::areadetails asks Wikidata for those it lacks); the pageview months are
/// the items job's cache, the epoch's months; the layers' English is the things' own (the map's
/// server adds the translations' as it serves them: docs/inputs.md §6.5.3).
/// No stops & sights (the marks job's). Its outputs go to `work/heritage/<date>/<file>`. Its
/// caches are the pass's answers (`Epoch`: this Mac's working copy, made one with the NAS's
/// archive); what the chain fetched goes to the NAS as it ends, finished or not, or at the next
/// start when it was stopped.
fn heritage_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use landmarks::heritage::{base_logical, cover_tiles, tiles_geojson, COVER_Z};
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let cov = coverage_of(out, args)?;
    let dem = std::fs::canonicalize(opt(args, "--dem").unwrap_or_else(|| "dem".into()))?;
    let cache =
        PathBuf::from(opt(args, "--cache").unwrap_or_else(|| scratch.join("cache").to_string_lossy().into_owned()));
    let t0 = std::time::Instant::now();
    std::fs::create_dir_all(scratch)?;
    // Its parts; then the chain, each script in its part.
    let parts = Parts(&[
        "Getting ready: the coverage's protected areas and named places (osmium)",
        "Looking up details: Wikidata facts, descriptions, the areas' sizes",
        "Tracing the World Heritage Sites' lines and areas; stamping the filters' numbers",
        "Weighing fame: counting Wikipedia pageviews, finding what's rare nearby",
        "Writing the map's layers and uploading them",
    ]);
    let chain = [
        (1, "heritagewd"),
        (1, "heritagedetails"),
        (1, "areadetails"),
        (2, "whsshapes"),
        (2, "filterprops"),
        (3, "pageviews"),
        (3, "interest"),
    ];
    parts.start(0);
    stage(0, 5, "reading the pass's answers and the heritage sites");
    let epoch = heritage_epoch(out, &date, &cache, scratch)?;
    // As it ends, finished or failed (stopped by a signal, it doesn't run: the next start sends what
    // it fetched): the named places' export gone (made again each run, 3 GB), and what the chain
    // fetched kept on the NAS.
    let _end = OnEnd(|| {
        std::fs::remove_file(epoch.dir.join("osm/named.geojsonseq")).ok();
        epoch.keep(scratch);
    });
    let p = phase("copying the heritage sites here");
    let root = heritage_root(scratch, &dem, Some(&epoch.dir))?;
    let b = root.join("data/build");
    // The heritage-sites job's outputs, as heritage.py left them.
    for stem in ["heritage", "heritage-areas", "special", "indigenous", "heritage-sources"] {
        let c = out
            .get(&base_logical(&date, stem))
            .with_context(|| format!("no {stem} for the pass of {date} (the heritage-sites step)"))?;
        p.count(out.path(c).copy_data_to_local(&b.join(format!("{stem}.json")))?, 1);
    }
    drop(p);
    // No stops & sights.
    std::fs::write(b.join("pois.json"), br#"{"type":"FeatureCollection","features":[]}"#)?;
    std::fs::write(b.join("details-poi.jsonl"), b"")?;
    let inputs = ["pois.json", "details-poi.jsonl"];
    // The cover, and the pass's sets within it.
    let tiles = cover_tiles(&cov);
    let poly = scratch.join("cover.geojson");
    std::fs::write(&poly, serde_json::to_vec(&tiles_geojson(COVER_Z, &tiles))?)?;
    stage(1, 5, "clipping the protected areas to the coverage (osmium)");
    areas_over_cover(out, &date, &poly, scratch, &root.join("data/areas/areas.geojsonseq"))?;
    stage(2, 5, "clipping the pass's named places to the coverage (osmium)");
    let p = phase("clipping the named places to the cover (osmium)");
    let named = osmium_clip_nas(
        &out.path(out.get(&::inputs::osmpass::set_name(&date, "named")).context("the pass's named set")?),
        &poly,
        &scratch.join("named-cover.osm.pbf"),
    )?;
    drop(p);
    // The chain's filter of named objects (the set also keeps the World Heritage tags).
    let named_today = scratch.join("named.osm.pbf");
    let mut c = ::inputs::osmpass::osmium();
    c.arg("tags-filter").arg(&named).args([
        "nwr/historic",
        "nwr/heritage",
        "nwr/tourism=museum,attraction,viewpoint",
        "nwr/man_made=lighthouse",
        "nwr/railway=station",
        "nwr/building=train_station,church,cathedral",
        "nwr/amenity=place_of_worship",
        "nwr/boundary=protected_area,national_park",
        "nwr/leisure=park",
        "nwr/military",
        "-o",
    ]);
    c.arg(&named_today).arg("--overwrite");
    stage(3, 5, "filtering them as the chain reads them (osmium)");
    let p = phase("filtering and exporting the named places (osmium)");
    osmium_run(c, "osmium tags-filter (named)")?;
    std::fs::create_dir_all(epoch.dir.join("osm"))?;
    let mut c = ::inputs::osmpass::osmium();
    c.arg("export")
        .arg(&named_today)
        .args(["-f", "geojsonseq", "--overwrite", "-o"])
        .arg(epoch.dir.join("osm/named.geojsonseq"));
    osmium_quiet(c, "osmium export (named)")?;
    std::fs::remove_file(&named).ok();
    std::fs::remove_file(&named_today).ok();
    drop(p);
    // The pass's World Heritage sources within the cover, once per pass and cover (landmarks::whsshapes'
    // merged.osm.pbf).
    stage(4, 5, "clipping the pass's World Heritage sources to the coverage (osmium, once a pass)");
    let p = phase("clipping the World Heritage sources to the cover (osmium, once a pass)");
    let merged = whs_over_cover(out, &date, &poly, &cache, scratch)?;
    drop(p);
    // (Safe points, task #890: here, the clip held in the cache by its set and cover, which a resumed
    // run takes up, and after each script of the chain (and each Wikidata batch heritagewd and
    // areadetails keep, task #999), what it fetched kept in the pass's answers
    // (sent to the NAS as the step ends, paused too). A resumed run starts the step over, nothing
    // partial taken up but the cached clip: it redoes the clips before it (minutes) and runs every
    // script again, those done finding what they fetched in the answers (kept for the pass, never
    // expired), so it's a run as any other, only with less to fetch.)
    jobrt::control::piece_saved()?;
    let p = phase("linking the caches");
    jobrt::sys::symlink(&merged, &root.join("data/osm/merged.osm.pbf"))?;
    // The park facts: the pass's answers' (none yet: landmarks::areadetails asks for them all).
    let facts = epoch.dir.join("areas-wikidata.json");
    if !facts.exists() {
        std::fs::write(&facts, b"{}")?;
    }
    jobrt::sys::symlink(&facts, &root.join("data/areas/wikidata.json"))?;
    // The pageview months: the items job's cache (the same files: its months' indexes).
    let pv = cache.join("items");
    std::fs::create_dir_all(pv.join("months"))?;
    jobrt::sys::symlink(&pv, &root.join("data/pageviews"))?;
    drop(p);
    // (The declared sources the chain asks: Wikidata, Wikipedia.)
    let ends = {
        use ::inputs::inputs::sources::{read, WIKIDATA, WIKIPEDIA};
        let s = read(out.root(), &out.manifest)?;
        landmarks::heritagewd::Endpoints {
            wikidata: s.role(WIKIDATA)?.url()?.to_string(),
            wikipedia: s.role(WIKIPEDIA)?.url()?.to_string(),
        }
    };
    for (k, (part, script)) in chain.iter().enumerate() {
        if k == 0 || chain[k - 1].0 != *part {
            parts.start(*part);
        }
        let mine: Vec<&str> = chain.iter().filter(|c| c.0 == *part).map(|c| c.1).collect();
        stage(mine.iter().position(|s| s == script).unwrap_or(0) as u64, mine.len() as u64, script);
        if *script == "heritagewd" {
            // (Ours, as the next: landmarks::heritagewd, landmarks::heritagedetails, landmarks::areadetails,
            // landmarks::filterprops, landmarks::pageviews.)
            let _p = phase("heritagewd");
            landmarks::heritagewd::run(&root, &ends)?;
        } else if *script == "heritagedetails" {
            let _p = phase("heritagedetails");
            landmarks::heritagedetails::run(&root)?;
        } else if *script == "areadetails" {
            let _p = phase("areadetails");
            landmarks::areadetails::run(&root, &ends.wikidata)?;
        } else if *script == "whsshapes" {
            let _p = phase("whsshapes");
            landmarks::whsshapes::run(&root, &ends.wikidata)?;
        } else if *script == "interest" {
            let _p = phase("interest");
            landmarks::interest::heritage(&root)?;
        } else if *script == "filterprops" {
            let _p = phase("filterprops");
            landmarks::filterprops::run(&b)?;
        } else if *script == "pageviews" {
            let _p = phase("pageviews");
            landmarks::pageviews::heritage(&root, &date, &ends.wikidata, &pageview_months(out, pv.join("months"))?)?;
        } else {
            unreachable!("{script}: not a step of the chain");
        }
        jobrt::control::piece_saved()?;
    }
    parts.start(4);
    stage(0, 2, "making the map's layers");
    landmarks::heritage_layers::write_all(&b, &root.join("data/heritage/wd/items.jsonl"))?;
    stage(1, 2, "uploading");
    let p = phase("uploading");
    // Outputs (not the stops & sights' stand-ins), the pass's
    // earlier ones this run didn't make dropped.
    let mut wrote: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&b)?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    files.sort();
    let n = files.len().max(1) as f64;
    for (k, p) in files.into_iter().enumerate() {
        jobrt::jobs::within(k as f64 / n);
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let (stem, ext) = name.split_once('.').unwrap_or((name.as_str(), "bin"));
        if inputs.contains(&name.as_str()) || name.ends_with(".tmp") || name.starts_with('.') {
            continue;
        }
        let l = format!("work/heritage/{date}/{stem}");
        out.put_file(&l, ext, &p)?;
        wrote.insert(l);
    }
    let prefix = format!("work/heritage/{date}/");
    let stale: Vec<String> = out
        .manifest
        .range(prefix.clone()..)
        .take_while(|(l, _)| l.starts_with(&prefix))
        .map(|(l, _)| l.clone())
        .filter(|l| !l[prefix.len()..].contains('/') && !wrote.contains(l) && out.may_remove(l))
        .collect();
    for l in stale {
        out.remove(&l);
    }
    drop(p);
    out.save()?;
    eprintln!("heritage: {} files ({:.0?})", wrote.len(), t0.elapsed());
    Ok(())
}

/// Runs an osmium command, failing with its name; how far it is (its `--progress`) is said as the
/// stage's under way (jobrt::jobs::within).
fn osmium_run(mut c: std::process::Command, what: &str) -> Result<()> {
    c.arg("--progress");
    let st = jobrt::jobs::run_watched(&mut c, jobrt::jobs::within).with_context(|| format!("run {what}"))?;
    anyhow::ensure!(st.success(), "{what} failed: {st}");
    Ok(())
}

/// Runs an osmium command that's quick after the one before in its stage (an export of what was
/// just clipped), failing with its name: its progress not said (a second bar would set the stage's
/// back).
fn osmium_quiet(mut c: std::process::Command, what: &str) -> Result<()> {
    let st = store::spawn::status(&mut c).with_context(|| format!("run {what}"))?;
    anyhow::ensure!(st.success(), "{what} failed: {st}");
    Ok(())
}

/// `src` within the polygon file (whole relations: smart), into `dest`.
fn osmium_clip(src: &Path, poly: &Path, dest: &Path) -> Result<PathBuf> {
    let mut c = ::inputs::osmpass::osmium();
    c.args(["extract", "--strategy", "smart", "--overwrite", "-p"]).arg(poly).arg(src).arg("-o").arg(dest);
    osmium_run(
        c,
        &format!("osmium extract ({})", src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
    )?;
    Ok(dest.to_path_buf())
}

/// `osmium_clip` of a set read where it lies on the NAS: its reads of the set counted
/// (store::nasfs::NasPath::read_by_program, `inputs::osmpass::SMART`: osmium's reads and opens).
fn osmium_clip_nas(src: &store::nasfs::NasPath, poly: &Path, dest: &Path) -> Result<PathBuf> {
    src.read_by_program(::inputs::osmpass::SMART, |p| osmium_clip(p, poly, dest))
}

/// The pass's protected areas and Indigenous lands within the cover, as heritage.py's areas.geojsonseq.
fn areas_over_cover(out: &Out, date: &str, poly: &Path, scratch: &Path, dest: &Path) -> Result<()> {
    let set = out.path(out.get(&::inputs::osmpass::set_name(date, "areas")).context("the pass's areas set")?);
    let p = phase("clipping the protected areas to the cover (osmium)");
    let clip = osmium_clip_nas(&set, poly, &scratch.join("areas-cover.osm.pbf"))?;
    drop(p);
    let _p = phase("exporting the protected areas (osmium)");
    let mut c = ::inputs::osmpass::osmium();
    c.args(["export", "-f", "geojsonseq", "--geometry-types=polygon", "-a", "type,id", "--overwrite", "-o"])
        .arg(dest)
        .arg(&clip);
    osmium_quiet(c, "osmium export (areas)")?;
    std::fs::remove_file(&clip).ok();
    Ok(())
}

/// The pass's World Heritage sources (its `whs` set, inputs::osmpass::SETS) within the cover
/// (whole multipolygons: smart), kept in the cache for the set and cover
/// (`heritage-merged-<date>-<set and cover>.osm.pbf`; others go): landmarks::whsshapes' merged.osm.pbf,
/// what it reads of it the same as the filtered planet's clip gave it (task #496). The set, about
/// a fifth of the filtered planet, is copied here first when there's room (osmium reads its input
/// three times), else read where it is; once per set and cover.
fn whs_over_cover(out: &Out, date: &str, poly: &Path, cache: &Path, scratch: &Path) -> Result<PathBuf> {
    let set = out.get(&::inputs::osmpass::set_name(date, "whs")).context("the pass's whs set (pass-sets makes it)")?;
    let mut ins = std::fs::read(poly)?;
    ins.extend_from_slice(set.as_bytes());
    let id = store::naming::hash16(&ins)[..12].to_string();
    let name = format!("heritage-merged-{date}-{id}.osm.pbf");
    let dest = cache.join(&name);
    // Held for the job (store::cachefile: osmium and the scripts read it by name); clipped first
    // when it isn't here, osmium writing into the held temporary file in place (--overwrite: the
    // same file, truncated), with a name osmium reads as a PBF.
    if store::cachefile::hold_existing(&dest)?.is_none() {
        let src = out.path(set);
        let local = scratch.join("whs.osm.pbf");
        let room = jobrt::room::free_past(scratch, jobrt::room::job_target()) > 3 * src.metadata()?.len();
        if room {
            let _p = jobrt::timings::sub("copying the whs set here");
            jobrt::timings::count(src.copy_data_to_local(&local)?, 1);
        }
        let (tmp, held) = store::cachefile::scratch(&cache.join(format!("{name}.tmp.osm.pbf")))?;
        let pbf = tmp.with_extension("osm.pbf");
        std::fs::hard_link(&tmp, &pbf)?;
        let clipped = if room { osmium_clip(&local, poly, &pbf) } else { osmium_clip_nas(&src, poly, &pbf) };
        std::fs::remove_file(&local).ok();
        // (osmium writes in place, but one that made a file of its own there is followed:
        // store::cachefile::publish. The same file under both names: the rename does nothing.)
        std::fs::rename(&pbf, &tmp).ok();
        std::fs::remove_file(&pbf).ok();
        if let Err(e) = clipped {
            std::fs::remove_file(&tmp).ok();
            return Err(e);
        }
        store::cachefile::publish(held, &tmp, &dest)?;
    }
    // (Other sets' and covers' clips go, unless a job uses them.)
    for e in std::fs::read_dir(cache)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("heritage-merged-") && n != name && !n.contains(".tmp") {
            store::cachefile::try_remove(&e.path());
        }
    }
    Ok(dest)
}

/// This pass's working copy of the heritage chain's answers (`dir`, `cache/heritage-<date>`), which
/// the chain's scripts add their caches to, and the NAS's archive of them (`kept`).
struct Epoch {
    dir: PathBuf,
    kept: agentcore::answers::Kept,
    /// This Mac's answers held while the step runs, with the budgets on (agentcore::answers::Local).
    _hold: Option<agentcore::answers::Local>,
}

impl Epoch {
    /// What the chain fetched sent to the NAS (as a step ends, finished or not; a step stopped by a
    /// signal doesn't run this, and the next start sends it).
    fn keep(&self, scratch: &Path) {
        let _p = phase("sending the pass's answers to the NAS");
        match self.kept.keep(&agentcore::answers::heritage_files(&self.dir), &scratch.join("answers")) {
            Ok(true) => eprintln!("heritage: the pass's answers sent to the NAS"),
            Ok(false) => {}
            Err(e) => {
                eprintln!("heritage: the pass's answers not sent to the NAS now ({e:#}); the next start sends them")
            }
        }
    }
}

/// Runs its function when dropped: as a step ends, finished or failed (not when a signal stops
/// it: scenic-build has no handler).
struct OnEnd<F: FnMut()>(F);

impl<F: FnMut()> Drop for OnEnd<F> {
    fn drop(&mut self) {
        (self.0)()
    }
}

/// This pass's working copy of the heritage chain's answers (`cache/heritage-<date>`), made one with
/// the NAS's (agentcore::answers: `sources/items/<date>/heritage.tar.zst`); a new pass's starts from
/// the last pass's answers (agentcore::answers::heritage_start). Other passes' copies go, and the
/// copies of the registers' snapshot the chain worked in before the registers became an input
/// (`heritage-<date>-<id>`).
fn heritage_epoch(out: &Out, date: &str, cache: &Path, scratch: &Path) -> Result<Epoch> {
    let hold = agentcore::answers::Local::for_job(cache)?;
    let p = phase("readying the pass's answers");
    let epoch = cache.join(format!("heritage-{date}"));
    std::fs::create_dir_all(&epoch)?;
    for e in std::fs::read_dir(cache)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let other_epoch =
            n.strip_prefix("heritage-").is_some_and(|r| r.len() >= 10 && ::inputs::osmpass::is_date(&r[..10]))
                && e.path() != epoch;
        if other_epoch {
            std::fs::remove_dir_all(e.path()).ok();
        }
    }
    drop(p);
    let _p = phase("merging the pass's answers with the NAS's");
    // (The registers' snapshot's caches, for the first pass since the registers became an input.)
    let legacy = out.get("sources/registers/legacy").map(|c| out.path(c));
    if let Some(a) = agentcore::answers::heritage_start(out.root(), &epoch, date, legacy.as_ref())? {
        eprintln!("heritage: the pass's answers start from {}", a.display());
    }
    std::fs::write(epoch.join(".done"), b"")?;
    let e = Epoch {
        kept: agentcore::answers::heritage(out.root(), &epoch, date).leased(jobrt::budget::lease::Leasing::for_job()),
        dir: epoch,
        _hold: hold,
    };
    eprintln!(
        "heritage: the pass's answers {}",
        e.kept.sync(&agentcore::answers::heritage_files(&e.dir), &scratch.join("answers"))?.words()
    );
    Ok(e)
}

/// A stand-in root laid out as the repository for the heritage scripts: `dem/` the app's
/// scripts (run in its lock file's environment, jobrt::pyenv),`data/heritage` this pass's working copy of the chain's
/// answers (`epoch`; an empty folder for heritage.py, which fetches nothing).
fn heritage_root(scratch: &Path, dem: &Path, epoch: Option<&Path>) -> Result<PathBuf> {
    let _p = phase("making the scripts' stand-in root");
    let root = scratch.join("heritage-root");
    std::fs::remove_dir_all(&root).ok();
    for d in ["dem", "data/build", "data/areas", "data/osm"] {
        std::fs::create_dir_all(root.join(d))?;
    }
    for e in std::fs::read_dir(dem)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if e.path().is_file() && n.ends_with(".py") {
            store::sys::copy_data(e.path(), root.join("dem").join(&n))?;
        }
    }
    match epoch {
        Some(e) => jobrt::sys::symlink(&e, &root.join("data/heritage"))?,
        None => std::fs::create_dir_all(root.join("data/heritage"))?,
    }
    Ok(root)
}

/// Runs one of the heritage scripts in a stand-in root, in the Python environment of the app's
/// lock file (jobrt::pyenv: shared by the versions with that lock, made if it's missing).
fn heritage_script(root: &Path, dem: &Path, script: &str, args: &[&str]) -> Result<()> {
    let t = std::time::Instant::now();
    let mut c = store::spawn::command(jobrt::pyenv::python(dem)?);
    c.current_dir(root.join("dem")).arg(script).args(args);
    // (Its phase, its own phases under it: dem/timings.py.)
    let _p = phase(script);
    jobrt::timings::child(&mut c);
    let st = store::spawn::status(&mut c).with_context(|| format!("run {script}"))?;
    anyhow::ensure!(st.success(), "{script} failed: {st}");
    eprintln!("heritage: {script} done ({:.0?})", t.elapsed());
    Ok(())
}

/// The pageview months' indexes (landmarks::pageviews): this Mac's in `dir` (the items job's cache's
/// `months`), the NAS's in `sources/pageviews`, a month's dump where the declared `pageviews` source
/// says.
fn pageview_months(out: &Out, dir: PathBuf) -> Result<landmarks::pageviews::Months> {
    let s = ::inputs::inputs::sources::read(out.root(), &out.manifest)?;
    let url = s.role(::inputs::inputs::sources::PAGEVIEWS)?.url()?.to_string();
    // (pageviews' store of the months' indexes, raw: tests/nas_access.rs.)
    Ok(landmarks::pageviews::Months::new(dir, Some(out.root().join("sources/pageviews").unchecked_path()), url))
}

/// The accepted version of input `unit` the step reads: the index the agent names (`--<unit>-index`,
/// from the records it planned with), else the records' now (by hand).
fn accepted_input(out: &Out, args: &[String], unit: &str) -> Result<Option<::inputs::inputs::Accepted>> {
    match opt(args, &format!("--{unit}-index")) {
        Some(index) => {
            let m = std::collections::BTreeMap::from([(::inputs::inputs::logical(unit), index)]);
            ::inputs::inputs::open(out.root(), &m, unit)
        }
        None => ::inputs::inputs::open(out.root(), &out.manifest, unit),
    }
}

/// The accepted registers meeting the cover, laid out for heritage.py in `dir` (`<id>.geojson` and
/// `<id>.toml`, links to the checked copies), and the accepted matches in `matches` (None without
/// any). The registers, by id.
fn heritage_inputs(
    out: &Out,
    args: &[String],
    cov: &buildstore::coverage::Coverage,
    dir: &Path,
    matches: &Path,
) -> Result<(Vec<String>, Option<PathBuf>)> {
    use ::inputs::inputs::{heritage, heritage_matches};
    let _p = phase("laying out the accepted registers");
    let a = accepted_input(out, args, heritage::UNIT)?
        .context("no accepted heritage registers (the input check takes inputs/heritage/ in)")?;
    std::fs::remove_dir_all(dir).ok();
    std::fs::create_dir_all(dir)?;
    let regs = landmarks::heritage::registers_meeting(cov, &a);
    for r in &regs {
        // (Linked for heritage.py to read where they lie: tests/nas_access.rs.)
        jobrt::sys::symlink(&out.root().join(&r.geojson).unchecked_path(), &dir.join(format!("{}.geojson", r.id)))?;
        jobrt::sys::symlink(&out.root().join(&r.toml).unchecked_path(), &dir.join(format!("{}.toml", r.id)))?;
    }
    std::fs::remove_dir_all(matches).ok();
    let m = match accepted_input(out, args, heritage_matches::UNIT)? {
        Some(m) if !m.index.files.is_empty() => {
            std::fs::create_dir_all(matches)?;
            for (k, (p, copy)) in m.files().enumerate() {
                let name = format!("{k:04}-{}", p.replace('/', "+"));
                jobrt::sys::symlink(&copy.unchecked_path(), &matches.join(name))?;
            }
            Some(matches.to_path_buf())
        }
        _ => None,
    };
    Ok((regs.into_iter().map(|r| r.id).collect(), m))
}

/// heritage-sites [--pass <date>] [--dem dir] [--heritage-index i] [--heritage-matches-index i]:
/// the heritage sites and designated areas the z6 tiles read (landmarks::heritage): heritage.py in a
/// stand-in root, over the tiles within 20 km of the coverage, on the accepted heritage registers
/// meeting them (docs/inputs.md §6.5: the indexes the agent names, from the records it planned
/// with; by hand, the records' now), the owner's matches, and the pass's protected areas (its
/// `areas` set within those tiles, as heritage.py's areas.geojsonseq). Its outputs go to
/// `work/heritage/<date>/base/<file>`, and per z6 tile the sites' positions and the area polygons.
fn heritage_sites_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use landmarks::heritage::{
        base_logical, cover_tiles, put_parts, put_slices, slice_areas, slice_parts, slice_sites, tiles_bytes,
        tiles_geojson, COVER_Z,
    };
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let cov = coverage_of(out, args)?;
    let dem = std::fs::canonicalize(opt(args, "--dem").unwrap_or_else(|| "dem".into()))?;
    let t0 = std::time::Instant::now();
    std::fs::create_dir_all(scratch)?;
    let parts = Parts(&[
        "Reading the heritage registers",
        "Clipping the protected areas to the coverage (osmium)",
        "Locating the registers' sites (heritage.py)",
        "Slicing them per z6 tile",
        "Uploading",
    ]);
    parts.start(0);
    let root = heritage_root(scratch, &dem, None)?;
    let b = root.join("data/build");
    let (regs, matches) = heritage_inputs(out, args, &cov, &scratch.join("registers"), &scratch.join("matches"))?;
    eprintln!("heritage-sites: {} registers meet the cover ({})", regs.len(), regs.join(", "));
    // The cover: its tiles for heritage.py, as rectangles for osmium.
    let p = phase("working out the cover");
    let tiles = cover_tiles(&cov);
    std::fs::write(b.join("cover.idx"), tiles_bytes(&tiles))?;
    let poly = scratch.join("cover.geojson");
    std::fs::write(&poly, serde_json::to_vec(&tiles_geojson(COVER_Z, &tiles))?)?;
    eprintln!("heritage-sites: {} z{COVER_Z} tiles within 20 km of the coverage ({:.0?})", tiles.len(), t0.elapsed());
    drop(p);
    // The pass's protected areas and Indigenous lands within them (whole relations: smart).
    parts.start(1);
    areas_over_cover(out, &date, &poly, scratch, &root.join("data/areas/areas.geojsonseq"))?;
    parts.start(2);
    let (reg_arg, match_arg, zoom) = (
        scratch.join("registers").to_string_lossy().into_owned(),
        matches.map(|m| m.to_string_lossy().into_owned()),
        COVER_Z.to_string(),
    );
    let mut hargs = vec![
        "../data/build",
        "--registers",
        reg_arg.as_str(),
        "--tiles",
        "../data/build/cover.idx",
        "--zoom",
        zoom.as_str(),
        "--date",
        &date,
    ];
    if let Some(m) = &match_arg {
        hargs.extend(["--matches", m.as_str()]);
    }
    heritage_script(&root, &dem, "heritage.py", &hargs)?;
    parts.start(3);
    // The z6 tiles' slices, then the whole files.
    let p = phase("slicing the sites and areas per z6 tile");
    let her = std::fs::read(b.join("heritage.json"))?;
    let sites = slice_sites(&her)?;
    // (The World Heritage components apart: the 3D buildings' heritage lists leave them out.)
    let parts_of = slice_parts(&her)?;
    drop(her);
    let areas = slice_areas(&std::fs::read_to_string(b.join("area-shapes.geojsonseq"))?)?;
    drop(p);
    let p = phase("uploading the slices");
    let (ns, na) = put_slices(out, &date, &sites, &areas)?;
    put_parts(out, &date, &parts_of)?;
    drop(p);
    parts.start(4);
    let _p = phase("uploading");
    for (stem, ext) in [
        ("heritage", "json"),
        ("heritage-areas", "json"),
        ("special", "json"),
        ("indigenous", "json"),
        ("heritage-sources", "json"),
        ("area-shapes", "geojsonseq"),
    ] {
        out.put_file(&base_logical(&date, stem), ext, &b.join(format!("{stem}.{ext}")))?;
    }
    out.save()?;
    eprintln!("heritage-sites: {} sites' and {} areas' slices ({:.0?})", ns, na, t0.elapsed());
    Ok(())
}

/// The `unit` step's global-source layers: the manifest's, or a pilot's published catalogue.
fn layers_source<'a>(
    out: &'a Out,
    pilot: &'a Option<(store::nasfs::NasRoot, store::catalogue::Catalogue)>,
    blobs: Option<&'a store::blobs::Blobs>,
) -> roads::staging::ReadFrom<'a> {
    match pilot {
        Some((r, c)) => roads::staging::ReadFrom::Catalogue(r, c),
        None => roads::staging::ReadFrom::Manifest(out, blobs),
    }
}

/// The pass the z6 tiles build from (`--pass`, else the newest complete one) and the regions'
/// coverage (`--regions`, else the NAS's recipes), with the regions' count.
fn pass_and_coverage(out: &Out, args: &[String]) -> Result<(String, buildstore::coverage::Coverage, usize)> {
    let date = match opt(args, "--pass") {
        Some(d) => d,
        None => ::inputs::osmpass::latest_pass(out.root()).context("no complete OSM pass on the NAS (--pass)")?,
    };
    let (cov, n) = regions_coverage(out, args)?;
    Ok((date, cov, n))
}

/// The canopy files the canopy step reads for box `b` (w, s, e, n, degrees): each 10° square's
/// median, p95 and cover (scenic-metrics names them by the square's top and left).
fn canopy_files(b: [f64; 4]) -> Vec<String> {
    let (lefts, tops) = (
        (b[0] / 10.0).floor() as i32..=(b[2] / 10.0).floor() as i32,
        (b[1] / 10.0).ceil() as i32..=(b[3] / 10.0).ceil() as i32,
    );
    tops.flat_map(|t| lefts.clone().map(move |l| (t * 10, l * 10))).flat_map(roads::unit::canopy_square_files).collect()
}

/// unit-snap U --out <dir> --cache <dir> [--carry]: z6 tile U's folder built as the `unit` step builds
/// it, from the build's records, writing nothing to the NAS: what it keeps goes under <dir>/shared,
/// and the folder is copied before and after
/// each of its steps' programs into <dir>/snap (roads::unit::Tools::snap) for
/// tools/check/same.py; then its base pack, as the step writes it, as <dir>/base-<U>.sect. `--cache` holds the canopy
/// files (`chm10/`), as the agent's cache does; the step programs are this binary's neighbours.
/// `--carry`: its scenic results from its last run restored first (a copy of the NAS's), as a
/// rebuild's are.
fn unit_snap(out: &Out, args: &[String]) -> Result<()> {
    use roads::unit::{build_folder, Tools};
    let u = positional(args).first().and_then(|s| TileId::parse(s)).context("unit-snap U")?;
    let dir = PathBuf::from(opt(args, "--out").context("--out <dir>")?);
    let (date, cov, _) = pass_and_coverage(out, args)?;
    let reach = roads::reach::Reaches::load(out.root(), &out.manifest, &date)
        .map_err(|e| anyhow::anyhow!("the pass's reaches: {e:?}"))?
        .context("no reaches for the pass")?;
    let index = ::bld::buildtiles::Index::load(out, &::bld::buildtiles::release_of(out.root(), &out.manifest)?)?
        .context("the roadside buildings aren't made")?;
    let shared = dir.join("shared");
    let carry = flag(args, "--carry")
        .then(|| -> Result<mapview::scache::Carry> {
            let (from, to) =
                (out.root().join("cache/scenic-units").join(u.dash()), shared.join("scenic-units").join(u.dash()));
            std::fs::remove_dir_all(&to).ok();
            std::fs::create_dir_all(&to)?;
            for e in from.read_dir().with_context(|| format!("no kept results in {}", from.display()))? {
                e.path.copy_data_to_local(&to.join(&e.name))?;
            }
            Ok(mapview::scache::Carry { dir: to })
        })
        .transpose()?;
    let bdir = dir.join(format!("{}-buildings", u.dash()));
    let n = ::bld::buildtiles::stage(out.root(), &index, u, reach.get(u), &bdir, None)?;
    eprintln!("unit-snap {}: buildings from {n} tiles", u.slash());
    let tools = Tools {
        bin: own_bin()?,
        cache: PathBuf::from(opt(args, "--cache").context("--cache <dir>")?),
        buildings: Some(bdir),
        // (The programs' folder on the NAS, as their argument: tests/nas_access.rs.)
        sources: Some(out.root().join("sources").unchecked_path()),
        shared: Some(shared),
        chm: None,
        stores_read_only: false,
        snap: Some(dir.join("snap")),
        elevation: elevation_of(out)?,
        declared: Some(::inputs::inputs::sources::read(out.root(), &out.manifest)?),
    };
    let piece = out.path(out.get(&format!("sources/osm/{date}/pieces/{}", u.dash())).context("no piece")?);
    let local = dir.join(format!("piece-{}.osm.pbf", u.dash()));
    piece.copy_data_to_local(&local)?;
    let folder = dir.join("units").join(u.dash());
    std::fs::remove_dir_all(&folder).ok();
    std::fs::remove_dir_all(dir.join("snap")).ok();
    let heritage = |b: [f64; 4], d: &Path| landmarks::heritage::unit_inputs(out, &date, b, d);
    let t = std::time::Instant::now();
    let blobs = store::blobs::Blobs::new(tools.cache.join("blobs"));
    let rep = build_folder(
        u,
        &roads::staging::Area::of(u, reach.get(u)),
        &local,
        &folder,
        &cov,
        &roads::staging::ReadFrom::Manifest(out, Some(&blobs)),
        &tools,
        &heritage,
        carry.as_ref(),
    )?;
    if rep.kept_ways > 0 && rep.owned > 0 {
        let _p = phase("making the base pack");
        let lg = Legacy::open(&folder)?;
        legacy::write_base(
            &lg,
            u,
            &owned_ways(&lg, u),
            &format!("pass:{date}"),
            &dir.join(format!("base-{}.sect", u.dash())),
        )?;
    }
    eprintln!(
        "unit-snap {}: {} of {} ways kept, {} owned, in {:.1?}; snapshots in {}",
        u.slash(),
        rep.kept_ways,
        rep.piece_ways,
        rep.owned,
        t.elapsed(),
        dir.join("snap").display()
    );
    Ok(())
}

/// The declared elevation datasets' accepted version the z6 tiles read (inputs::inputs::elevation):
/// an error before the records say the build reads them (their switch, docs/inputs.md §6.8).
fn elevation_of(out: &Out) -> Result<Option<::inputs::inputs::Accepted>> {
    use ::inputs::inputs::elevation;
    anyhow::ensure!(elevation::switched(&out.manifest), "the records don't say the build reads the declared elevation datasets yet (their switch, docs/inputs.md §6.8): an app from before it builds the units until then");
    Ok(Some(::inputs::inputs::open(out.root(), &out.manifest, elevation::UNIT)?.context(
        "the build reads the declared elevation datasets, but the records name no accepted version of them",
    )?))
}

/// The `unit` job's progress (roads::unit::TileProgress): each z6 tile under way by the stages it's
/// through, said as they finish.
static TILE_PROGRESS: std::sync::Mutex<Option<roads::unit::TileProgress>> = std::sync::Mutex::new(None);

fn tile_progress(f: impl FnOnce(&mut roads::unit::TileProgress)) {
    if let Ok(mut a) = TILE_PROGRESS.lock() {
        if let Some(a) = a.as_mut() {
            f(a);
        }
    }
}

/// Z6 tile `u`'s resumed run's identity (jobrt::resume_log::job_id, task #889): the job's
/// arguments, the accepted inputs (inputs::inputs::UNITS), and what the z6 tile reads of the
/// build's as the manifest has it: its piece, the pass's reaches, the roadside buildings' index,
/// the packs and heritage slices its box stages.
fn unit_resume_id(
    out: &Out,
    args: &[String],
    pilot: &Option<(store::nasfs::NasRoot, store::catalogue::Catalogue)>,
    blobs: &store::blobs::Blobs,
    date: &str,
    u: TileId,
    reach: &roads::reach::Reaches,
    tools: &roads::unit::Tools,
) -> String {
    let get = |l: &str| format!("{l}={}", out.get(l).unwrap_or("-"));
    let mut lines: Vec<String> = ::inputs::inputs::UNITS.iter().map(|n| get(&::inputs::inputs::logical(n))).collect();
    lines.push(args.join(" "));
    lines.push(get(&format!("sources/osm/{date}/pieces/{}", u.dash())));
    lines.push(get(&roads::reach::logical(date)));
    if tools.buildings.is_none() {
        if let Ok(r) = ::bld::buildtiles::release_of(out.root(), &out.manifest) {
            lines.push(get(&::bld::buildtiles::index_logical(&r)));
        }
    }
    let area = roads::staging::Area::of(u, reach.get(u));
    let b = area.b;
    lines.extend(layers_source(out, pilot, Some(blobs)).pack_contents(&area));
    lines.extend(landmarks::heritage::unit_contents(out, date, b));
    let parts: Vec<&str> = lines.iter().map(String::as_str).collect();
    jobrt::resume_log::job_id("unit", &pipeline::agent::build::UNIT_V.to_string(), &u.slash(), &parts)
}

fn unit_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use roads::unit::{prepare_folder, stage as unit_stage, Tools};
    let setup = phase("reading the pass, coverage, pieces and reaches");
    let (date, cov, regions) = pass_and_coverage(out, args)?;
    // Global-source layers: as this build's manifest has them now (what the z6 tile keys hash: a
    // terrain job of the same plan is published only with its catalogue, at the end), or another
    // root's published map (a pilot builds against the real one: the lead's map, coordwire::map_now).
    let pilot = match opt(args, "--layers-root").map(store::nasfs::NasRoot::from_arg) {
        Some(r) => {
            let c = coordwire::map_now(&r)?.context("no map for the global-source layers")?.catalogue()?;
            Some((r, c))
        }
        None => None,
    };
    let bin = own_bin()?;
    let tools = Tools {
        bin,
        cache: PathBuf::from(opt(args, "--cache-dir").unwrap_or_else(|| "data/cache".into())),
        buildings: opt(args, "--buildings").map(PathBuf::from),
        // (The programs' folders on the NAS, as their arguments: tests/nas_access.rs.)
        sources: Some(out.root().join("sources").unchecked_path()),
        shared: Some(out.root().join("cache").unchecked_path()),
        chm: None,
        stores_read_only: false,
        snap: None,
        elevation: elevation_of(out)?,
        declared: Some(::inputs::inputs::sources::read(out.root(), &out.manifest)?),
    };
    drop(setup);
    // The hosts that gave no answer lately, noted for this job's steps and the jobs after it on
    // this Mac (both slots: the cache is theirs), so each step doesn't wait out its retries on a
    // server that's down (buildstore::fetch::DOWN_ENV).
    if std::env::var_os(buildstore::fetch::DOWN_ENV).is_none() {
        std::env::set_var(buildstore::fetch::DOWN_ENV, std::path::absolute(tools.cache.join("fetch-down"))?);
    }
    // What z6 tiles kept in this Mac's own cache: moved to the shared one (each Mac's z6 tiles read it).
    let _p = phase("moving kept results to the shared cache");
    if let Some(shared) = &tools.shared {
        match roads::unit::move_kept_to_shared(&tools.cache, shared) {
            Ok(0) => {}
            Ok(n) => eprintln!("unit: moved {n} kept results to the shared cache ({})", shared.display()),
            Err(e) => eprintln!("unit: moving kept results to the shared cache: {e:#}"),
        }
    }
    drop(_p);
    let setup = phase("reading the pass, coverage, pieces and reaches");
    // The pass's heritage sites and designated areas (the heritage-sites step), for every z6 tile's
    // flags.
    anyhow::ensure!(
        out.get(&landmarks::heritage::base_logical(&date, "heritage-sources")).is_some(),
        "no heritage sites for the pass of {date} (the heritage-sites step)"
    );
    // The z6 tiles: as asked, else every z6 tile whose extract meets the coverage.
    let pieces: serde_json::Value = serde_json::from_slice(
        &(out.path(out.get(&format!("sources/osm/{date}/pieces")).context("the pass's pieces list")?)).read()?,
    )?;
    let mut units: Vec<TileId> = positional(args).iter().filter_map(|s| TileId::parse(s)).collect();
    // The pass's reaches: which z6 tiles the coverage builds, and the roadside buildings' tiles each
    // reads (unless a folder of them is given), from the release's (the buildings step).
    let buildings = match tools.buildings {
        Some(_) => None,
        None => Some(
            ::bld::buildtiles::Index::load(out, &::bld::buildtiles::release_of(out.root(), &out.manifest)?)?
                .context("the roadside buildings aren't made (the buildings step)")?,
        ),
    };
    let reach = roads::reach::Reaches::load(out.root(), &out.manifest, &date)
        .map_err(|e| anyhow::anyhow!("the pass's reaches: {e:?}"))?
        .context("no reaches for the pass (the reach step)")?;
    // (The spacing its ways are densified by, as the plan's keys read it: build::builds,
    // idents::ways.)
    let a = tools.elevation.as_ref().context("the declared elevation datasets' accepted version")?;
    let fine = ::inputs::dem::spacing::Fine::of_accepted(&::inputs::dem::declared::accepted(a)?);
    if units.is_empty() {
        let reach = &reach;
        for k in pieces["pieces"].as_object().context("pieces")?.keys() {
            let u = TileId::parse(k).context("unit")?;
            if pipeline::agent::build::builds(&cov, reach, u, &fine) {
                units.push(u);
            }
        }
    }
    eprintln!("unit: pass {date}, {regions} region(s), {} unit(s)", units.len());
    drop(setup);
    // A z6 tile's folders go once it's built; what an earlier job left (a z6 tile that failed) goes
    // now, but for a z6 tile's kept for its run resumed (its resume log beside them, task #889).
    for e in std::fs::read_dir(scratch.join("units")).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let t = TileId::parse(&n.splitn(4, '-').take(3).collect::<Vec<_>>().join("/"));
        if !t.is_some_and(|t| jobrt::resume_log::on() && jobrt::resume_log::path(scratch, (6, t.x, t.y)).exists()) {
            std::fs::remove_dir_all(e.path()).ok();
        }
    }
    for e in std::fs::read_dir(scratch).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("piece-") {
            std::fs::remove_file(e.path()).ok();
        }
    }
    // Its progress: z6 tile by z6 tile, each by its stages (their times on this Mac learned and kept with
    // its caches).
    *TILE_PROGRESS.lock().unwrap() =
        Some(roads::unit::TileProgress::new(units.len(), Some(tools.cache.join("unit-stages.json"))));
    roads::unit::on_stage(Some(Box::new(|stage, frac, took| tile_progress(|a| a.stage(stage, frac, took)))));
    // This Mac's copies of the packs staging reads (roads::staging), kept with the agent's caches.
    let blobs = store::blobs::Blobs::new(tools.cache.join("blobs"));
    // The next z6 tile's extract and packs, copied while this one builds (one stream: large sequential
    // reads, nothing the z6 tile building now waits on).
    let mut ahead: Option<std::thread::JoinHandle<()>> = None;
    // Other workers, through the lead's coordinator (the agent's jobs there), and the z6 tiles
    // whose tails' last steps are out with them.
    let offload = pipeline::offload::Offload::from_env(scratch);
    let mut out_now: std::collections::VecDeque<(Built, pipeline::offload::Offered)> = Default::default();
    let mut paused = false;
    // The z6 tiles set aside: a server a step reads gave no answer (roads::unit::source_down). The
    // job goes on with its other z6 tiles, and fails at its end with these left for its next run.
    let mut aside: Vec<(TileId, String)> = Vec::new();
    // The cache files held for the z6 tiles (store::cachefile): each z6 tile's let go once the z6 tile after
    // it is under way (what this z6 tile and the next's copying ahead hold stays), so room-making may
    // take them meanwhile, and a job of hundreds of z6 tiles doesn't hold them all. (What a z6 tile's
    // folders link to, its roadside buildings, its tail reads later: held with it, `Built`'s.)
    let mut held_since: Option<u64> = None;
    for (k, &u) in units.iter().enumerate() {
        if let Some(m) = held_since.replace(store::cachefile::mark()) {
            store::cachefile::release_before(m);
        }
        // A safe point before each z6 tile: with the build pausing, the z6 tiles whose last steps are out
        // are settled (below), and the job ends.
        jobrt::control::reached();
        if jobrt::control::draining() {
            paused = true;
            break;
        }
        tile_progress(|a| {
            a.on(&u.slash());
            a.say(true);
        });
        // (Its inputs' measures from here; its processes' most held from the z6 tile before's
        // measure on, or the job's start: `group`, below.)
        buildstore::costin::begin();
        // (What the caches' accessor had written as it began: its own disk, carried with it, as a
        // later z6 tile begins before its tail ends.)
        let written_at = store::cachefile::written();
        let t = std::time::Instant::now();
        if let Some(h) = ahead.take() {
            // (The z6 tile before's copying ahead of this one's extract and packs, not done yet.)
            let _p = phase("waiting for the copying ahead");
            let _o = store::waits::other();
            h.join().ok();
        }
        if let Some(&next) = units.get(k + 1) {
            let o: &Out = out;
            let area = roads::staging::Area::of(next, reach.get(next));
            let b = area.b;
            let mut packs = layers_source(o, &pilot, Some(&blobs)).pack_contents(&area);
            // (Its heritage slices too: landmarks::heritage::unit_inputs_with.)
            packs.extend(landmarks::heritage::unit_contents(o, &date, b));
            let piece = o
                .get(&format!("sources/osm/{date}/pieces/{}", next.dash()))
                .map(|c| (o.path(c), scratch.join(format!("piece-{}.osm.pbf", next.dash()))));
            // Its canopy squares' files, from the NAS's store into the cache the canopy step reads
            // (scenic-metrics: it takes what's there whole, else copies it itself).
            let squares: Vec<(PathBuf, PathBuf)> = match &tools.sources {
                Some(s) => canopy_files(b)
                    .into_iter()
                    .map(|n| (s.join("canopy").join(&n), tools.cache.join("chm10").join(&n)))
                    .collect(),
                None => Vec::new(),
            };
            // Its roadside buildings' tiles, into this Mac's copies of them.
            let tiles: Vec<(store::nasfs::NasPath, PathBuf, u64)> = match &buildings {
                Some(index) => ::bld::buildtiles::tiles_for(next, reach.get(next))
                    .into_iter()
                    .filter_map(|t| ::bld::buildtiles::tile_copy(o.root(), index, t, &tools.cache))
                    .collect(),
                None => Vec::new(),
            };
            // Its scenic results kept from its last run, copied beside its folder.
            let carry = (
                mapview::scache::Carry { dir: tools.scenic_kept(next) },
                roads::unit::ahead_carry(&scratch.join("units").join(next.dash())),
            );
            let (root, blobs) = (o.root().clone(), blobs.clone());
            ahead = Some(std::thread::spawn(move || {
                // (A phase beside the main thread's: jobrt::timings.)
                let _p = phase("copying the next z6 tile's piece and packs ahead");
                // (Under this process's own temporary name, renamed whole: another job on this Mac
                // may be copying the same file.)
                let copy = |src: store::nasfs::Loc<'_>, dst: &Path| {
                    if dst.exists() || !src.exists() {
                        return;
                    }
                    let tmp = store::whole::tmp_name(dst);
                    let whole =
                        || src.metadata().ok().map(|m| m.len()) == std::fs::metadata(&tmp).ok().map(|m| m.len());
                    if dst.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
                        && src.copy_data_to_local(&tmp).inspect(|n| jobrt::timings::count(*n, 1)).is_ok()
                        && whole()
                    {
                        std::fs::rename(&tmp, dst).ok();
                    } else {
                        std::fs::remove_file(&tmp).ok();
                    }
                };
                if let Some((src, dst)) = &piece {
                    copy(src.into(), dst);
                }
                if let Err(e) = std::fs::create_dir_all(carry.1.parent().unwrap_or(Path::new(".")))
                    .map_err(anyhow::Error::from)
                    .and_then(|_| carry.0.fetch(&carry.1))
                {
                    eprintln!("unit: its kept scenic results not copied ahead ({e:#})");
                }
                for (src, local, want) in &tiles {
                    if let Err(e) = ::bld::buildtiles::fetch_tile(src, local, *want) {
                        eprintln!("unit: {} not copied ahead ({e:#})", local.display());
                    }
                }
                for c in packs {
                    if let Err(e) = blobs.get(&root, &c) {
                        eprintln!("unit: {c} not copied ahead ({e})");
                    }
                }
                // (The squares held, as they're copied: store::cachefile, the canopy step's own
                // hold reading them again.)
                for (src, dst) in &squares {
                    if !dst.exists() && !src.exists() {
                        continue;
                    }
                    let got = store::cachefile::hold(dst, &mut |tmp| {
                        let (n, want) = (store::sys::copy_data(src, tmp)?, std::fs::metadata(src)?.len());
                        if n != want {
                            return Err(std::io::Error::other(format!("{n} of {want} bytes copied")));
                        }
                        Ok(())
                    });
                    if let Err(e) = got {
                        eprintln!("unit: {} not copied ahead ({e})", dst.display());
                    }
                }
            }));
        }
        let dir = scratch.join("units").join(u.dash());
        let bdir = scratch.join("units").join(format!("{}-buildings", u.dash()));
        let clean = || {
            std::fs::remove_dir_all(&dir).ok();
            std::fs::remove_dir_all(&bdir).ok();
        };
        let piece_logical = format!("sources/osm/{date}/pieces/{}", u.dash());
        let Some(piece) = out.get(&piece_logical).map(|n| out.path(n)) else {
            clean();
            eprintln!("unit {}: no piece (nothing there)", u.slash());
            tile_progress(|a| a.finished(&u.slash()));
            continue;
        };
        // (Under way, for the agent, agentcore::agent::memguard: once it has a piece, so one with
        // none isn't left under way, the target a failure naming none is taken for.)
        note_started_line(&agentcore::coord::cost_key("unit", &u.slash()));
        // Its pieces (task #889: roads::unit::PREPARE, tail_piece), taken while its folders are
        // as its last piece left them, what their links name held again (roads::unit::take_up);
        // else afresh.
        let dirs = [dir.as_path(), bdir.as_path()];
        let id = unit_resume_id(out, args, &pilot, &blobs, &date, u, &reach, &tools);
        let open = || jobrt::resume_log::Pieces::open(scratch, (6, u.x, u.y), "unit", &id, jobrt::resume_log::on());
        let mut pieces = open();
        let linked = roads::unit::take_up(&pieces, &dirs);
        if linked.is_some() {
            eprintln!("unit {}: resumed where its last run stopped", u.slash());
        } else {
            pieces.finish();
            clean();
            pieces = open();
        }
        let local_piece = scratch.join(format!("piece-{}.osm.pbf", u.dash()));
        // Its scenic results from its last run, kept in the shared cache (mapview::scache::Carry).
        let carry = mapview::scache::Carry { dir: tools.scenic_kept(u) };
        // Its roadside buildings: the folder given by hand, else the release's tiles near its roads.
        let mut tools = tools.clone();
        if buildings.is_some() {
            tools.buildings = Some(bdir.clone());
        }
        let prepared = pieces.folder_piece(roads::unit::PREPARE, &dirs, || {
            let s = unit_stage("copying the piece from the NAS");
            // (Copied ahead, while the z6 tile before it built, unless it's the job's first.)
            if std::fs::metadata(&local_piece).map(|m| m.len()).ok() != piece.metadata().map(|m| m.len()).ok() {
                let n = piece.copy_data_to_local(&local_piece).with_context(|| format!("copy {}", piece.display()))?;
                jobrt::timings::count(n, 1);
            }
            s.end();
            let o: &Out = out;
            // (Its heritage slices from this Mac's copies: copied ahead, or now.)
            let heritage = |b: [f64; 4], d: &Path| landmarks::heritage::unit_inputs_with(o, &date, b, d, Some(&blobs));
            if let Some(index) = &buildings {
                let s = unit_stage("staging the buildings");
                // (From this Mac's copies of the tiles: copied ahead, or now.)
                let n = ::bld::buildtiles::stage(o.root(), index, u, reach.get(u), &bdir, Some(&tools.cache))?;
                eprintln!("unit {}: buildings from {n} tiles", u.slash());
                s.end();
            }
            // (Its ways asked of the coverage, recorded in its folder for its commit: its key moves
            // only once an answer does, buildstore::asked. With no reach, it's no target: nothing
            // recorded.)
            let asked = reach
                .get(u)
                .map(|r| {
                    let geo = r.coverage_key(&cov, u, &fine);
                    buildstore::asked::Run::start_target(o, "unit", &u.slash(), &cov, geo, &|_| None)
                })
                .transpose()?;
            let plain = buildstore::coverage::Asking::new(&cov);
            let rep = prepare_folder(
                u,
                &roads::staging::Area::of(u, reach.get(u)),
                &local_piece,
                &dir,
                asked.as_ref().map_or(&plain, |a| a.asking()),
                &layers_source(o, &pilot, Some(&blobs)),
                &tools,
                &heritage,
                Some(&carry),
            )?;
            if let Some(a) = asked {
                std::fs::write(dir.join(UNIT_ASKED), a.record(Vec::new()).1.to_bytes())?;
            }
            Ok(serde_json::to_vec(&rep)?)
        });
        std::fs::remove_file(&local_piece).ok();
        let rep: roads::unit::Report = match prepared.and_then(|p| Ok(serde_json::from_slice(&p)?)) {
            Ok(rep) => rep,
            // (Paused once its preparing's kept: the job ends at its safe point below, its folders and
            // pieces kept for its run resumed.)
            Err(e) if jobrt::control::is_paused(&e) => {
                paused = true;
                break;
            }
            Err(e) => {
                set_aside(&mut aside, u, e)?;
                pieces.finish();
                clean();
                tile_progress(|a| a.finished(&u.slash()));
                continue;
            }
        };
        // Its tail: offered to another worker while this Mac prepares the next z6 tile (when one's
        // around, and fewer than such are out), else run here too. The canopy squares a worker
        // reads where they lie, and can't download one: while the NAS's store lacks one, the
        // steps through the canopy stay here (where it's downloaded).
        let mut runs = roads::unit::tail(u, tools.buildings.is_some(), tools.sources.is_some());
        if !tools.sources.as_deref().is_some_and(|s| roads::unit::canopy_stored(&dir, s)) {
            roads::unit::keep_here(&mut runs, "scoring the scenery (canopy)");
        }
        // (Resumed: the steps any worker may run that its last run already ran here are taken as
        // kept, the rest offered: roads::unit::split_kept.)
        let (here, anywhere) = roads::unit::split_kept(&runs, &pieces);
        if rep.kept_ways > 0 {
            match roads::unit::run_tail_kept(here, 0, &dir, &dirs, &tools, &mut pieces) {
                Ok(()) => {}
                Err(e) if jobrt::control::is_paused(&e) => {
                    paused = true;
                    break;
                }
                Err(e) => {
                    set_aside(&mut aside, u, e)?;
                    pieces.finish();
                    clean();
                    tile_progress(|a| a.finished(&u.slash()));
                    continue;
                }
            }
        }
        // (Its inputs' measures: the extract's bytes beside what the store's readers read, its ways
        // and vertices kept, its elevation tiles and area.)
        // (Its tail's later steps run here add theirs: `costin::measured`.)
        buildstore::costin::set("km2", buildstore::costin::tile_km2(u.z, u.x, u.y));
        let mut sizes = buildstore::costin::take();
        *sizes.entry("bytes".into()).or_default() += piece.metadata().map_or(0, |m| m.len());
        sizes.extend([
            ("ways".into(), rep.kept_ways as u64),
            ("vertices".into(), rep.kept_verts as u64),
            ("piece_ways".into(), rep.piece_ways as u64),
        ]);
        let b = Tile {
            u,
            dir: dir.clone(),
            bdir: bdir.clone(),
            rep,
            tools,
            carry,
            piece,
            t,
            // (Its window ends here, the next z6 tile's begins: what follows, its tail and its
            // saving, beside the next's work, is the next's, the last's the job's tail,
            // `note_cost_tail`.)
            group: window_end("unit"),
            disk: store::cachefile::written().saturating_sub(written_at),
            anywhere: anywhere.to_vec(),
            sizes,
            pieces,
        }
        .held(linked)?;
        let offering = phase("offering tails to other workers");
        let offered = match &offload {
            Some(o) if b.rep.kept_ways > 0 && out_now.len() < o.depth() => {
                match o.offer(u, &b.dir, b.tools.buildings.as_deref(), &b.anywhere) {
                    Ok(t) => Some(t),
                    Err(e) => {
                        eprintln!("unit {}: its last steps not offered ({e:#}); run here", u.slash());
                        None
                    }
                }
            }
            _ => None,
        };
        drop(offering);
        match offered {
            Some(task) => out_now.push_back((b, task)),
            None => {
                let mut b = b;
                if b.rep.kept_ways > 0 {
                    let at = here.len();
                    let (r, taken) = buildstore::costin::measured(|| {
                        let b = &mut b.tile;
                        let dirs = [b.dir.as_path(), b.bdir.as_path()];
                        roads::unit::run_tail_kept(&b.anywhere, at, &b.dir, &dirs, &b.tools, &mut b.pieces)
                    });
                    match r {
                        Ok(()) => {}
                        Err(e) if jobrt::control::is_paused(&e) => {
                            paused = true;
                            break;
                        }
                        Err(e) => {
                            set_aside(&mut aside, u, e)?;
                            b.tile.pieces.finish();
                            clean();
                            tile_progress(|a| a.finished(&u.slash()));
                            continue;
                        }
                    }
                    buildstore::costin::add_to(&mut b.sizes, taken);
                }
                commit_unit(out, &date, b, "here")?;
            }
        }
        // Z6 tiles whose last steps came back from other workers: committed before the next.
        settle_tails(offload.as_ref(), &mut out_now, false, &mut aside, &mut |b, how| commit_unit(out, &date, b, how))?;
    }
    // The rest: given a moment to be taken by a worker whose pace beats this Mac's (or isn't
    // measured, once an hour), and waited on while a worker holding one will be back with it
    // before this Mac's run would end; then taken back and run here where no one took them, raced
    // here where someone did.
    settle_tails(offload.as_ref(), &mut out_now, true, &mut aside, &mut |b, how| commit_unit(out, &date, b, how))?;
    if paused {
        if let Some(h) = ahead.take() {
            h.join().ok();
        }
        jobrt::control::stop_paused("unit");
    }
    aside_end(&aside, units.len())
}

/// The folder of this program's app, its links followed: the agent starts jobs by `app/current`,
/// which an app installed while a job runs points at the newer one, and a step's program of another
/// version reads what this one didn't write (a z6 tile's `sources.json`, before task #145's app). The
/// job's app folder is kept while it runs (agent::Status::job_apps).
fn own_bin() -> Result<PathBuf> {
    app_folder(&std::env::current_exe()?)
}

/// Program `exe`'s folder, its links followed (`own_bin`).
fn app_folder(exe: &Path) -> Result<PathBuf> {
    let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    Ok(exe.parent().context("bin")?.to_path_buf())
}

/// Sets z6 tile `u` aside when `e` is a server that gave no answer (roads::unit::source_down):
/// noted, for the job's end (`aside_end`) and its agent (`note_also`); else `e`, which ends the
/// job, named `u`'s (jobrt::control::failed_on).
fn set_aside(aside: &mut Vec<(TileId, String)>, u: TileId, e: anyhow::Error) -> Result<()> {
    if !roads::unit::source_down(&e) {
        return Err(jobrt::control::failed_on(e, "unit", &[&u.slash()]));
    }
    eprintln!("unit {}: set aside, the job goes on with its other z6 tiles: {e:#}", u.slash());
    note_also(&agentcore::coord::cost_key("unit", &u.slash()), true);
    aside.push((u, format!("{e:#}")));
    Ok(())
}

/// The job's end with z6 tiles set aside (of `of`): a failure naming them (jobrt::control::
/// failed_on), so they're built again later (the agent's retry); the z6 tiles it built are kept as
/// each was saved.
fn aside_end(aside: &[(TileId, String)], of: usize) -> Result<()> {
    let Some((_, first)) = aside.first() else { return Ok(()) };
    let names: Vec<String> = aside.iter().map(|(u, _)| u.slash()).collect();
    let e = anyhow::anyhow!(
        "{} of {of} z6 tiles set aside, a server they read giving no answer ({}); the others built. The first: {first}",
        aside.len(),
        names.join(" ")
    );
    Err(jobrt::control::failed_on(e, "unit", &names.iter().map(String::as_str).collect::<Vec<_>>()))
}

/// A z6 tile prepared (and its tail's first steps run), waiting to be finished and committed: its
/// parts, and the cache files its folders link to (its roadside buildings) held until it's
/// committed or set aside, dropped with it after its folders go. Its tail may run long after the
/// z6 tiles after it let the job's own holds go, here or with a worker reading them through the
/// links (store::cachefile::hold_links). Made only by `Tile::held`.
struct Built {
    tile: Tile,
    _linked: store::cachefile::Linked,
}

impl std::ops::Deref for Built {
    type Target = Tile;
    fn deref(&self) -> &Tile {
        &self.tile
    }
}

impl std::ops::DerefMut for Built {
    fn deref_mut(&mut self) -> &mut Tile {
        &mut self.tile
    }
}

/// A z6 tile prepared: `Built`'s parts.
struct Tile {
    u: TileId,
    dir: PathBuf,
    bdir: PathBuf,
    rep: roads::unit::Report,
    tools: roads::unit::Tools,
    carry: mapview::scache::Carry,
    piece: store::nasfs::NasPath,
    t: std::time::Instant,
    /// The most the job's processes held together while it was built here (bytes, sampled: what
    /// the agent's memory guard measures too), its measure (`SCENIC_COSTS`).
    group: u64,
    /// What the caches' accessor added to the disk while it was built here (bytes: store::cachefile::
    /// written), its disk (`SCENIC_COSTS`' `disk_mb`).
    disk: u64,
    /// Its tail's steps any worker may run.
    anywhere: Vec<roads::unit::Run>,
    /// Its inputs' measures (buildstore::costin), for its cost line.
    sizes: BTreeMap<String, u64>,
    /// Its pieces kept (roads::unit::PREPARE, tail_piece): let go once it's committed.
    pieces: jobrt::resume_log::Pieces,
}

impl Tile {
    /// It built: what its folders link to held from now on, as its last run's folders were taken
    /// up (`linked`: roads::unit::take_up), else now (staged by this run, they're the job's own
    /// holds' until the z6 tile after the next begins: no moment between).
    fn held(self, linked: Option<store::cachefile::Linked>) -> Result<Built> {
        let linked = match linked {
            Some(l) => l,
            None => store::cachefile::hold_links(&[&self.dir, &self.bdir])
                .map_err(|e| jobrt::control::failed_on(e.into(), "unit", &[&self.u.slash()]))?,
        };
        Ok(Built { tile: self, _linked: linked })
    }
}

/// Where a z6 tile's folder keeps what its ways asked of the coverage (buildstore::asked::Record),
/// from its preparing (kept with the folder for its run resumed) to its commit.
const UNIT_ASKED: &str = "coverage-asked.json.zst";

/// A tail's time on the lead until it has timed its stages (seconds).
const TAIL_GUESS_S: f64 = 120.0;

/// Settles the z6 tiles whose last steps are out with other workers (pipeline::offload), in order,
/// and commits them (`commit`: `commit_unit`): with `wait` false only those a worker finished or
/// failed; with it, each after the patience its steps' time here and its worker's pace allow
/// (pipeline::offload::Patience).
fn settle_tails(
    offload: Option<&pipeline::offload::Offload>,
    waiting: &mut std::collections::VecDeque<(Built, pipeline::offload::Offered)>,
    wait: bool,
    aside: &mut Vec<(TileId, String)>,
    commit: &mut dyn FnMut(Built, &str) -> Result<()>,
) -> Result<()> {
    let Some(o) = offload else { return Ok(()) };
    let mut i = 0;
    while i < waiting.len() {
        let (b, task) = &mut waiting[i];
        // (Its last steps run here, when they're taken back: its stages.)
        tile_progress(|a| a.on(&b.u.slash()));
        let (dir, tools, anywhere) = (b.dir.clone(), b.tools.clone(), b.anywhere.clone());
        // (What its steps read when run here is added to its sizes: `costin::measured`. A tail a
        // worker settled adds none.)
        let mut read = buildstore::costin::Taken::default();
        let mut here = || {
            let (r, t) = buildstore::costin::measured(|| roads::unit::run_tail(&anywhere, &dir, &tools));
            read = read.plus(t);
            r
        };
        // (This Mac's own run of its steps, as its stages have taken here: a worker is waited on
        // only while its pace says it'll be back sooner, and measured against it.)
        let mut here_s = None;
        tile_progress(|a| here_s = a.here_s(&anywhere.iter().map(|r| r.what.as_str()).collect::<Vec<_>>()));
        let patience = pipeline::offload::Patience { here_s: Some(here_s.unwrap_or(TAIL_GUESS_S)) };
        let settled = o.settle(task, &b.dir, wait, patience, &mut here);
        // (Its steps run here, a server they read giving no answer: set aside as the job's own are.)
        let settled = match settled {
            Err(e) => {
                let (b, _) = waiting.remove(i).unwrap();
                set_aside(aside, b.u, e)?;
                std::fs::remove_dir_all(&b.dir).ok();
                std::fs::remove_dir_all(&b.bdir).ok();
                tile_progress(|a| a.finished(&b.u.slash()));
                continue;
            }
            Ok(s) => s,
        };
        match settled {
            None => i += 1,
            Some(how) => {
                let (mut b, _) = waiting.remove(i).unwrap();
                buildstore::costin::add_to(&mut b.sizes, read);
                commit(b, &how.how())?;
            }
        }
    }
    Ok(())
}

/// The ways of a z6 tile folder `lg` that z6 tile `u` owns (its first vertex inside its tile), in
/// base-pack order (`Legacy::units`).
fn owned_ways(lg: &Legacy, u: TileId) -> Vec<u32> {
    let tb = tile_bounds(u.z, u.x, u.y);
    let ways = lg.ways.ways();
    let mut by = lg.units();
    by.remove(&u)
        .unwrap_or_default()
        .into_iter()
        .filter(|&i| roads::unit::owns(tb, lg.first_vertex(&ways[i as usize])))
        .collect()
}

/// A z6 tile's last part, its folder ready: the grids its packs lacked, its scenic results kept for
/// its next run, its base pack, road values, road ids and roads' English saved, its folders
/// removed, and what it cost noted. `how`: where its tail's last steps ran. (What it saves is
/// `roads::unit::saved_files`, all a member's hand-off may change: keep the two together.) Its
/// failure named its z6 tile's (jobrt::control::failed_on).
fn commit_unit(out: &mut Out, date: &str, b: Built, how: &str) -> Result<()> {
    let u = b.u;
    commit_tile(out, date, b, how).map_err(|e| jobrt::control::failed_on(e, "unit", &[&u.slash()]))
}

/// `commit_unit`'s work.
fn commit_tile(out: &mut Out, date: &str, b: Built, how: &str) -> Result<()> {
    // (What its folders link to held to its end, after they go: `_linked`.)
    let Built { tile: Tile { u, dir, bdir, rep, carry, piece, t, group, disk, mut sizes, pieces, .. }, _linked } = b;
    use roads::unit::stage as unit_stage;
    tile_progress(|a| a.on(&u.slash()));
    let clean = || {
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&bdir).ok();
        std::fs::remove_dir_all(roads::unit::ahead_carry(&dir)).ok();
    };
    // (Its outputs saved before its pieces go: a stop before then takes them up again.)
    let pieces = std::cell::Cell::new(Some(pieces));
    let let_go = || {
        if let Some(p) = pieces.take() {
            p.finish();
        }
    };
    // What its ways asked of the coverage (its folder's `UNIT_ASKED`), saved with its files. None
    // there (a folder kept from before they were recorded): its record from before goes, never
    // one of another run's questions.
    let asked = buildstore::asked::target_logical("unit", &u.slash());
    match std::fs::read(dir.join(UNIT_ASKED)) {
        Ok(b) => {
            out.put_bytes(&asked, "json.zst", &b)?;
        }
        Err(_) if out.get(&asked).is_some() => out.remove(&asked),
        Err(_) => {}
    }
    // Grids its packs lacked (new coverage), made in the folder: the z6 tile's own z6 tile's go up,
    // for later z6 tiles and packs. (The canopy step made canopy and cover for every tile.) Their
    // uploads, and its base pack's, are put off: they go on beside the rest of its last part, and
    // its save below waits for them (buildstore::out::Out::put_file_later).
    let s = unit_stage("writing missing grids");
    for var in ["class", "canopy", "cover"] {
        if rep.staged.missing.get(var).copied().unwrap_or(0) == 0 {
            continue;
        }
        let mut tiles = roads::staging::grid_tiles_in(&dir, var, u.x, u.y)?.into_iter();
        if let Some(p) =
            layers::write_pack_local(out, &format!("grid-{var}"), "u8-zstd", false, "hi", (6, u.x, u.y), &mut tiles)?
        {
            out.put_file_later(&p.logical, "pack", &p.local)?;
        }
    }
    s.end();
    // Its scenic results, for its next run. A cache: not keeping them only costs time later.
    let s = unit_stage("keeping scenic results");
    if let Err(e) = carry.save(&dir) {
        eprintln!("unit {}: its scenic results not kept: {e:#}", u.slash());
    }
    s.end();
    eprintln!("unit {}: {} of {} ways touch the coverage, {} owned; {} heritage sites, {} area polygons; its last steps run {how}", u.slash(), rep.kept_ways, rep.piece_ways, rep.owned, rep.heritage, rep.areas);
    if rep.kept_ways == 0 || rep.owned == 0 {
        // None of its ways in the coverage (any more): a base pack and road values from an
        // earlier coverage go, so the map and the map tiles stop showing them.
        let gone: Vec<String> = buildstore::out::UNIT_OUTPUTS
            .iter()
            .map(|p| format!("{p}{}", u.dash()))
            .filter(|l| out.get(l).is_some())
            .collect();
        if !gone.is_empty() {
            for l in &gone {
                out.remove(l);
            }
            eprintln!("unit {}: removed its earlier {}", u.slash(), gone.join(" and "));
        }
        // (Saved before it's noted done: its grids above too.)
        out.save()?;
        let s = unit_stage("removing its folders");
        let_go();
        clean();
        s.end();
        jobrt::control::done("unit", &u.slash());
        tile_progress(|a| a.finished(&u.slash()));
        return Ok(());
    }
    // The owned ways, in base-pack order, with the pass's road values.
    let s = unit_stage("making the base pack");
    let lg = Legacy::open(&dir)?;
    let idx = owned_ways(&lg, u);
    let base = format!("base/{}", u.dash());
    let local = out.scratch_file(&format!("{base}.sect"));
    legacy::write_base(&lg, u, &idx, &format!("pass:{date}"), &local)?;
    s.end();
    let s = unit_stage("writing the base pack");
    out.put_file_later(&base, "sect", &local)?;
    s.end();
    // (The pass's road values read from the NAS; the z6 tile's written back.)
    let s = unit_stage("making and writing road values");
    let vals = {
        let _p = jobrt::timings::sub("reading the pass's road values");
        pass_roads(out, date, u)?
    };
    let ways = lg.ways.ways();
    let verts = lg.ways.verts();
    let recs: Vec<codecs::legacy::RoadRec> = idx
        .iter()
        .map(|&i| {
            let w = &ways[i as usize];
            match vals.binary_search_by_key(&(w.id as u64), |v| v.0) {
                Ok(k) => vals[k].1,
                Err(_) => {
                    // Not chained (a ferry, a one-vertex way): its own road.
                    let vs = &verts[Legacy::range(w)];
                    let len: f64 = vs
                        .windows(2)
                        .map(|p| {
                            roadcore::dist_m(
                                p[0][0] as f64 * 1e-7,
                                p[0][1] as f64 * 1e-7,
                                p[1][0] as f64 * 1e-7,
                                p[1][1] as f64 * 1e-7,
                            )
                        })
                        .sum();
                    codecs::legacy::RoadRec { road: w.id as u64, len: len as f32, offset: 0.0, dir: 0, _pad: [0; 7] }
                }
            }
        })
        .collect();
    {
        let _p = jobrt::timings::sub("writing the unit's roads");
        put_roads(out, u, &recs)?;
        put_road_ids(out, u, &recs)?;
    }
    // The roads' own English (OSM's name:en where it isn't the name), for the server to show
    // with them.
    let en: BTreeMap<String, String> =
        std::fs::read(dir.join("name-en.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mine: BTreeMap<String, String> = idx
        .iter()
        .filter_map(|&i| en.get(&ways[i as usize].id.to_string()).map(|e| (ways[i as usize].id.to_string(), e.clone())))
        .collect();
    let logical = format!("global/roaden/{}", u.dash());
    if !mine.is_empty() {
        let _p = jobrt::timings::sub("writing the unit's roads");
        out.put_bytes(&logical, "json", &serde_json::to_vec(&mine)?)?;
    } else if out.get(&logical).is_some() {
        out.remove(&logical);
    }
    s.end();
    let s = unit_stage("saving records");
    out.save()?;
    // (Its grids' and base pack's uploads, put off: their bytes on its cost line.)
    let (wrote, creates) = out.claim_written(out.mark());
    for (k, n) in [("wrote", wrote), ("creates", creates)] {
        if n > 0 {
            *sizes.entry(k.to_string()).or_default() += n;
        }
    }
    jobrt::control::done("unit", &u.slash());
    s.end();
    tile_progress(|a| a.finished(&u.slash()));
    let s = unit_stage("removing its folders");
    drop(lg);
    let_go();
    clean();
    s.end();
    // The most memory the job's processes held together while it was built here (their footprints,
    // as the agent's memory guard measures a job: `Tile::group`), noted for the coordinator
    // (`SCENIC_COSTS`), which gives a worker only z6 tiles that fit its memory; logged against its
    // extract's size.
    let piece_mb = piece.metadata().map(|m| m.len() >> 20).unwrap_or(0);
    eprintln!(
        "unit {}: base pack of {} ways in {:.0?}; piece {piece_mb} MB, peak memory {:.1} GB",
        u.slash(),
        idx.len(),
        t.elapsed(),
        group as f64 / 1e9
    );
    if let Some(p) = std::env::var_os("SCENIC_COSTS") {
        let line = serde_json::json!({ "unit": u.slash(), "peak_mb": group >> 20, "secs": t.elapsed().as_secs(), "v": pipeline::agent::theplan::the_plan().cost_version("unit"), "disk_mb": disk >> 20, "sizes": sizes });
        note_cost_line(&p, &format!("unit {}", u.slash()), "what it cost", &line);
        COST_LINES.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

/// Drops the prune targets' entries from the manifest (agent::build's prune works): the next
/// catalogue leaves them out, and GC frees their files once no catalogue of the last 14 days lists them.
fn prune_step(out: &mut Out, args: &[String]) -> Result<()> {
    let p = phase("dropping the targets' entries");
    let gone = prune(out, &positional(args))?;
    drop(p);
    out.save()?;
    eprintln!("prune: {gone} entries dropped from the manifest");
    Ok(())
}

/// Drops the prune targets' entries from `out`'s manifest; how many there were.
fn prune(out: &mut Out, targets: &[String]) -> Result<usize> {
    let mut gone = 0;
    for t in targets {
        let (kind, at) = t.split_once(' ').with_context(|| format!("{t:?}: a prune target is \"<kind> <z/x/y>\""))?;
        let tile = TileId::parse(at).with_context(|| format!("{t:?}: not a tile"))?;
        let d = tile.dash();
        let logicals = match kind {
            "unit" => buildstore::out::UNIT_OUTPUTS
                .iter()
                .map(|p| format!("{p}{d}"))
                .chain([buildstore::asked::target_logical("unit", at)])
                .collect(),
            "pois" => vec![
                format!("work/pois/{d}"),
                format!("work/peaks/{d}"),
                buildstore::asked::target_logical("pois", at),
                buildstore::asked::target_logical("peaks", at),
            ],
            "pack" => pipeline::agent::build::pack_files(tile),
            "lo" => pipeline::agent::build::lo_files(tile),
            "bldprep" => ::bld::bld::prepared_logicals(tile.x, tile.y),
            "bldtiles" => vec![
                format!("layers/{}/hi/{d}", ::bld::bld::LAYER),
                format!("layers/{}/hi/{d}", ::bld::bld::field::LAYER),
                format!("work/bldfield-mid/{d}"),
                buildstore::asked::target_logical("bldtiles", at),
            ],
            "bldfield-lo" => vec![format!("layers/{}/lo/{d}", ::bld::bld::field::LAYER)],
            k => bail!("{t:?}: unknown prune target {k:?}"),
        };
        for l in logicals {
            if out.get(&l).is_some() {
                out.remove(&l);
                gone += 1;
            }
        }
    }
    Ok(gone)
}

/// Every z6 tile's reach (roads::reach) from its extract, as `sources/osm/<date>/reach`: each extract
/// copied here and read twice (its ways, then their nodes).
fn reach_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use roads::reach::{logical, of_piece, Reaches};
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let list = out.get(&format!("sources/osm/{date}/pieces")).context("the pass's pieces list")?.to_string();
    let p = phase("reading the pass's pieces list");
    let pieces: ::inputs::osmpass::Pieces = serde_json::from_slice(&out.path(&list).read()?)?;
    drop(p);
    std::fs::create_dir_all(scratch)?;
    let local = scratch.join("reach-piece.osm.pbf");
    let mut all = Reaches { fmt: 1, date: date.clone(), ..Default::default() };
    let only: Vec<String> = positional(args).iter().filter_map(|s| TileId::parse(s)).map(|u| u.slash()).collect();
    let todo: Vec<(&String, &String)> =
        pieces.pieces.iter().filter(|(u, _)| only.is_empty() || only.contains(u)).collect();
    let n = todo.len() as u64;
    let t0 = std::time::Instant::now();
    // (Each z6 tile's reach a piece kept, task #890: a resumed run works out only the tiles its last
    // didn't keep. Its identity: the step's version, the pass and the pieces it reads.)
    let mut kept = if only.is_empty() {
        jobrt::resume_log::Pieces::open(
            scratch,
            (0, 0, 0),
            "reach",
            &jobrt::resume_log::job_id(
                "reach",
                &roads::reach::REACH_V.to_string(),
                &date,
                &[&list, &jobrt::resume_log::names(out, todo.iter().map(|(_, l)| l.to_string()))],
            ),
            jobrt::resume_log::on(),
        )
    } else {
        jobrt::resume_log::Pieces::none()
    };
    let units: Vec<(TileId, &String)> = todo
        .iter()
        .map(|(u, l)| Ok((TileId::parse(u).with_context(|| format!("unit {u}"))?, *l)))
        .collect::<Result<_>>()?;
    let mut k = 0;
    all.units = roads::reach::each_kept(&mut kept, &units.iter().map(|u| u.0).collect::<Vec<_>>(), &mut |unit| {
        jobrt::jobs::report(k, n, "z6 tiles");
        k += 1;
        let l = units.iter().find(|u| u.0 == unit).map(|u| u.1).context("a z6 tile listed")?;
        let t = std::time::Instant::now();
        let src = out.path(out.get(l).with_context(|| format!("{l} isn't in the manifest"))?);
        let p = phase("copying pieces from the NAS");
        p.count(src.copy_data_to_local(&local).with_context(|| format!("copy {}", src.display()))?, 1);
        drop(p);
        let p = phase("working out their roads' reach");
        let r = of_piece(&local, unit).with_context(|| format!("piece {}", unit.slash()))?;
        drop(p);
        if let Some(r) = r.as_ref().filter(|_| !only.is_empty()) {
            let (owned, verts) =
                (r.long.iter().filter(|w| w.owned).count(), r.long.iter().map(|w| w.verts.len()).sum::<usize>());
            eprintln!(
                "reach {}: owned box {:?}, {} long ways ({owned} owned, {verts} vertices), extent {:?} ({:.1?}, {} MB)",
                unit.slash(),
                r.owned,
                r.long.len(),
                r.extent(unit),
                t.elapsed(),
                std::fs::metadata(&local).map(|m| m.len() >> 20).unwrap_or(0)
            );
        }
        Ok(r)
    })?;
    std::fs::remove_file(&local).ok();
    if !only.is_empty() {
        return Ok(());
    }
    let p = phase("uploading");
    out.put_bytes(&logical(&date), "json.zst", &all.encode()?)?;
    drop(p);
    out.save()?;
    kept.finish();
    eprintln!("reach: {} units with roads of {} pieces ({:.0?})", all.units.len(), n, t0.elapsed());
    Ok(())
}

/// The road → z6 tiles index from every z6 tile's road ids in the manifest (a z6 tile built before them: its
/// road values; `pipeline::agent::build::roadunits_reads`). Only the lists changed since the index
/// before are read: it names each z6 tile's list by content (section "srcs"), and a z6 tile whose list
/// it names as now keeps its pairs from it. The same index as one made from every list.
fn roadunits(out: &mut Out) -> Result<()> {
    let reads = pipeline::agent::build::roadunits_reads(&out.manifest);
    let srcs: Vec<(u64, String)> = reads.iter().map(|(u, _, c)| (u.key(), c.clone())).collect();
    // (The index before, and the lists it was made from.)
    let p = phase("reading the index before");
    let before: Option<(BTreeMap<u64, String>, Vec<u64>)> = out.get("global/roadunits").and_then(|c| {
        let r = store::sect::SectReader::open(out.path(c).open_plain().ok()?).ok()?;
        // (Made by another version of the step: read afresh.)
        let (v, s): (u32, Vec<(u64, String)>) = serde_json::from_slice(&r.read("srcs").ok()?).ok()?;
        (v == pipeline::agent::build::ROADUNITS_V).then_some(())?;
        Some((s.into_iter().collect(), r.read_pod("pairs").ok()?))
    });
    drop(p);
    let (was, flat_before) = before.unwrap_or_default();
    let kept: std::collections::BTreeSet<u64> =
        srcs.iter().filter(|(u, c)| was.get(u) == Some(c)).map(|(u, _)| *u).collect();
    let mut pairs: Vec<(u64, u64)> =
        flat_before.chunks_exact(2).map(|p| (p[0], p[1])).filter(|(_, u)| kept.contains(u)).collect();
    let fresh: Vec<&(TileId, String, String)> = reads.iter().filter(|(u, _, _)| !kept.contains(&u.key())).collect();
    let p = phase("reading the units' road ids");
    for (k, (u, l, content)) in fresh.iter().enumerate() {
        jobrt::jobs::report(k as u64, fresh.len() as u64, "units' road ids read");
        let r = store::sect::SectReader::open(out.path(content).open_plain()?)?;
        if l.starts_with(buildstore::out::ROAD_IDS) {
            let ids: Vec<u64> = r.read_pod("ids")?;
            pairs.extend(ids.iter().map(|&id| (id, u.key())));
        } else {
            let recs: Vec<codecs::legacy::RoadRec> = r.read_pod("roads")?;
            pairs.extend(road_ids(&recs).into_iter().map(|id| (id, u.key())));
        }
        p.count(0, 1);
    }
    drop(p);
    let p = phase("sorting the index");
    pairs.sort_unstable();
    pairs.dedup();
    let flat: Vec<u64> = pairs.iter().flat_map(|&(r, u)| [r, u]).collect();
    let srcs_json = serde_json::to_vec(&(pipeline::agent::build::ROADUNITS_V, &srcs))?;
    drop(p);
    let _p = phase("uploading");
    put_sect(
        out,
        "global/roadunits",
        serde_json::json!({"fmt": 1, "pairs": pairs.len()}),
        &[("pairs", b(&flat)), ("srcs", &srcs_json)],
    )?;
    eprintln!(
        "roadunits: {} roads×units over {} units ({} lists read, {} kept from the index before)",
        pairs.len(),
        reads.len(),
        fresh.len(),
        kept.len()
    );
    Ok(())
}

/// The coverage of the regions (recipes in --regions, else inputs/regions; outlines from --pass,
/// else the latest complete pass).
fn coverage_of(out: &Out, args: &[String]) -> Result<buildstore::coverage::Coverage> {
    let _p = phase("reading the regions and their outlines");
    Ok(regions_coverage(out, args)?.0)
}

/// The regions' coverage as a step reads it (inputs::inputs::regions::read), with the regions'
/// count: `--regions <dir>`, a scratch folder of region files, through the check's own code in
/// memory; else the accepted version, kept with its grids in this Mac's cache where the agent names
/// one (`SCENIC_CACHE`: accepted_coverage).
fn regions_coverage(out: &Out, args: &[String]) -> Result<(buildstore::coverage::Coverage, usize)> {
    use ::inputs::inputs::regions::read;
    if let Some(dir) = opt(args, "--regions").map(PathBuf::from) {
        return read::coverage_of_folder(out.root(), &out.manifest, &dir);
    }
    let src = read::source(out.root(), &out.manifest)?;
    let cache = std::env::var_os(buildstore::coverage::CACHE_ENV).map(PathBuf::from);
    let cov = ::inputs::inputs::regions::read::accepted_coverage(out.root(), &src, cache.as_deref())?;
    let n = cov.by_region().len();
    Ok((cov, n))
}

/// The z6 tiles named (`6/x/y`), at least one.
fn z6_tiles(args: &[String], step: &str) -> Result<Vec<TileId>> {
    let ts: Vec<TileId> = positional(args)
        .iter()
        .map(|t| {
            TileId::parse(t).filter(|u| u.z == 6 && u.x < 64 && u.y < 64).with_context(|| format!("not a z6 tile: {t}"))
        })
        .collect::<Result<_>>()?;
    anyhow::ensure!(!ts.is_empty(), "{step} <6/x/y …>");
    Ok(ts)
}

/// bld-fetch [--pass d]: the 3D buildings' sources onto the NAS (docs/buildings3d.md §2.6,
/// bld::bld::fetch): the pinned release's files and GHSL's tiles that come within 20 km of the
/// coverage (its outlines), each fetched once, checked and put in place whole; what's there
/// already skipped. Not through the manifest: the sources are read where they are
/// (`sources/overture/<release>/`, `sources/ghsl/R2023A/`), and their indexes key bldprep
/// (bld::bld::sources).
fn bld_fetch_step(out: &mut Out, args: &[String]) -> Result<()> {
    let cov = coverage_of(out, args)?;
    let sources = ::inputs::inputs::sources::read(out.root(), &out.manifest)?;
    let asked = buildstore::asked::Run::start(out, "bld-fetch", &cov, &buildstore::asked::no_questions)?;
    ::bld::bld::fetch::run(::bld::bld::fetch::Args { root: out.root(), sources: &sources, cov: asked.asking() })?;
    asked.put(out, Vec::new())?;
    out.save()
}

/// bldprep <T …>: the 3D buildings' normalized files of z6 tiles T (docs/buildings3d.md §3.1,
/// bld::bld::prep), from the downloaded Overture files and GHSL tiles
/// (`sources/overture/<release>/`, `sources/ghsl/R2023A/`).
fn bldprep_step(out: &mut Out, args: &[String]) -> Result<()> {
    let ts = z6_tiles(args, "bldprep")?;
    let names: Vec<String> = ts.iter().map(|t| format!("Reading the buildings of {}", t.slash())).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    for (k, &t) in ts.iter().enumerate() {
        jobrt::control::safe_point("bldprep");
        jobrt::jobs::part(k, &names);
        let c = cost_start("bldprep", &t.slash());
        let st = ::bld::bld::prep::run(out, t).map_err(|e| jobrt::control::stop_if_paused("bldprep", e))?;
        eprintln!("bldprep {}: {}", t.slash(), serde_json::to_string(&st)?);
        // (Its inputs' measures: the rows read, the buildings and parts among them.)
        buildstore::costin::set("rows", st.rows);
        buildstore::costin::set("buildings", st.buildings);
        buildstore::costin::set("parts", st.parts);
        jobrt::control::done("bldprep", &t.slash());
        note_cost("bldprep", &t.slash(), c);
    }
    Ok(())
}

/// bldtiles <T …> [--pass d] [--regions dir]: the 3D buildings' tiles of z6 tiles T (docs/buildings3d.md
/// §3.1): those touching the coverage, heights filled, as T's hi pack.
fn bldtiles_step(out: &mut Out, args: &[String]) -> Result<()> {
    let ts = z6_tiles(args, "bldtiles")?;
    let cov = coverage_of(out, args)?;
    let names: Vec<String> = ts.iter().map(|t| format!("Raising the 3D buildings of {}", t.slash())).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    // Other workers, through the lead's coordinator (the agent's jobs there): some of a tile's
    // z8 tiles offered as tasks while it builds the others.
    let offload = pipeline::offload::Offload::from_env(&out.scratch);
    // (Each tile's uploads go on beside the next tile's work: it's noted done once they've landed.)
    let mut landing = Landing::default();
    for (k, &t) in ts.iter().enumerate() {
        landing.safe_point(out, "bldtiles", || ())?;
        jobrt::jobs::part(k, &names);
        let c = cost_start("bldtiles", &t.slash());
        // (Paused at a z8 tile kept: the uploading tile landed, the run resumed there. Its buildings'
        // countries asked of the coverage, recorded with its packs: its key moves only once an
        // answer does, buildstore::asked.)
        let sum = landing
            .after(out, |out| {
                let geo = pipeline::agent::idents::shapes_geo(&cov, t);
                let asked = buildstore::asked::Run::start_target(out, "bldtiles", &t.slash(), &cov, geo, &|_| None)?;
                let sum = ::bld::bld::job::build_later(out, asked.asking(), t, offload.as_ref())?;
                asked.put(out, Vec::new())?;
                Ok(sum)
            })
            .map_err(|e| jobrt::control::stop_if_paused("bldtiles", e))?;
        // (Its inputs' measures: the buildings and parts read, drawn or not, and the rows they are
        // together, the measure its targets are offered by: agentcore::needs::OFFERED_BY.)
        buildstore::costin::set("buildings", sum.buildings + sum.outside);
        buildstore::costin::set("parts", sum.parts);
        buildstore::costin::set("rows", sum.buildings + sum.outside + sum.parts);
        let said = format!("bldtiles {}: {}", t.slash(), serde_json::to_string(&sum)?);
        landing.then(out, "bldtiles", &t.slash(), said, c)?;
    }
    landing.land(out)
}

/// lake-depth <6/x/y …> [--regions dir]: the lakes' estimated depth of z6 tiles
/// (terrain::depth::lakes): each source the step makes, its grids of the tile in one pack
/// (`work/lake-depth/<id>/6-x-y`); a source with no lake there, or a tile no target any more, has
/// its pack dropped.
fn lake_depth_step(out: &mut Out, args: &[String]) -> Result<()> {
    use terrain::depth::lakes::{self as lk, Method};
    const STEP: &str = "lake-depth";
    let ts = z6_tiles(args, STEP)?;
    let cov = coverage_of(out, args)?;
    let p = phase("reading the depth sources' declarations");
    let sources = terrain::depth::grids::declared_alone(out.root(), &out.manifest)?;
    drop(p);
    let targets: std::collections::BTreeSet<(u32, u32)> =
        pipeline::agent::build::lake_tiles(&cov, &sources).into_iter().collect();
    let made: Vec<(&str, &Method)> = sources.iter().filter_map(|s| Some((s.id.as_str(), s.made.as_ref()?))).collect();
    let water = if made.iter().any(|(_, m)| matches!(m, Method::LandSlope { .. })) {
        let _p = phase("opening the basemap's water");
        Some(terrain::terrain_pack::open_water(out)?)
    } else {
        None
    };
    let names: Vec<String> = ts.iter().map(|t| format!("Estimating the lakes' depth of {}", t.slash())).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    for (k, t) in ts.iter().enumerate() {
        jobrt::control::safe_point(STEP);
        jobrt::jobs::part(k, &names);
        let had: Vec<String> = lk::named(&out.manifest)
            .filter(|(_, u, _)| *u == (t.x, t.y))
            .map(|(id, u, _)| lk::logical(id, u))
            .collect();
        if !targets.contains(&(t.x, t.y)) {
            let asked = [buildstore::asked::target_logical(STEP, &t.slash())];
            let n = run_drop(STEP, &t.slash(), || {
                let n = terrain::layers::drop(out, &had);
                terrain::layers::drop(out, &asked);
                out.save()?;
                Ok(n)
            })?;
            eprintln!("{STEP} {}: no target; {n} packs dropped", t.slash());
            continue;
        }
        jobrt::control::on_grant(|| -> Result<()> {
            let c = cost_start(STEP, &t.slash());
            // (What it asks of the terrain, the z12 tiles its small lakes' slope reads by their
            // XXH3, recorded with its packs: its key moves only once one of those does,
            // pipeline::agent::idents::lake_terrain. Its line worked out as the plan did, from the
            // record before it; an index that can't be read fails the run, not taken for a change.)
            let hi = lk::HiPacks::new(out.root(), &out.manifest);
            let unread = std::cell::RefCell::new(None);
            let reask = |q: &str| {
                let (x, y) = lk::question_tile(q)?;
                hi.hash(x, y).map_err(|e| *unread.borrow_mut() = Some(e)).ok().map(lk::tile_answer)
            };
            let geo = pipeline::agent::idents::lake_ring_geo(&out.manifest, (t.x, t.y));
            let asked = buildstore::asked::Run::start_target(out, STEP, &t.slash(), &cov, geo, &reask)?;
            if let Some(e) = unread.take() {
                return Err(e.context("the terrain its last run read"));
            }
            let mut reads = std::collections::BTreeSet::new();
            let b = roadcore::geo::tile_box(6, t.x, t.y);
            // (HydroLAKES of the tile and a small margin, by the folder it's read from, once.)
            let mut lakes: std::collections::BTreeMap<String, Vec<(u64, lk::Rings)>> = Default::default();
            let mut gone = had;
            // (The small lakes' z10 tiles each a piece kept, task #1414: a resumed z6 tile estimates
            // only those its last run didn't keep. Its identity: the step's version, the sources'
            // pins, the water's and the terrain hi packs of the tile and its ring, as the depth's.
            // The first source by the land slope keeps them: one is declared.)
            let mut pieces = match water.as_ref() {
                Some(w) => jobrt::resume_log::Pieces::open(
                    &out.scratch,
                    (6, t.x, t.y),
                    STEP,
                    &jobrt::resume_log::job_id(
                        STEP,
                        &lk::V.to_string(),
                        &t.slash(),
                        &[
                            &sources.iter().map(|s| s.pin.as_str()).collect::<Vec<_>>().join("\n"),
                            &codecs::terrain_water::WaterSource::pin(w),
                            &jobrt::resume_log::names(
                                out,
                                lk::ring((t.x, t.y)).iter().map(|u| format!("layers/terrain/hi/6-{}-{}", u.0, u.1)),
                            ),
                        ],
                    ),
                    jobrt::resume_log::on(),
                ),
                None => jobrt::resume_log::Pieces::none(),
            };
            let mut kept = Vec::new();
            for (id, m) in &made {
                let folder = match m {
                    Method::Globathy => *id,
                    Method::LandSlope { outlines } => outlines.as_str(),
                };
                let f = lk::Folder { dir: lake_folder(out, folder) };
                if !lakes.contains_key(folder) {
                    let _p = phase("reading HydroLAKES' lakes");
                    lakes.insert(
                        folder.to_string(),
                        f.hydrolakes([b[0] - 0.05, b[1] - 0.05, b[2] + 0.05, b[3] + 0.05])?,
                    );
                }
                let hl = &lakes[folder];
                let mut counts = lk::Counts::new();
                // (Each grid encoded as it's made: a z6 tile's floats would be gigabytes.)
                let mut grids: Vec<lk::Tif> = Vec::new();
                match m {
                    Method::Globathy => {
                        let ids = hl.iter().map(|(h, _)| *h).collect();
                        let dmax = {
                            let _p = phase("reading GLOBathy's maximum depths");
                            f.dmax(&ids)?
                        };
                        let _p = phase("shaping the lakes' bowls");
                        counts.insert("lakes with a maximum depth", dmax.len() as u64);
                        let mut sink = |g: lk::Canvas| -> Result<()> {
                            grids.push(lk::Tif::of(id, &g)?);
                            Ok(())
                        };
                        lk::globathy_grids(hl, &dmax, (t.x, t.y), &mut sink)?;
                    }
                    Method::LandSlope { .. } => {
                        let _p = phase("estimating the small lakes");
                        let water = water.as_ref().context("no basemap water")?;
                        let mut keeps = std::mem::replace(&mut pieces, jobrt::resume_log::Pieces::none());
                        let mut sink = |g: lk::Tif| -> Result<()> {
                            grids.push(g);
                            Ok(())
                        };
                        lk::small_grids(
                            water,
                            hl,
                            &hi,
                            (t.x, t.y),
                            id,
                            &mut keeps,
                            &mut counts,
                            &mut reads,
                            &mut sink,
                            &|d, n| jobrt::jobs::report(d, n, "z10 tiles"),
                        )
                        .map_err(|e| jobrt::control::stop_if_paused(STEP, e))?;
                        kept.push(keeps);
                    }
                }
                let name = lk::logical(id, (t.x, t.y));
                let n = grids.len();
                if n > 0 {
                    let _p = phase("packing the grids");
                    let bytes = lk::pack(grids)?;
                    out.put_bytes(&name, "tar", &bytes)?;
                    gone.retain(|g| *g != name);
                }
                eprintln!("{STEP} {} {id}: {n} grids; {counts:?}", t.slash());
            }
            let dropped = terrain::layers::drop(out, &gone);
            let answers = hi.answers(&reads)?;
            asked.put(out, answers)?;
            out.save()?;
            kept.into_iter().for_each(jobrt::resume_log::Pieces::finish);
            eprintln!("{STEP} {}: {dropped} packs dropped", t.slash());
            jobrt::control::done(STEP, &t.slash());
            note_cost(STEP, &t.slash(), c);
            Ok(())
        })?;
    }
    Ok(())
}

/// The folder a lake-depth source's files are kept in (`sources/fetched/<id>/`: GLOBathy's and
/// HydroLAKES' zips), as the zip and shapefile readers open them, by path.
fn lake_folder(out: &Out, id: &str) -> PathBuf {
    out.root().join("sources/fetched").join(id).unchecked_path()
}

/// depth <T …> | depth-lo <Q …>: the depth and its shading of z6 tiles T (their hi packs, z9–16)
/// or the assemblies of z3 tiles Q (their lo packs, z3–8, the means of their z6 tiles' where there
/// are some), from the declared depth sources on the latest pass's water (terrain::depth::build).
fn depth_step(out: &mut Out, args: &[String], step: &str) -> Result<()> {
    let z = if step == "depth-lo" { 3 } else { 6 };
    let ts: Vec<TileId> = positional(args)
        .iter()
        .map(|t| TileId::parse(t).filter(|u| u.z == z).with_context(|| format!("not a z{z} tile: {t}")))
        .collect::<Result<_>>()?;
    anyhow::ensure!(!ts.is_empty(), "{step} <{z}/x/y …>");
    let p = phase("reading the depth sources' declarations");
    let sources = terrain::depth::grids::declared(out.root(), &out.manifest)?;
    anyhow::ensure!(!sources.is_empty(), "no depth source is declared (inputs/sources/, docs/inputs.md §6.10)");
    drop(p);
    // (The basemap and the sources' packs read from this Mac's whole copies where it has room for
    // them: buildstore::localread.)
    let local = buildstore::localread::Local::from_env(out.root()).map(std::sync::Arc::new);
    let p = phase("opening the basemap's water");
    let water = terrain::terrain_pack::open_water_with(out, local.as_deref())?;
    drop(p);
    let names: Vec<String> = ts.iter().map(|t| format!("Composing the depth of {}", t.slash())).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    for (k, &t) in ts.iter().enumerate() {
        jobrt::control::safe_point(step);
        jobrt::jobs::part(k, &names);
        let c = cost_start(step, &t.slash());
        // (Paused at a block kept in its resume log: nothing of the tile put, the run resumed there.)
        let n = if z == 3 {
            terrain::depth::build::build_lo(out, &sources, &water, local.clone(), (t.x, t.y))
        } else {
            terrain::depth::build::build_hi(out, &sources, &water, local.clone(), (t.x, t.y))
        }
        .map_err(|e| jobrt::control::stop_if_paused(step, e))?;
        eprintln!("{step} {}: {n} tiles", t.slash());
        jobrt::control::done(step, &t.slash());
        note_cost(step, &t.slash(), c);
    }
    Ok(())
}

/// treeblock-task's work: row `row`'s task folder in `dir/task` (cut from its z6 tile's coverage as
/// the z6 tile's run cuts it), `dir/task.json` (its blocks and the canopy squares the NAS's store
/// has whole there), and `dir/packs/8-x-y/` its blocks' tiles from the manifest's hi packs (zoom
/// 9–12) and its z6 tile's mid (zoom 8, the values), written as the trees program writes a block.
fn treeblock_task(out: &Out, cov: &buildstore::coverage::Coverage, row: &[(u32, u32)], dir: &Path) -> Result<()> {
    use ::trees::trees::{self, task};
    anyhow::ensure!(
        !row.is_empty()
            && row.iter().all(|b| b.1 == row[0].1 && (b.0 >> 2, b.1 >> 2) == (row[0].0 >> 2, row[0].1 >> 2)),
        "a row: blocks of one z6 tile and one row"
    );
    let piece = TileId { z: 6, x: row[0].0 >> 2, y: row[0].1 >> 2 };
    std::fs::remove_dir_all(dir).ok();
    let cj = serde_json::to_string(&::trees::treepacks::coverage_json(cov, piece))?;
    task::cut(&cj, row, &dir.join("task"))?;
    let store = out.root().join("sources/canopy");
    let whole = |top: i32, left: i32| {
        ["cover5m", "p95"]
            .iter()
            .all(|k| store.join(trees::chm_name(top, left, k)).metadata().is_ok_and(|m| m.len() > 0))
    };
    let mut squares: Vec<(i32, i32)> = row
        .iter()
        .flat_map(|&(x, y)| trees::squares_of(roadcore::geo::tile_box(trees::ZBLOCK, x, y)))
        .filter(|&(t, l)| whole(t, l))
        .collect();
    squares.sort_unstable();
    squares.dedup();
    std::fs::write(
        dir.join("task.json"),
        serde_json::to_vec(
            &serde_json::json!({ "blocks": task::blocks_arg(row), "squares": task::squares_arg(&squares), "piece": piece.slash() }),
        )?,
    )?;
    // The NAS's tiles of each block.
    let mid = out
        .get(&::trees::treepacks::mid_logical(piece.x, piece.y))
        .with_context(|| format!("{} has no mid", piece.slash()))?;
    let mid = trees::read_mid(&out.path(mid))?;
    let mut packs = Vec::new();
    for l in ::trees::treepacks::LAYERS {
        packs.push(match out.get(&format!("layers/{l}/hi/{}", piece.dash())) {
            Some(c) => {
                let f = out.path(c).open_plain()?;
                let idx = store::pack::PackIndex::read_from(&f)?;
                Some((f, idx))
            }
            None => None,
        });
    }
    for &(bx, by) in row {
        let mut tiles: Vec<trees::pyramid::Tile> = mid.z8.iter().filter(|t| (t.x, t.y) == (bx, by)).cloned().collect();
        for (layer, p) in packs.iter().enumerate() {
            let Some((f, idx)) = p else { continue };
            for e in &idx.entries {
                let (z, x, y) = e.zxy();
                if z > trees::ZBLOCK && (x >> (z - trees::ZBLOCK), y >> (z - trees::ZBLOCK)) == (bx, by) {
                    tiles.push(trees::pyramid::Tile { layer: layer as u8, z, x, y, webp: idx.read_blob(f, e)? });
                }
            }
        }
        let tops = mid.tops.get(&(bx, by)).with_context(|| format!("the mid has no values of 8/{bx}/{by}"))?;
        let d = trees::block_dir(&dir.join("packs"), (bx, by));
        std::fs::create_dir_all(&d)?;
        let mut w = trees::Writers::create(&d)?;
        for t in &tiles {
            w.add(t)?;
        }
        w.finish()?;
        std::fs::write(d.join(trees::TOPS), tops)?;
    }
    println!(
        "{}",
        serde_json::json!({ "tile": piece.slash(), "blocks": task::blocks_arg(row), "squares": task::squares_arg(&squares), "coverage_bytes": std::fs::metadata(dir.join("task/u").join(task::COVERAGE))?.len() })
    );
    Ok(())
}

/// bldtile-task <8/x/y | 6/x/y> --out dir [--pass d] [--regions dir]: a z8 tile's task folder, as a
/// `bldtiles` job cuts it for a worker (bld::bld::task::cut; for the checks: the `bldtile`
/// program then runs over it). A z6 tile: its z8 tile with the most buildings.
fn bldtile_task_step(out: &mut Out, args: &[String]) -> Result<()> {
    let u = positional(args)
        .first()
        .and_then(|s| TileId::parse(s))
        .filter(|u| u.z == 6 || u.z == 8)
        .context("bldtile-task <8/x/y | 6/x/y> --out dir")?;
    let dir = PathBuf::from(opt(args, "--out").context("--out dir")?);
    let cov = coverage_of(out, args)?;
    let t = ::bld::bld::task::tile_of(TileId {
        z: 8,
        x: if u.z == 6 { u.x << 2 } else { u.x },
        y: if u.z == 6 { u.y << 2 } else { u.y },
    });
    let files = ::bld::bld::job::work_files(out, t)?;
    let a = if u.z == 8 {
        (u.x, u.y)
    } else {
        // (The z8 tile whose blocks hold the most records.)
        let own = files[4].as_ref().context("no work file for that tile")?;
        let mut by: BTreeMap<(u32, u32), u64> = BTreeMap::new();
        for e in &own.index {
            let (_, x, y) = roadcore::archive::tile_zxy(e.key);
            *by.entry((x >> 6, y >> 6)).or_default() += e.count as u64;
        }
        by.into_iter().max_by_key(|(a, n)| (*n, std::cmp::Reverse(*a))).context("no buildings in that tile")?.0
    };
    let t0 = std::time::Instant::now();
    let sites = ::bld::bld::job::sites(out, t)?;
    let c = ::bld::bld::task::cut(&files, &cov, t, a, &sites, &dir)?;
    println!(
        "{}",
        serde_json::json!({ "tile": format!("8/{}/{}", a.0, a.1), "bytes": c.bytes, "records": c.records, "files_mb": c.files_mb(), "secs": t0.elapsed().as_secs_f64() })
    );
    Ok(())
}

/// The z6 tiles a z3 tile's whole terrain or slope run makes, by z3 pack: those near the coverage (as
/// the agent's keys list them, `buildstore::coverage::coverage_tiles`) of each z3 pack named (`3/x/y`), or with
/// none named every z6 tile near the coverage. (Z6 tiles named are extracts: `pieces_named`.)
fn terrain_targets(
    cov: &buildstore::coverage::Coverage,
    args: &[String],
) -> Result<BTreeMap<(u32, u32), Vec<(u32, u32)>>> {
    let _p = phase("working out the z3 tiles' pieces near the coverage");
    let near = buildstore::coverage::coverage_tiles(cov);
    let named: Vec<TileId> = positional(args)
        .iter()
        .map(|s| TileId::parse(s).with_context(|| format!("not a tile: {s}")))
        .collect::<Result<_>>()?;
    if named.is_empty() {
        return Ok(near);
    }
    let mut by_q: BTreeMap<(u32, u32), Vec<(u32, u32)>> = BTreeMap::new();
    for t in named {
        match t.z {
            3 => {
                let list = near
                    .get(&(t.x, t.y))
                    .with_context(|| format!("3/{}/{}: no tile of it is near the coverage", t.x, t.y))?;
                by_q.entry((t.x, t.y)).or_default().extend(list);
            }
            z => anyhow::bail!("{z}/{}/{}: a z3 tile's whole run takes z3 tiles", t.x, t.y),
        }
    }
    for list in by_q.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    Ok(by_q)
}

/// The z6 tiles named (z6 tiles: `terrain` and `slope` of z6 tiles; one not near the coverage is a
/// "none" z6 tile, whose run drops its hi pack and mid, if any); None when none is (a z3 tile's whole
/// run, of z3 tiles or of all); an error when z6 tiles are named with others. `--expect-same`'s,
/// those of them made again as they are (each near the coverage).
fn pieces_named(
    cov: &buildstore::coverage::Coverage,
    args: &[String],
) -> Result<Option<(Vec<TileId>, BTreeSet<String>)>> {
    let _p = phase("working out the pieces near the coverage");
    let mut named: Vec<TileId> = positional(args)
        .iter()
        .map(|s| TileId::parse(s).with_context(|| format!("not a tile: {s}")))
        .collect::<Result<_>>()?;
    // (`--pieces-of Q,…`: every z6 tile of those z3 tiles, by hand.)
    if let Some(qs) = opt(args, "--pieces-of") {
        let near = buildstore::coverage::coverage_tiles(cov);
        for q in qs.split(',').filter(|q| !q.is_empty()) {
            let u = TileId::parse(q).filter(|u| u.z == 3).with_context(|| format!("not a z3 tile: {q}"))?;
            let ts = near.get(&(u.x, u.y)).with_context(|| format!("{q}: no tile of it is near the coverage"))?;
            named.extend(ts.iter().map(|&(x, y)| TileId { z: 6, x, y }));
        }
    }
    let same: BTreeSet<String> = opt(args, "--expect-same")
        .map(|v| v.split(',').filter(|t| !t.is_empty()).map(String::from).collect())
        .unwrap_or_default();
    if named.is_empty() || named.iter().all(|u| u.z != 6) {
        anyhow::ensure!(same.is_empty(), "--expect-same is for pieces (z6 tiles)");
        return Ok(None);
    }
    anyhow::ensure!(named.iter().all(|u| u.z == 6), "z6 tiles (pieces) or z3 tiles (z3 tiles' whole runs), not both");
    let near = buildstore::coverage::coverage_tiles(cov);
    for u in &named {
        if near.get(&(u.x >> 3, u.y >> 3)).is_some_and(|ts| ts.contains(&(u.x, u.y))) {
            continue;
        }
        anyhow::ensure!(
            !same.contains(&u.slash()),
            "{}: not near the coverage, so it can't be made as it is",
            u.slash()
        );
    }
    let slashes: BTreeSet<String> = named.iter().map(TileId::slash).collect();
    anyhow::ensure!(
        same.is_subset(&slashes),
        "--expect-same names z6 tiles not given: {:?}",
        same.difference(&slashes).collect::<Vec<_>>()
    );
    Ok(Some((named, same)))
}

/// The z3 tiles named (assemblies: `terrain-lo`, `slope-lo`), each with its z6 tiles (its z6 tiles
/// near the coverage, in column then row order; none for a "none" assembly, a z3 tile the coverage
/// has left, whose run drops its lo pack).
fn z3s_named(
    cov: &buildstore::coverage::Coverage,
    args: &[String],
    step: &str,
) -> Result<Vec<(TileId, Vec<(u32, u32)>)>> {
    let _p = phase("working out the z3 tiles' pieces near the coverage");
    let near = buildstore::coverage::coverage_tiles(cov);
    let qs: Vec<TileId> = positional(args)
        .iter()
        .map(|t| TileId::parse(t).filter(|u| u.z == 3).with_context(|| format!("not a z3 tile: {t}")))
        .collect::<Result<_>>()?;
    anyhow::ensure!(!qs.is_empty(), "{step} <3/x/y …>");
    Ok(qs.into_iter().map(|q| (q, near.get(&(q.x, q.y)).cloned().unwrap_or_default())).collect())
}

/// The "none" assemblies of `qs` (those without a z6 tile: `areas_named`) run: each z3 tile's lo pack
/// of `step`'s layer dropped; the others returned. Nothing is read for them, so a job of them alone opens
/// no sources.
fn none_assemblies(
    out: &mut Out,
    step: &str,
    qs: Vec<(TileId, Vec<(u32, u32)>)>,
) -> Result<Vec<(TileId, Vec<(u32, u32)>)>> {
    let (gone, rest): (Vec<_>, Vec<_>) = qs.into_iter().partition(|(_, ts)| ts.is_empty());
    for (q, _) in &gone {
        let n = run_drop(step, &q.slash(), || {
            if step == "terrain-lo" {
                terrain::terrain_pack::drop_lo(out, (q.x, q.y))
            } else {
                terrain::slope_pack::drop_lo(out, (q.x, q.y))
            }
        })?;
        eprintln!("{step} {}: the coverage has left it; {n} files dropped", q.slash());
    }
    Ok(rest)
}

/// terrain <6/x/y …> [--expect-same T,…]: terrain's z6 tiles (terrain::terrain_pack::build_piece:
/// each z6 tile's hi pack and mid, and its deep packs where a fine dataset is: terrain::terrain_deep),
/// then the raw tiles AWS gave packed onto the NAS.
fn terrain_pieces(
    out: &mut Out,
    args: &[String],
    cov: &buildstore::coverage::Coverage,
    ts: &[TileId],
    same: &BTreeSet<String>,
) -> Result<()> {
    // ("None" z6 tiles, z6 tiles the coverage has left, first: their hi packs and mids dropped, nothing
    // read, their cost a drop's (`run_drop`); a job of them alone opens no sources and packs nothing.)
    let (ts, gone): (Vec<TileId>, Vec<TileId>) =
        ts.iter().partition(|t| buildstore::coverage::near_coverage(cov, 6, t.x, t.y));
    for t in &gone {
        let n = run_drop("terrain-hi", &t.slash(), || terrain::terrain_pack::drop_piece(out, (t.x, t.y)))?;
        eprintln!("terrain-hi {}: the coverage has left it; {n} files dropped", t.slash());
    }
    if ts.is_empty() {
        return Ok(());
    }
    let ts = &ts[..];
    let raw_dir = PathBuf::from(
        opt(args, "--raw").unwrap_or_else(|| out.scratch.join("aws-terrarium").to_string_lossy().into_owned()),
    );
    let raw = raw_tiles(out, &raw_dir)?;
    let sets = zoom_sets(out)?;
    // (Each z6 tile's z10 tiles' deep mids, read as it begins: its z12 tiles' quarters there.)
    let deep: std::sync::Mutex<std::collections::HashSet<(u32, u32)>> = Default::default();
    let has = |x: u32, y: u32| deep.lock().unwrap().contains(&(x, y));
    let pool = base_pool(out, 6, &ts.iter().map(|t| (t.x, t.y)).collect::<Vec<_>>())?;
    with_fills(&raw, &pool, cov, &sets, &has, |tiles, src| terrain_pieces_from(out, cov, ts, same, tiles, src, &deep))?;
    pack_raw_with(out, &raw_dir, &|what: &str, done: u64, total: u64| jobrt::jobs::report(done, total, what));
    Ok(())
}

/// `terrain_pieces`' z6 tiles made from the tiles `raw` gives by the rule and the sources `src`, each
/// taking in its z10 tiles' deep mids (terrain::terrain_deep::read_mids; their z13 tiles set in
/// `deep` while it's made, which `raw` reads); a z6 tile with some offers none of its subtrees.
fn terrain_pieces_from(
    out: &mut Out,
    cov: &buildstore::coverage::Coverage,
    ts: &[TileId],
    same: &BTreeSet<String>,
    raw: &dyn terrain::terrain_pack::RawSource,
    src: &terrain::terrain_pack::Sources,
    deep: &std::sync::Mutex<std::collections::HashSet<(u32, u32)>>,
) -> Result<()> {
    let n = ts.len();
    let mut names: Vec<String> =
        ts.iter().map(|t| format!("Sampling, shading and writing {}'s terrain tiles", t.slash())).collect();
    names.push("Packing the new raw tiles onto the NAS".into());
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let say = |what: &str, done: u64, total: u64| jobrt::jobs::report(done, total, what);
    // Other workers, through the lead's coordinator: some of each z6 tile's z8 subtrees
    // (terrain::terrain_task).
    // (Each z6 tile's offered as it begins; offering ahead (`offer_ahead`), the next's then too, its
    // head start the extract under way's tiles.)
    let offload = pipeline::offload::Offload::from_env(&out.scratch);
    let takes: Vec<bool> =
        ts.iter().map(|t| !terrain::terrain_deep::mids_under(&out.manifest, (t.x, t.y)).is_empty()).collect();
    let offer_after = |t: &TileId, before: usize| {
        let k = ts.iter().position(|u| u == t).unwrap_or(0);
        terrain::terrain_task::Offers::offer_after(
            offload.as_ref().filter(|_| !takes[k]),
            (t.x, t.y),
            &terrain::terrain_pack::piece_levels(cov, src.sets, (t.x, t.y)),
            raw,
            src,
            before,
        )
    };
    let offer = |t: &TileId| offer_after(t, 0);
    let offer_ahead = terrain::terrain_task::offer_ahead();
    let mut ahead: Option<terrain::terrain_task::Offers> = None;
    // (Each z6 tile's uploads go on beside the next z6 tile's work: it's noted done once they've landed.)
    let mut landing = Landing::default();
    for (k, t) in ts.iter().enumerate() {
        landing.safe_point(out, "terrain-hi", || ())?;
        jobrt::jobs::part(k, &names);
        // (Live: its level pipeline and its offers' reads on the target's turns.)
        live_target("terrain-hi", &t.slash(), || -> Result<()> {
            let c = cost_start("terrain-hi", &t.slash());
            let offers = match ahead.take() {
                Some(o) => o,
                None => offer(t),
            };
            if offer_ahead {
                let before: usize =
                    terrain::terrain_pack::piece_levels(cov, src.sets, (t.x, t.y)).iter().map(|(_, l)| l.len()).sum();
                ahead = ts.get(k + 1).map(|n| offer_after(n, before));
            }
            let mids = terrain::terrain_deep::read_mids(out, (t.x, t.y))?;
            *deep.lock().unwrap() = mids.quads.keys().copied().collect();
            let r = landing
                .after(out, |out| {
                    terrain::terrain_pack::build_piece_later(
                        out,
                        raw,
                        (t.x, t.y),
                        cov,
                        src,
                        same.contains(&t.slash()),
                        &say,
                        offers,
                        mids,
                    )
                })
                // (Paused mid-sampling: the z6 tile before landed (`after`), its blocks kept in its resume log.)
                .map_err(|e| jobrt::control::stop_if_paused("terrain-hi", e))?;
            let said = format!("terrain-hi {} ({} of {n}): {r:?}", t.slash(), k + 1);
            landing.then(out, "terrain-hi", &t.slash(), said, c)
        })?;
    }
    landing.land(out)?;
    jobrt::control::safe_point("terrain-hi");
    jobrt::jobs::part(names.len() - 1, &names);
    Ok(())
}

/// terrain-deep <10/x/y …> [--regions dir] [--pass d] [--raw dir]: each z10 tile's band past z12
/// (terrain::terrain_deep: its tiles by the rule, each place's finest zoom sampled from the pool,
/// the coarser from them): its deep pack and its mid, which its z6 tile's terrain-hi run takes in;
/// a z10 tile with none now, or none with data (terrain::terrain_zoom::hollow: the plan offers one
/// with outputs named as a drop, pipeline::agent::build::hollow_drops), has its deep pack, mid (and
/// a retired fine pack) dropped. Then the Terrarium tiles AWS gave packed onto the NAS.
fn terrain_deep_step(out: &mut Out, args: &[String]) -> Result<()> {
    use terrain::terrain_deep as td;
    const STEP: &str = "terrain-deep";
    let ts: Vec<TileId> = positional(args)
        .iter()
        .map(|t| {
            TileId::parse(t).filter(|u| u.z == td::PACK_Z).with_context(|| format!("not a z{} tile: {t}", td::PACK_Z))
        })
        .collect::<Result<_>>()?;
    anyhow::ensure!(!ts.is_empty(), "{STEP} <{}/x/y …>", td::PACK_Z);
    let cov = coverage_of(out, args)?;
    let sets = zoom_sets(out)?;
    // (Those no target now, or with no data past z12, first: their packs dropped, nothing read,
    // each a drop (`run_drop`).)
    let (ts, gone): (Vec<TileId>, Vec<TileId>) = ts.into_iter().partition(|t| deep_made(&sets, &cov, t));
    for t in &gone {
        let n = run_drop(STEP, &t.slash(), || {
            let n = td::drop_target(out, (t.x, t.y));
            out.save()?;
            Ok(n)
        })?;
        eprintln!("{STEP} {}: no place or no data there past z12; {n} files dropped", t.slash());
    }
    if ts.is_empty() {
        return Ok(());
    }
    let raw_dir = PathBuf::from(
        opt(args, "--raw").unwrap_or_else(|| out.scratch.join("aws-terrarium").to_string_lossy().into_owned()),
    );
    let raw = raw_tiles(out, &raw_dir)?;
    let mut names: Vec<String> = ts.iter().map(|t| format!("Making {}'s terrain past z12", t.slash())).collect();
    names.push("Packing the new raw tiles onto the NAS".into());
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let pool = base_pool(out, td::PACK_Z, &ts.iter().map(|t| (t.x, t.y)).collect::<Vec<_>>())?;
    // (Each target's uploads go on beside the next target's work: it's noted done once they've landed.)
    let mut landing = Landing::default();
    with_fills(&raw, &pool, &cov, &sets, &|_, _| false, |tiles, src| -> Result<()> {
        for (k, t) in ts.iter().enumerate() {
            landing.safe_point(out, STEP, || ())?;
            jobrt::jobs::part(k, &names);
            // (Live: its work computes on the target's turns, terrain::terrain_pack's level pipeline.)
            live_target(STEP, &t.slash(), || -> Result<()> {
                let c = cost_start(STEP, &t.slash());
                let fetched = buildstore::fetch::fetched_bytes();
                let levels = td::levels(&cov, &sets, (t.x, t.y));
                // (Paused mid-sampling: the target before landed (`after`), nothing of this one put,
                // its blocks made kept in its resume log.)
                let r = landing
                    .after(out, |out| {
                        td::build_target(
                            out,
                            (t.x, t.y),
                            levels,
                            tiles,
                            src,
                            jobrt::resume_log::on(),
                            &|what, done, total| jobrt::jobs::report(done, total, what),
                        )
                    })
                    .map_err(|e| jobrt::control::stop_if_paused(STEP, e))?;
                let said = format!(
                    "{STEP} {}: {} tiles, {} MB; {} dropped; {} MB fetched",
                    t.slash(),
                    r.tiles,
                    r.bytes >> 20,
                    r.dropped,
                    (buildstore::fetch::fetched_bytes() - fetched) >> 20
                );
                landing.then(out, STEP, &t.slash(), said, c)
            })?;
        }
        Ok(())
    })?;
    landing.land(out)?;
    jobrt::control::safe_point(STEP);
    jobrt::jobs::part(names.len() - 1, &names);
    pack_raw_with(out, &raw_dir, &|what: &str, done: u64, total: u64| jobrt::jobs::report(done, total, what));
    Ok(())
}

/// Whether z10 tile `t`'s terrain-deep and slope-deep runs make it, not drop it: a target
/// (terrain::terrain_deep::is_target) with data past z12 (not terrain::terrain_zoom::hollow).
fn deep_made(sets: &[terrain::terrain_zoom::Set], cov: &buildstore::coverage::Coverage, t: &TileId) -> bool {
    terrain::terrain_deep::is_target(sets, cov, (t.x, t.y)) && !terrain::terrain_zoom::hollow(sets, t.x, t.y)
}

/// terrain-same 10/x/y: z10 tile `t`'s deep pack and mid made as its terrain-deep run makes them
/// (`terrain_deep_step`; terrain::terrain_deep::write_local), written in the scratch folder only; their content names said beside the
/// manifest's, with the time.
fn terrain_same_deep(
    out: &Out,
    raw: &terrain::terrain_pack::RawTiles,
    cov: &buildstore::coverage::Coverage,
    t: (u32, u32),
) -> Result<()> {
    use terrain::terrain_deep as td;
    let sets = zoom_sets(out)?;
    let levels = td::levels(cov, &sets, t);
    anyhow::ensure!(!levels.is_empty(), "10/{}/{} is no terrain-deep target", t.0, t.1);
    let pool = base_pool(out, td::PACK_Z, &[t])?;
    let t0 = std::time::Instant::now();
    let (made, mid) = with_fills(raw, &pool, cov, &sets, &|_, _| false, |tiles, src| {
        // (On its threads file's grant as it changes, as its terrain-deep target runs it:
        // jobrt::control::on_grant_live; without the file, as it is.)
        jobrt::control::on_grant_live(|| {
            terrain::terrain_pack::make_piece_logged(tiles, src, levels, None, &|what, done, total| {
                jobrt::jobs::report(done, total, what)
            })
        })
    })?;
    let secs = t0.elapsed().as_secs_f64();
    let n = made.len();
    let (pack, mid_path) = td::write_local(out, t, made, &mid)?;
    let ml = td::mid_logical(t.0, t.1);
    let said = serde_json::json!({
        "tile": format!("{}/{}/{}", td::PACK_Z, t.0, t.1), "tiles": n, "secs": secs,
        "fetched_bytes": buildstore::fetch::fetched_bytes(),
        "deep": pack.as_ref().map(|p| p.content_name()).transpose()?,
        "deep_manifest": out.get(&td::pack_logical(t.0, t.1)),
        "mid": store::naming::content_name(&ml, &store::naming::hash16_file(&mid_path)?, "sect"),
        "mid_manifest": out.get(&ml),
    });
    println!("{said}");
    Ok(())
}

/// terrain-water [--pass d]: the depth's water digests (`codecs::terrain_water::make_idx`) of
/// what each depth z6 tile and assembly near the coverage reads (agent::build::depth_water_reads), of
/// the latest basemap's water, under `work/water-idx/<hash16 of its pin>`: those already there for
/// the same reads kept, the others read from the basemap.
fn terrain_water_step(out: &mut Out, args: &[String]) -> Result<()> {
    let cov = coverage_of(out, args)?;
    let p = phase("opening the basemap's water");
    // (From this Mac's whole copy where it has room for one: buildstore::localread.)
    let local = buildstore::localread::Local::from_env(out.root());
    let src = terrain::terrain_pack::open_water_with(out, local.as_ref())?;
    drop(p);
    let idx = water_idx_of(out, &cov, &src, &|done, total| jobrt::jobs::report(done, total, "targets"))?;
    let p = phase("writing the digests");
    let local = out.scratch_file("terrain-water.json");
    std::fs::write(&local, serde_json::to_vec(&idx)?)?;
    let name = out.put_file(&codecs::terrain_water::idx_logical(&idx.pin), "json", &local)?;
    std::fs::remove_file(&local).ok();
    drop(p);
    out.save()?;
    eprintln!("terrain-water: {} targets' digests, {name}", idx.digests.len());
    Ok(())
}

/// The water digests the coverage's depth wants of `src` (agent::build::depth_water_reads), those
/// the manifest has for its pin kept.
fn water_idx_of(
    out: &Out,
    cov: &buildstore::coverage::Coverage,
    src: &dyn codecs::terrain_water::WaterSource,
    progress: &dyn Fn(u64, u64),
) -> Result<codecs::terrain_water::WaterIdx> {
    let pin = src.pin();
    anyhow::ensure!(
        Some(&pin) == terrain::terrain_pack::water_source_pin(&out.manifest).as_ref(),
        "the water source's pin ({pin}) isn't the one the plan names"
    );
    let p = phase("reading the last digests and the depth's declarations");
    let prior = match out.get(&codecs::terrain_water::idx_logical(&pin)) {
        Some(c) => Some(codecs::terrain_water::WaterIdx::from_bytes(&out.path(c).read()?)?),
        None => None,
    };
    let depth = terrain::depth::grids::declared(out.root(), &out.manifest)
        .context("the depth's declarations, whose targets' water this digests")?;
    let reads = pipeline::agent::build::depth_water_reads(cov, &depth);
    drop(p);
    let _p = phase("reading and digesting the targets' water");
    codecs::terrain_water::make_idx(src, prior.as_ref(), &reads, progress)
}

/// terrain-lo <3/x/y …>: terrain's assemblies (terrain::terrain_pack::build_lo: each z3 tile's lo
/// pack from its z6 tiles' mids), then the raw tiles AWS gave packed onto the NAS.
fn terrain_lo_step(out: &mut Out, args: &[String]) -> Result<()> {
    let cov = coverage_of(out, args)?;
    let qs = none_assemblies(out, "terrain-lo", z3s_named(&cov, args, "terrain-lo")?)?;
    if qs.is_empty() {
        return Ok(());
    }
    let raw_dir = PathBuf::from(
        opt(args, "--raw").unwrap_or_else(|| out.scratch.join("aws-terrarium").to_string_lossy().into_owned()),
    );
    let raw = raw_tiles(out, &raw_dir)?;
    let sets = zoom_sets(out)?;
    let mut names: Vec<String> =
        qs.iter().map(|(q, _)| format!("Assembling {}'s zoomed-out terrain", q.slash())).collect();
    names.push("Packing the new raw tiles onto the NAS".into());
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let say = |what: &str, done: u64, total: u64| jobrt::jobs::report(done, total, what);
    // (Each z3 tile's upload goes on beside the next one's work: it's noted done once it has landed.)
    let mut landing = Landing::default();
    for (k, (q, ts)) in qs.iter().enumerate() {
        landing.safe_point(out, "terrain-lo", || ())?;
        jobrt::jobs::part(k, &names);
        let c = cost_start("terrain-lo", &q.slash());
        // (Paused mid-sampling: the z3 tile before landed (`after`), nothing of this one put.)
        let r = landing
            .after(out, |out| {
                let pool = base_pool(out, 3, &[(q.x, q.y)])?;
                with_fills(&raw, &pool, &cov, &sets, &|_, _| false, |tiles, src| {
                    terrain::terrain_pack::build_lo(out, tiles, (q.x, q.y), ts, src, &say)
                })
            })
            .map_err(|e| jobrt::control::stop_if_paused("terrain-lo", e))?;
        landing.then(out, "terrain-lo", &q.slash(), format!("terrain-lo {}: {r:?}", q.slash()), c)?;
    }
    landing.land(out)?;
    jobrt::control::safe_point("terrain-lo");
    jobrt::jobs::part(names.len() - 1, &names);
    pack_raw_with(out, &raw_dir, &say);
    Ok(())
}

/// slope <6/x/y …> [--expect-same T,…]: slope's z6 tiles (terrain::slope_pack::Batch::build_hi: one
/// terrain reader for them all, the next one's terrain hi pack copied ahead); of a z6 tile the
/// coverage has left, its hi pack, deep packs and mid dropped (terrain::slope_pack::drop_piece).
fn slope_pieces(
    out: &mut Out,
    cov: &buildstore::coverage::Coverage,
    ts: &[TileId],
    same: &BTreeSet<String>,
) -> Result<()> {
    let names: Vec<String> = ts.iter().map(|t| format!("Working out {}'s slope", t.slash())).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let made: Vec<(u32, u32)> =
        ts.iter().filter(|t| buildstore::coverage::near_coverage(cov, 6, t.x, t.y)).map(|t| (t.x, t.y)).collect();
    let mut batch = terrain::slope_pack::Batch::hi(out, &made);
    // (Each z6 tile's uploads go on beside the next z6 tile's work: it's noted done once they've landed.)
    let mut landing = Landing::default();
    for (k, t) in ts.iter().enumerate() {
        landing.safe_point(out, "slope-hi", || batch.let_go())?;
        jobrt::jobs::part(k, &names);
        // (A "none" z6 tile first: nothing read, its cost a drop's, `run_drop`.)
        if !buildstore::coverage::near_coverage(cov, 6, t.x, t.y) {
            landing.land(out)?;
            let n = run_drop("slope-hi", &t.slash(), || terrain::slope_pack::drop_piece(out, (t.x, t.y)))?;
            eprintln!("slope-hi {}: the coverage has left it; {n} files dropped", t.slash());
            continue;
        }
        // (Live: its pyramid's tiles made on the target's turns, terrain::slope_pack::Pyramid.)
        live_target("slope-hi", &t.slash(), || -> Result<()> {
            let c = cost_start("slope-hi", &t.slash());
            let r = landing.after(out, |out| {
                batch.build_hi(out, (t.x, t.y), same.contains(&t.slash()), &|what, done, total| {
                    jobrt::jobs::report(done, total, what)
                })
            })?;
            landing.then(out, "slope-hi", &t.slash(), format!("slope-hi {}: {r:?}", t.slash()), c)
        })?;
    }
    landing.land(out)
}

/// A target whose uploads were put off (buildstore::out::Out::put_file_later) so they go on beside
/// the next target's work: noted done (jobrt::control::done) only once they've landed and the
/// save that names them is made (`land`), so never before its outputs are on the NAS. One at a
/// time: a target's uploads wait for the one before's (`then`). Its cost line is taken as its work
/// ends and written as it lands, with the bytes its own uploads copied (`Out::claim_written`).
#[derive(Default)]
struct Landing {
    up: Option<Uploading>,
}

/// The target uploading (`Landing`).
struct Uploading {
    step: &'static str,
    target: String,
    /// The mark after its uploads.
    mark: buildstore::out::Mark,
    /// Its line for the log, the time it began, and its cost line (`done_line`) as its work ended.
    said: String,
    began: std::time::Instant,
    cost: serde_json::Value,
}

impl Landing {
    /// The target uploading saved and noted done, once its uploads have landed (failing, the job
    /// fails on it, jobrt::control::failed_on, the target not noted done); its cost line written
    /// with its uploads' bytes.
    fn land(&mut self, out: &mut Out) -> Result<()> {
        if let Some(mut u) = self.up.take() {
            // (Its uploads waited for: what the work beside them didn't cover.)
            let p = phase("waiting for the uploads beside to land");
            out.save_upto(u.mark).map_err(|e| jobrt::control::failed_on(e, u.step, &[&u.target]))?;
            *UPLOADING.lock().unwrap_or_else(|e| e.into_inner()) = None;
            drop(p);
            let (wrote, creates) = out.claim_written(u.mark);
            if let Some(m) = u.cost.get_mut("sizes").and_then(|v| v.as_object_mut()) {
                for (k, n) in [("wrote", wrote), ("creates", creates)] {
                    let had = m.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
                    if had + n > 0 {
                        m.insert(k.into(), (had + n).into());
                    }
                }
            }
            eprintln!("{} ({:.0?} with its uploads)", u.said, u.began.elapsed());
            jobrt::control::done(u.step, &u.target);
            write_cost_line(u.step, &u.target, &u.cost);
        }
        Ok(())
    }

    /// The next target's work, `f`, beside the uploading one's uploads; when it fails, the
    /// uploading one is landed first (its outputs kept), then the failure returned, a landing that
    /// failed too noted as the uploading one's failure (`note_also`).
    fn after<T>(&mut self, out: &mut Out, f: impl FnOnce(&mut Out) -> Result<T>) -> Result<T> {
        match f(out) {
            Ok(v) => Ok(v),
            Err(e) => {
                if let Err(l) = self.land(out) {
                    // (Pausing, a failed landing is the job's failure: not hidden by the pause's exit.)
                    if jobrt::control::is_paused(&e) {
                        return Err(l);
                    }
                    eprintln!("{l:#}");
                    if let Some(f) = jobrt::control::failed_of(&l) {
                        for t in &f.targets {
                            note_also(&agentcore::coord::cost_key(&f.step, t), false);
                        }
                    }
                }
                Err(e)
            }
        }
    }

    /// `target` of `step` (begun at `began`, `cost_start`), its work done and its uploads put off
    /// just now, uploading next: its cost line taken now (its measures, before the next target's
    /// begin), its work's end noted (`note_landing`), the one before landed first (its uploads
    /// came before these, so this waits for those alone).
    fn then(
        &mut self,
        out: &mut Out,
        step: &'static str,
        target: &str,
        said: String,
        began: std::time::Instant,
    ) -> Result<()> {
        let cost = done_line(step, target, began);
        note_landing(&agentcore::coord::cost_key(step, target));
        self.land(out)?;
        self.up = Some(Uploading { step, target: target.to_string(), mark: out.mark(), said, began, cost });
        // (Its uploads' failure, wherever it surfaces, its own: `note_failed`.)
        *UPLOADING.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((out.mark().seq(), agentcore::coord::cost_key(step, target)));
        Ok(())
    }

    /// `step`'s safe point: with the build pausing, the target uploading is landed (saved and noted
    /// done) and the job stops here (read once, so a drain between can't skip the landing), after
    /// `let_go` (what the job deletes before it stops: its exit runs no destructor).
    fn safe_point(&mut self, out: &mut Out, step: &str, let_go: impl FnOnce()) -> Result<()> {
        jobrt::control::reached();
        if jobrt::control::draining() {
            let_go();
            self.land(out)?;
            jobrt::control::stop_paused(step);
        }
        Ok(())
    }
}

/// slope-lo <3/x/y …>: slope's assemblies (terrain::slope_pack::build_lo).
fn slope_lo_step(out: &mut Out, args: &[String]) -> Result<()> {
    let cov = coverage_of(out, args)?;
    let qs = none_assemblies(out, "slope-lo", z3s_named(&cov, args, "slope-lo")?)?;
    for (k, (q, ts)) in qs.iter().enumerate() {
        jobrt::control::safe_point("slope-lo");
        jobrt::jobs::report(k as u64, qs.len() as u64, "z3 tiles");
        let c = cost_start("slope-lo", &q.slash());
        // (Paused at a row of z6 tiles kept: nothing of the z3 tile put, the run resumed there.)
        let r = terrain::slope_pack::build_lo(out, (q.x, q.y), ts, &|_, _, _| {})
            .map_err(|e| jobrt::control::stop_if_paused("slope-lo", e))?;
        eprintln!("slope-lo {}: {r:?} ({:.0?})", q.slash(), c.elapsed());
        jobrt::control::done("slope-lo", &q.slash());
        note_cost("slope-lo", &q.slash(), c);
    }
    jobrt::jobs::report(qs.len() as u64, qs.len() as u64, "z3 tiles");
    Ok(())
}

fn terrain_step(out: &mut Out, args: &[String]) -> Result<()> {
    let cov = coverage_of(out, args)?;
    let (ts, same) = pieces_named(&cov, args)?.context("terrain-hi <6/x/y …>: its z6 tiles")?;
    terrain_pieces(out, args, &cov, &ts, &same)
}

fn slope_step(out: &mut Out, args: &[String]) -> Result<()> {
    let cov = coverage_of(out, args)?;
    if let Some((ts, same)) = pieces_named(&cov, args)? {
        return slope_pieces(out, &cov, &ts, &same);
    }
    // A z3 tile's whole run (by hand): its z6 tiles' deep levels where the terrain has deep packs,
    // its z6 tiles, then its assembly.
    let by_q = terrain_targets(&cov, args)?;
    eprintln!("slope-hi: {} z6 tiles in {} z3 packs", by_q.values().map(Vec::len).sum::<usize>(), by_q.len());
    for (q, list) in by_q {
        let ts: Vec<TileId> = list.iter().map(|&(x, y)| TileId { z: 6, x, y }).collect();
        let k = terrain::terrain_deep::PACK_Z - 6;
        for t in &ts {
            for x in t.x << k..(t.x + 1) << k {
                for y in t.y << k..(t.y + 1) << k {
                    if out.get(&terrain::terrain_deep::pack_logical(x, y)).is_some() {
                        let r = terrain::slope_pack::build_deep(out, (x, y), &|_, _, _| {})?;
                        eprintln!("slope-deep {}/{x}/{y}: {r:?}", terrain::terrain_deep::PACK_Z);
                    }
                }
            }
        }
        slope_pieces(out, &cov, &ts, &BTreeSet::new())?;
        let r = terrain::slope_pack::build_lo(out, q, &list, &|_, _, _| {})?;
        eprintln!("slope-lo 3/{}/{}: {r:?}", q.0, q.1);
    }
    Ok(())
}

/// slope-deep <10/x/y …> [--regions dir]: each z10 tile's part of its z6 tile's shading pyramid
/// (terrain::slope_pack::build_deep: its deep pack, z13–16, and its deep mid, which its z6 tile's
/// slope-hi run takes in), from its and its edge neighbours' terrain deep packs; a z10 tile no
/// slope-deep target now (no terrain-deep target there: terrain::terrain_deep::is_target) or with
/// no data past z12 (`deep_made`) has its deep pack and deep mid dropped (`slope_deep_batch`).
fn slope_deep_step(out: &mut Out, args: &[String]) -> Result<()> {
    use terrain::terrain_deep as td;
    let ts: Vec<TileId> = positional(args)
        .iter()
        .map(|t| {
            TileId::parse(t).filter(|u| u.z == td::PACK_Z).with_context(|| format!("not a z{} tile: {t}", td::PACK_Z))
        })
        .collect::<Result<_>>()?;
    anyhow::ensure!(!ts.is_empty(), "slope-deep <{}/x/y …>", td::PACK_Z);
    let cov = coverage_of(out, args)?;
    let p = phase("reading the declared datasets");
    let sets = zoom_sets(out)?;
    drop(p);
    let made: Vec<bool> = ts.iter().map(|t| deep_made(&sets, &cov, t)).collect();
    slope_deep_batch(out, &ts, &made)
}

/// slope-deep's z10 tiles `ts` in turn: each `made` one made (terrain::slope_pack::Batch::deep: one
/// terrain reader for them all, the next one's terrain deep pack copied ahead), its uploads going on beside
/// the next one's work and noted done once they've landed (`Landing`); the others' deep packs and
/// deep mids dropped.
fn slope_deep_batch(out: &mut Out, ts: &[TileId], made: &[bool]) -> Result<()> {
    const STEP: &str = "slope-deep";
    let names: Vec<String> = ts.iter().map(|t| format!("Working out {}'s deep slope", t.slash())).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let built: Vec<(u32, u32)> = ts.iter().zip(made).filter(|(_, &m)| m).map(|(t, _)| (t.x, t.y)).collect();
    let mut batch = terrain::slope_pack::Batch::deep(out, &built);
    let mut landing = Landing::default();
    for (k, t) in ts.iter().enumerate() {
        landing.safe_point(out, STEP, || batch.let_go())?;
        jobrt::jobs::part(k, &names);
        if !made[k] {
            landing.land(out)?;
            let n = run_drop(STEP, &t.slash(), || {
                let n = terrain::slope_pack::drop_deep(out, (t.x, t.y));
                out.save()?;
                Ok(n)
            })?;
            eprintln!("{STEP} {}: no deep level or no data there; {n} files dropped", t.slash());
            continue;
        }
        // (Live: its pyramid's tiles made on the target's turns, terrain::slope_pack::Pyramid.)
        live_target(STEP, &t.slash(), || -> Result<()> {
            let c = cost_start(STEP, &t.slash());
            let r = landing.after(out, |out| {
                batch.build_deep(out, (t.x, t.y), &|what, done, total| jobrt::jobs::report(done, total, what))
            })?;
            landing.then(out, STEP, &t.slash(), format!("{STEP} {}: {r:?}", t.slash()), c)
        })?;
    }
    landing.land(out)
}

/// rail-feeds [--pass <date>] [--feeds-index <index>]: the timetable feeds (landmarks::railfeeds)
/// from the accepted declarations of the timetable feeds (the index the agent names, else the
/// records', inputs::inputs::feeds) and the rail sources (the catalogue, the feeds checked so far,
/// the NAS's zips) with the countries the coverage is in (from the pass's outlines and the
/// catalogue declaration's `own_code`), each feed fetched once, as `sources/rail/feeds` (the rail
/// feeds) and `sources/rail/ferry-feeds`. What it checked and fetched is kept even when it fails (a
/// feed's server that doesn't answer, an upload that fails), so the next try starts from there.
fn rail_feeds_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use ::inputs::rail;
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let cov = coverage_of(out, args)?;
    let p = phase("reading the feeds' declarations");
    let decls = {
        let unit = ::inputs::inputs::feeds::UNIT;
        let index = opt(args, "--feeds-index")
            .or_else(|| out.get(&::inputs::inputs::logical(unit)).map(str::to_string))
            .context("no accepted version of the timetable feeds yet (--feeds-index <its index's content name>)")?;
        let m = std::collections::BTreeMap::from([(::inputs::inputs::logical(unit), index)]);
        let a =
            ::inputs::inputs::open(out.root(), &m, unit)?.with_context(|| format!("no accepted version of {unit}"))?;
        ::inputs::inputs::feeds::of_accepted(&a)?
    };
    drop(p);
    let catalogue = out.get(rail::CATALOGUE).map(|c| out.path(c));
    // (A catalogue without its declaration, held by the input check, would be read without its
    // corrections: the job waits for it instead.)
    anyhow::ensure!(catalogue.is_none() || decls.iter().any(|d| d["format"] == ::inputs::inputs::feeds::CATALOGUE), "the catalogue's declaration isn't in the accepted version of the timetable feeds (held?): its corrections would be missing");
    let parts = Parts(&["Finding the countries the coverage is in", "Finding and fetching the feeds", "Uploading"]);
    parts.start(0);
    let p = phase("finding the countries the coverage is in");
    let outlines_content = out.get(&format!("sources/osm/{date}/outlines")).context("the pass's outlines")?.to_string();
    let outlines = buildstore::outlines::Outlines::open(&out.path(&outlines_content))?;
    let own = ::inputs::inputs::feeds::own_code(&decls);
    let countries = rail::countries(&cov, &outlines, &own)?;
    drop(p);
    let p = phase("checking and fetching the feeds before reading");
    eprintln!("rail-feeds: the coverage is in {}", countries.join(", "));
    std::fs::create_dir_all(scratch)?;
    let checked = out.get(rail::CHECKED).map(|c| out.path(c));
    // (The declared feeds' first pins, before the NAS's zips are listed: a feed pinned isn't fetched.)
    let pinned = rail::pin_seeds(out, &decls, &scratch.join("pins"))?;
    if pinned > 0 {
        eprintln!("rail-feeds: {pinned} zips pinned from their declarations");
    }
    let zips = rail::cache_index(out, &rail::read_fetched(out)?);
    // (Its downloads stay in `found` until they're on the NAS: a run cut short keeps them. So does
    // its record of the servers that haven't answered, until the job completes.)
    let found = scratch.join("found");
    drop(p);
    parts.start(1);
    // (Its countries are asked of the whole coverage: the record before it asked again as the plan
    // asks it, when the coverage isn't the version it asked: of the outlines it names, opened again
    // unless they're this pass's, `GONE` once no longer named.)
    let asked = {
        // (A question of another form: an answer flipped; outlines that can't be opened now: the
        // run stops, as the plan's key waits.)
        let reask = |q: &str| -> buildstore::asked::Answer {
            let Some((c, _)) = rail::parse_countries_question(q) else {
                return buildstore::asked::Answer::OfAnotherForm;
            };
            if c == outlines_content {
                return rail::reask_countries(&cov, q, Some(&outlines));
            }
            if !out.manifest.values().any(|v| *v == c) {
                return rail::reask_countries(&cov, q, None);
            }
            match buildstore::outlines::Outlines::open(&out.path(&c)) {
                Ok(o) => rail::reask_countries(&cov, q, Some(&o)),
                Err(e) => {
                    eprintln!("rail-feeds: {c}: {e:#}");
                    buildstore::asked::Answer::NotNow
                }
            }
        };
        buildstore::asked::Run::start(out, "rail-feeds", &cov, &reask)?
    };
    drop(outlines);
    let ran = landmarks::railfeeds::run(landmarks::railfeeds::Args {
        declarations: &decls,
        // (railfeeds reads these by path: tests/nas_access.rs.)
        catalogue: catalogue.as_ref().map(|c| c.unchecked_path()),
        coverage: asked.asking(),
        countries: &countries,
        checked: checked.map(|c| c.unchecked_path()),
        zips: &zips,
        keys: Some(out.root().join("inputs/keys.env").unchecked_path()),
        out: found.clone(),
    });
    parts.start(2);
    let p = phase("uploading the feeds");
    if found.join("checked.json").exists() {
        out.put_file(rail::CHECKED, "json", &found.join("checked.json"))?;
        out.save()?;
    }
    // (The catalogue fetched from its declaration's URL, there being no copy: its first pin.)
    if catalogue.is_none() && found.join("catalogue.csv").exists() {
        out.put_file(rail::CATALOGUE, "csv", &found.join("catalogue.csv"))?;
        out.save()?;
    }
    if let Err(e) = ran {
        let n = rail::keep_downloads(out, &found.join("gtfs"))?;
        out.save()?;
        bail!("rail-feeds failed ({e:#}); the {n} zips it fetched are kept");
    }
    let new = rail::put_feeds(out, &found.join("feeds.json"), &found.join("gtfs"), rail::FEEDS)?
        + rail::put_feeds(out, &found.join("ferries.json"), &found.join("gtfs"), rail::FERRY_FEEDS)?;
    drop(p);
    out.save()?;
    asked.put(out, vec![(rail::countries_question(&outlines_content, &own), countries.join(","))])?;
    out.save()?;
    std::fs::remove_dir_all(&found).ok();
    eprintln!("rail-feeds: {new} zips fetched");
    Ok(())
}

/// The static timetables' accepted version a step reads (inputs::inputs::gtfs): the index the
/// agent names (`--gtfs-index`), else the records' now (by hand).
fn static_timetables(out: &Out, args: &[String]) -> Result<::inputs::inputs::Accepted> {
    let unit = ::inputs::inputs::gtfs::UNIT;
    let index = opt(args, "--gtfs-index")
        .or_else(|| out.get(&::inputs::inputs::logical(unit)).map(str::to_string))
        .context("no accepted version of the static timetables yet (--gtfs-index <its index's content name>)")?;
    let m = std::collections::BTreeMap::from([(::inputs::inputs::logical(unit), index)]);
    ::inputs::inputs::open(out.root(), &m, unit)?.with_context(|| format!("no accepted version of {unit}"))
}

/// rail [--pass <date>] [--cache dir] [--gtfs-index <index>]: trains a day on the coverage's rail
/// ways (inputs::rail), as `global/railfreq`. The stop pairs of the feeds and of the static
/// timetables' accepted zips (landmarks::gtfs::railcount, kept in the cache for the list of feeds
/// and the static files' version, which don't depend on the coverage): their timed trains, and
/// apart, the static files' count rows as given; their stops
/// beyond the coverage marked, matched by `railfreq` onto the rail ways of the pass's rail set that
/// touch the coverage: the set clipped to the tiles within 20 km of it (as the heritage jobs' cover),
/// then `extract` (8 m, as the z6 tiles), then the ways touching it. The feeds' days and trips go to
/// `work/rail/used`.
fn rail_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use ::inputs::rail;
    let t0 = std::time::Instant::now();
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let cov = coverage_of(out, args)?;
    let cache =
        PathBuf::from(opt(args, "--cache").unwrap_or_else(|| scratch.join("cache").to_string_lossy().into_owned()))
            .join("rail");
    let bin = own_bin()?;
    let feeds = out.get(rail::FEEDS).context("no rail feeds yet (the rail-feeds step)")?.to_string();
    let statics = static_timetables(out, args)?;
    let set = out.path(out.get(&::inputs::osmpass::set_name(&date, "rail")).context("the pass has no rail set")?);
    std::fs::create_dir_all(scratch)?;
    // 1. The feeds' stop pairs, once per list of feeds (and the step's version).
    let parts = Parts(&[
        "Reading the feeds' trains",
        "Adding the stops beyond the coverage",
        "Clipping the pass's rail to the coverage (osmium)",
        "Extracting its rail ways",
        "Matching the trains onto the tracks (railfreq)",
    ]);
    parts.start(0);
    let tag =
        store::naming::hash16(format!("{} {feeds} {}", pipeline::agent::build::RAIL_V, statics.version).as_bytes());
    let (raw, raw_counts) = (cache.join(format!("pairs-{tag}.bin")), cache.join(format!("pairs-{tag}.counts")));
    let raw_routes = cache.join(format!("pairs-{tag}.routes"));
    if !raw.exists() || !raw_counts.exists() || !raw_routes.exists() {
        let (pairs, used) = (scratch.join("pairs-raw.bin"), scratch.join("used.json"));
        let (counts, routes) = (scratch.join("counts-raw.bin"), scratch.join("routes.json"));
        let p = phase("listing the feeds and static files");
        let list = rail::feeds_for_counting(out, rail::FEEDS)?;
        drop(p);
        let p = phase("counting the feeds' trains");
        let feeds_list = list["feeds"].as_array().context("the rail feeds' list")?;
        let r = landmarks::gtfs::railcount::run(feeds_list, &::inputs::inputs::gtfs::zips(&statics))?;
        std::fs::write(&pairs, &r.pairs)?;
        std::fs::write(&counts, &r.counts)?;
        std::fs::write(&used, &r.used)?;
        std::fs::write(&routes, &r.routes)?;
        drop(p);
        let p = phase("keeping the pairs and uploading the feeds' use");
        // Only the current list's pairs are kept.
        std::fs::create_dir_all(&cache)?;
        for e in std::fs::read_dir(&cache)?.flatten() {
            if e.file_name().to_string_lossy().starts_with("pairs-") {
                std::fs::remove_file(e.path()).ok();
            }
        }
        // (Where it can't be moved, copied by a temporary name: a copy cut short is never taken for
        // the pairs. The count rows first: the trains' pairs there mean both are.)
        for (from, to) in [(&routes, &raw_routes), (&counts, &raw_counts), (&pairs, &raw)] {
            if std::fs::rename(from, to).is_err() {
                let tmp = to.with_extension("tmp");
                store::sys::copy_data(from, &tmp)?;
                std::fs::rename(&tmp, to)?;
                std::fs::remove_file(from).ok();
            }
        }
        out.put_file("work/rail/used", "json", &used)?;
        drop(p);
        out.save()?;
    }
    // 2. Stops beyond the coverage.
    parts.start(1);
    let p = phase("marking the stops beyond the coverage");
    let asked = buildstore::asked::Run::start(out, "rail", &cov, &buildstore::asked::no_questions)?;
    let asking = asked.asking();
    let (pairs, beyond) = rail::mark_beyond(&std::fs::read(&raw)?, asking);
    let pairs_file = scratch.join("pairs.bin");
    std::fs::write(&pairs_file, &pairs)?;
    // (The count rows apart, after the trains: railfreq reads its inputs in their order.)
    let (counted, _) = rail::mark_beyond(&std::fs::read(&raw_counts)?, asking);
    let counts_file = scratch.join("pairs-counts.bin");
    std::fs::write(&counts_file, &counted)?;
    let inputs = vec![pairs_file.clone(), counts_file];
    eprintln!("rail: {} stop pairs from the timetables' trains, {beyond} with a stop beyond the coverage, and {} from count rows ({:.0?})", pairs.len() / rail::PAIR, counted.len() / rail::PAIR, t0.elapsed());
    drop(p);
    // 3. The rail ways touching the coverage.
    parts.start(2);
    let local = scratch.join("rail-set.osm.pbf");
    let p = phase("copying the rail set here");
    p.count(set.copy_data_to_local(&local).with_context(|| format!("copy {}", set.display()))?, 1);
    drop(p);
    let p = phase("clipping the rail set to the cover (osmium)");
    let poly = scratch.join("cover.geojson");
    std::fs::write(
        &poly,
        serde_json::to_vec(&landmarks::heritage::tiles_geojson(
            landmarks::heritage::COVER_Z,
            &landmarks::heritage::cover_tiles(&cov),
        ))?,
    )?;
    let clip = scratch.join("rail-cover.osm.pbf");
    let mut c = ::inputs::osmpass::osmium();
    c.args(["extract", "--strategy", "complete_ways", "--overwrite", "-p"]).arg(&poly).arg(&local).arg("-o").arg(&clip);
    osmium_run(c, "osmium extract (the rail set over the coverage)")?;
    std::fs::remove_file(&local).ok();
    // (Its service relations, for the timetables' to-do list: roads::timetables.)
    let rels_pbf = scratch.join("rail-rels.osm.pbf");
    let mut c = ::inputs::osmpass::osmium();
    c.args(["tags-filter", "--overwrite", "-R"])
        .arg(&clip)
        .arg("r/route=train,subway,tram,light_rail,monorail,funicular")
        .arg("-o")
        .arg(&rels_pbf);
    osmium_run(c, "osmium tags-filter (the rail set's service relations)")?;
    let rels_opl = scratch.join("rail-rels.opl");
    let mut c = ::inputs::osmpass::osmium();
    c.args(["cat", "--overwrite", "-t", "relation", "-f", "opl"]).arg(&rels_pbf).arg("-o").arg(&rels_opl);
    osmium_run(c, "osmium cat (the rail set's service relations)")?;
    std::fs::remove_file(&rels_pbf).ok();
    drop(p);
    parts.start(3);
    let p = phase("extracting its ways and keeping those in the coverage (extract)");
    let dir = scratch.join("ways");
    // (Spaced as the z6 tiles' extract spaces them: inputs::dem::spacing.)
    let spacing = scratch.join(::inputs::dem::spacing::FILE);
    ::inputs::dem::spacing::Fine::of_records(out.root(), &out.manifest)?.write(&spacing)?;
    std::fs::remove_dir_all(&dir).ok();
    let st = store::spawn::status(jobrt::sys::program(&bin, "extract").arg(&dir).arg(&spacing).arg(&clip))
        .context("run extract")?;
    anyhow::ensure!(st.success(), "extract failed: {st}");
    std::fs::remove_file(&clip).ok();
    let (kept, _) = roads::unit::subset(&dir, |_, vs| asking.touches(vs))?;
    eprintln!("rail: {kept} ways touch the coverage ({:.0?})", t0.elapsed());
    drop(p);
    // 4. The trains on them.
    parts.start(4);
    let p = phase("matching the trains onto the tracks (railfreq)");
    let st =
        store::spawn::status(jobrt::sys::program(&bin, "railfreq").arg(&dir).args(&inputs)).context("run railfreq")?;
    anyhow::ensure!(st.success(), "railfreq failed: {st}");
    let ways = roadcore::Ways::open(&dir)?;
    let freq = rail::by_way_id(ways.ways(), &std::fs::read(dir.join("rail-freq.bin"))?);
    drop(p);
    // The lines and the routes matching nothing, for the timetables' to-do list and report.
    let p = phase("finding the lines served and the routes matching nothing");
    let verts = ways.verts();
    let mut len: std::collections::HashMap<u64, f64> = std::collections::HashMap::new();
    for w in ways.ways() {
        let v = &verts[w.vstart as usize..(w.vstart + w.vcount as u64) as usize];
        let e7 = roadcore::E7;
        *len.entry(w.id as u64).or_default() += v
            .windows(2)
            .map(|q| {
                roadcore::dist_m(q[0][0] as f64 * e7, q[0][1] as f64 * e7, q[1][0] as f64 * e7, q[1][1] as f64 * e7)
            })
            .sum::<f64>();
    }
    let served: std::collections::HashSet<u64> =
        freq.chunks_exact(8).map(|c| u32::from_le_bytes(c[..4].try_into().unwrap()) as u64).collect();
    let rels = roads::timetables::read_rels(std::io::BufReader::new(std::fs::File::open(&rels_opl)?))?;
    std::fs::remove_file(&rels_opl).ok();
    let lines = roads::timetables::rail_lines(&rels, &len, &served);
    let mut kept = roads::timetables::pair_keys(&pairs);
    kept.extend(roads::timetables::pair_keys(&counted));
    let missed = roads::timetables::miss_keys(&std::fs::read(dir.join("rail-miss.bin"))?);
    let routes: serde_json::Value = serde_json::from_slice(&std::fs::read(&raw_routes)?)?;
    let rel_ids = rels.iter().map(|r| r.id).collect();
    let way_ids = len.keys().copied().collect();
    let unmatched = roads::timetables::rail_unmatched(&routes, &kept, &missed, &rel_ids, &way_ids);
    eprintln!(
        "rail: {} lines in the coverage, {} timetable routes match nothing on the map",
        lines.len(),
        unmatched.len()
    );
    drop(p);
    let p = phase("uploading");
    out.put_bytes(rail::RAILFREQ, "bin", &freq)?;
    out.put_bytes(
        inputs::inputs::gtfs::RAIL_LINES,
        "json",
        &serde_json::to_vec(&serde_json::json!({"lines": lines, "unmatched": unmatched}))?,
    )?;
    drop(p);
    out.save()?;
    asked.put(out, Vec::new())?;
    out.save()?;
    drop(ways);
    std::fs::remove_dir_all(&dir).ok();
    for f in inputs.into_iter().chain([poly, scratch.join("feeds.json")]) {
        std::fs::remove_file(f).ok();
    }
    eprintln!("rail: {} rail ways with trains a day ({:.0?})", freq.len() / 8, t0.elapsed());
    Ok(())
}

/// The labels by importance, worldwide (landmarks::labels on the pass's labels set), split into the
/// labels layer's packs.
fn labels_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    let date = match opt(args, "--pass") {
        Some(d) => d,
        None => ::inputs::osmpass::latest_pass(out.root()).context("no complete OSM pass")?,
    };
    let set = out
        .get(&::inputs::osmpass::set_name(&date, "labels"))
        .context("the pass has no labels set (passes before 2026-10-02)")?
        .to_string();
    let work = scratch.join("labels");
    std::fs::create_dir_all(&work)?;
    let local = work.join("labels-set.osm.pbf");
    let parts = Parts(&["Copying the labels set", "Ranking the labels", "Cutting them into packs"]);
    parts.start(0);
    let p = phase("copying the labels set here");
    p.count(out.path(&set).copy_data_to_local(&local).with_context(|| format!("copy {set}"))?, 1);
    drop(p);
    parts.start(1);
    let tiles = work.join("labels.tiles");
    landmarks::labels::run(&local, &tiles, &work)?;
    std::fs::remove_file(&local).ok();
    parts.start(2);
    let p = phase("cutting into packs and uploading");
    let arc = roadcore::archive::Archive::open(&tiles)?;
    let lo = layers::split_archive(out, &arc, "labels", "mvt", true, 14)?;
    drop(p);
    eprintln!("labels: root {:?}, {} lo, {} hi packs", lo.root.is_some(), lo.lo.len(), lo.hi.len());
    // Packs of an earlier labels layer that this one doesn't have go from the manifest.
    let keep: std::collections::BTreeSet<String> =
        lo.root.iter().chain(lo.lo.values()).chain(lo.hi.values()).cloned().collect();
    let gone: Vec<String> = out
        .manifest
        .keys()
        .filter(|k| k.starts_with("layers/labels/") && !keep.contains(*k) && out.may_remove(k))
        .cloned()
        .collect();
    for k in gone {
        out.remove(&k);
    }
    out.save()?;
    std::fs::remove_dir_all(&work).ok();
    Ok(())
}

/// The pass's filtered planet as osmium reads it (two or three times a run): copied here first when
/// `wanted` and there's room for it and what's made from it, the owner's disk room target left free
/// (the agent tells it, room::TARGET_ENV; run by hand, none), since from the NAS over Wi-Fi a set
/// took hours, over the LAN 65 min; else streamed over SSH (the SMB mount times out on osmium's long
/// reads; its path on the NAS from the mount's: tests/nas_access.rs). With the copy's path, for the
/// caller to remove; `then` says what follows the copy in its progress.
fn filtered_planet(
    out: &Out,
    date: &str,
    scratch: &Path,
    wanted: bool,
    then: &str,
) -> Result<(::inputs::osmpass::Input, PathBuf)> {
    let nas = out.path(out.get(&format!("sources/osm/{date}/filtered")).context("the pass's filtered planet")?);
    std::fs::create_dir_all(scratch)?;
    let local = scratch.join("filtered.osm.pbf");
    let size = nas.metadata()?.len();
    let room = jobrt::room::free_past(scratch, jobrt::room::job_target())
        + std::fs::metadata(&local).map(|m| m.len()).unwrap_or(0)
        > size + (20 << 30);
    let src = if room && wanted {
        let _p = phase("copying the filtered planet here");
        // (Each 1 % copied a safe point, task #890: a resumed copy appends the rest.)
        ::inputs::osmpass::copy_resume_with(&nas, &local, &mut |d, t| {
            jobrt::jobs::report(d >> 20, t >> 20, &format!("MB of the filtered planet copied here ({then})"));
            jobrt::control::piece_saved()
        })?;
        jobrt::timings::count(std::fs::metadata(&local).map(|m| m.len()).unwrap_or(0), 1);
        ::inputs::osmpass::Input::Local(local.clone())
    } else {
        ::inputs::osmpass::Input::Nas(nas.unchecked_path())
    };
    Ok((src, local))
}

/// polar-points <n|s …> [--pass <date>]: what the polar caps draw past 85.05° (landmarks::polar;
/// docs/polar.md §10), as `global/polar/<pole>`: the pass's filtered planet cut to each pole's box
/// past `landmarks::polar::EXTRACT_LAT` in one osmium run, then over each cut the labels' rows and
/// the extract tool's candidates and ways, ranked and kept where they're past 85.05°.
fn polar_points_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use roadcore::polar::Pole;
    let date =
        opt(args, "--pass").or_else(|| ::inputs::osmpass::latest_pass(out.root())).context("no complete OSM pass")?;
    let poles: Vec<Pole> = positional(args)
        .iter()
        .map(|p| Pole::of_letter(p).with_context(|| format!("{p}: not a pole (n or s)")))
        .collect::<Result<_>>()?;
    let t = std::time::Instant::now();
    let work = WorkDir::new(scratch.join("polar-points"))?;
    let parts = Parts(&["Cutting the poles from the filtered planet", "Ranking each pole's points", "Uploading"]);
    parts.start(0);
    let (src, local) = filtered_planet(out, &date, &work.0, true, "then the poles cut")?;
    let cut = |p: Pole| work.0.join(format!("polar-{}.osm.pbf", p.letter()));
    let lat = landmarks::polar::EXTRACT_LAT;
    let boxes: Vec<(PathBuf, [f64; 4])> = poles
        .iter()
        .map(|&p| (cut(p), if p == Pole::South { [-180.0, -90.0, 180.0, -lat] } else { [-180.0, lat, 180.0, 90.0] }))
        .collect();
    ::inputs::osmpass::extract_boxes(&src, &boxes, &work.0)?;
    std::fs::remove_file(&local).ok();
    parts.start(1);
    let bin = own_bin()?;
    let mut files = Vec::new();
    for &p in &poles {
        let dir = work.0.join(format!("extract-{}", p.letter()));
        let _p = phase("finding the candidates and the roads (extract)");
        // (The roads as drawn, not densified for their elevations: a spacing past any segment.)
        let mut c = jobrt::sys::program(&bin, "extract");
        c.arg(&dir).arg("1000000").arg("--candidates").arg(cut(p));
        let o = store::spawn::output(&mut c).context("run extract")?;
        anyhow::ensure!(
            o.status.success(),
            "extract --candidates for the {} pole's cut: {}\n{}",
            p.letter(),
            o.status,
            String::from_utf8_lossy(&o.stderr).lines().rev().take(8).collect::<Vec<_>>().join("\n")
        );
        drop(_p);
        let _p = phase("ranking the points");
        let f = landmarks::polar::make(p == Pole::South, &cut(p), &dir, &work.0.join("labels"))?;
        let file = work.0.join(format!("points-{}.json", p.letter()));
        std::fs::write(&file, serde_json::to_vec(&f)?)?;
        eprintln!(
            "polar-points {}: {} features past 85.05° ({:.0?})",
            p.letter(),
            f["features"].as_array().map_or(0, Vec::len),
            t.elapsed()
        );
        files.push((p, file));
    }
    parts.start(2);
    let _p = phase("uploading");
    for (p, file) in files {
        out.put_file(&p.points_logical(), "json", &file)?;
    }
    out.save()?;
    Ok(())
}

/// A step's work folder, removed when the step ends, however it ends: what's left in it is worth
/// nothing to a later run, and it can be large.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new(p: PathBuf) -> Result<WorkDir> {
        std::fs::create_dir_all(&p)?;
        Ok(WorkDir(p))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// The lakes filled from Canada's own data (inputs::lakefill::run::all): the pass's basemap
/// surveyed for the NTS sheets whose small lakes OSM lacks, those filled from the declared lake-fill
/// source's zips (`sources/fetched/<id>/`, read in place) band by band in this Mac's scratch, the
/// fill put in the build as `work/lakefill/<date>` (one file), the other passes' removed. `--pass <date>`.
fn lakefill_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    let t = std::time::Instant::now();
    let date = match opt(args, "--pass") {
        Some(d) => d,
        None => ::inputs::osmpass::latest_pass(out.root()).context("no complete OSM pass")?,
    };
    // (Read from this Mac's whole copy when it has room for one: buildstore::localread.)
    let basemap = out.path(out.get(&format!("layers/basemap/world-{date}")).context("the pass has no basemap")?);
    let basemap = buildstore::localread::path(buildstore::localread::Local::from_env(out.root()).as_ref(), &basemap);
    let outlines = out.path(out.get(&format!("sources/osm/{date}/outlines")).context("the pass's outlines")?);
    let decl = ::inputs::inputs::sources::read(out.root(), &out.manifest)?;
    let decl = decl.role(::inputs::inputs::sources::LAKE_FILL)?;
    let source = out.root().join(::inputs::lakefill::run::source_dir(decl));
    let work = WorkDir::new(scratch.join("lakefill"))?;
    let mut names = vec!["Finding the map sheets OpenStreetMap's small lakes are missing from".to_string()];
    names.extend(
        ::inputs::lakefill::run::BANDS.iter().map(|(w, e)| format!("Filling the sheets from {}° to {}° W", -w, -e)),
    );
    names.push("Putting the bands together".into());
    names.push("Uploading".into());
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let p = phase("filling the lakes from CanVec's zips");
    // (lakefill's readers open these by path: tests/nas_access.rs.)
    let f = ::inputs::lakefill::run::all(
        &basemap.loc().unchecked_path(),
        &outlines.unchecked_path(),
        &source.unchecked_path(),
        decl,
        &work.0,
        &|k| jobrt::jobs::part(k, &names),
        &|d, n| jobrt::jobs::report(d, n, "z5 tiles surveyed"),
    )?;
    drop(p);
    jobrt::jobs::part(names.len() - 1, &names);
    let p = phase("uploading");
    let name = out.put_file_with(&::inputs::lakefill::logical(&date), "sect", &f, &|d, n| {
        jobrt::jobs::report(d, n, "bytes uploaded")
    })?;
    drop(p);
    let older: Vec<String> = out
        .manifest
        .keys()
        .filter(|l| l.starts_with(::inputs::lakefill::PREFIX) && **l != ::inputs::lakefill::logical(&date))
        .cloned()
        .collect();
    for l in older {
        out.remove(&l);
    }
    out.save()?;
    eprintln!("lakefill: {name} in {:.0} s", t.elapsed().as_secs_f64());
    Ok(())
}

/// The water layer (inputs::water): each pixel's share of sea and of inland water, z0–9, drawn
/// from the pass's basemap's z14 water, as the water layer's packs. `--basemap f`: a local archive
/// instead of the manifest's; `--only x/y,…`: those z5 tiles alone; `--archive f`: the tiles into
/// that local archive, nothing written to the NAS (a regional run, measured); `--lakefill f`: the
/// lakes filled from Canada's own data (inputs::lakefill) from that file instead of the
/// manifest's (`work/lakefill/<date>`, drawn when the manifest names one).
fn water_step(out: &mut Out, args: &[String], scratch: &Path) -> Result<()> {
    use ::inputs::water as wt;
    let t = std::time::Instant::now();
    let date = match opt(args, "--pass") {
        Some(d) => d,
        None => ::inputs::osmpass::latest_pass(out.root()).context("no complete OSM pass")?,
    };
    // (The basemap and the lakes' fill read from this Mac's whole copies when it has room for them:
    // buildstore::localread.)
    let local = buildstore::localread::Local::from_env(out.root());
    let basemap = match opt(args, "--basemap") {
        Some(f) => store::nasfs::Place::Local(PathBuf::from(f)),
        None => buildstore::localread::path(
            local.as_ref(),
            &out.path(out.get(&format!("layers/basemap/world-{date}")).context("the pass has no basemap")?),
        ),
    };
    let only: Option<Vec<(u32, u32)>> = opt(args, "--only").map(|o| {
        o.split(',')
            .filter_map(|t| {
                let (x, y) = t.split_once('/')?;
                Some((x.parse().ok()?, y.parse().ok()?))
            })
            .collect()
    });
    // (A part of the world isn't a layer: its packs would stand in for the whole one's, the rest of
    // the world and z0–4 gone.)
    anyhow::ensure!(
        only.is_none() || opt(args, "--archive").is_some(),
        "water: --only makes part of the layer: give --archive too (nothing written to the NAS)"
    );
    let parts = Parts(&["Reading the basemap's z14 directory", "Drawing the water", "Cutting it into packs"]);
    parts.start(0);
    let p = phase("reading the basemap's z14 directory");
    let pm = store::pmtiles::PmTiles::open(Box::new(
        basemap.loc().open_plain().with_context(|| format!("open {}", basemap.loc().display()))?,
    ))?;
    let z14 = wt::Z14::read(&pm)?;
    eprintln!("water: the z14 directory read in {:.0} s", t.elapsed().as_secs_f64());
    drop(p);
    parts.start(1);
    // (Its z14 tiles read from the basemap on the NAS as it draws, in parallel: one phase.)
    let p = phase("drawing the water from the basemap's z14 tiles");
    let fill = match opt(args, "--lakefill") {
        Some(f) => Some(::inputs::lakefill::Fill::open(Path::new(&f), &f)?),
        None => match out.get(&::inputs::lakefill::logical(&date)) {
            Some(c) => {
                Some(::inputs::lakefill::Fill::open(&buildstore::localread::path(local.as_ref(), &out.path(c)), c)?)
            }
            None => None,
        },
    };
    // (Each z5 tile's subtree kept as drawn, task #890: the run's identity what its key reads, the
    // water's version, the basemap and the lakes' fill; a part of the world, by hand, keeps none.)
    let pieces = std::sync::Mutex::new(match &only {
        None => jobrt::resume_log::Pieces::open(
            scratch,
            (0, 0, 0),
            "water",
            &jobrt::resume_log::job_id(
                "water",
                &wt::VERSION.to_string(),
                &date,
                &[
                    &jobrt::resume_log::names(
                        out,
                        [format!("layers/basemap/world-{date}"), ::inputs::lakefill::logical(&date)],
                    ),
                    &opt(args, "--basemap").unwrap_or_default(),
                    &opt(args, "--lakefill").unwrap_or_default(),
                ],
            ),
            jobrt::resume_log::on(),
        ),
        Some(_) => jobrt::resume_log::Pieces::none(),
    });
    let (tiles, made) =
        wt::build(&pm, &z14, fill.as_ref().map(|f| f as &dyn wt::Extra), only.as_deref(), &pieces, &|d, n| {
            jobrt::jobs::report(d, n, "z5 tiles drawn")
        })?;
    drop(z14);
    drop(p);
    eprintln!("water: {} in {:.0} s", serde_json::to_string(&made)?, t.elapsed().as_secs_f64());
    // The seas closed off from the world ocean, from the whole world's tiles (a part has no ocean
    // to tell them from), after the z14 directory is let go (two bits a pixel of z6, 256 MB).
    let enclosed = match &only {
        None => {
            let p = phase("finding the seas closed off from the world ocean");
            let e = wt::Enclosed::of(&tiles, wt::OCEAN_Z)?;
            drop(p);
            let largest = &e.bodies[..e.bodies.len().min(10)];
            eprintln!(
                "water: {} enclosed seas; the largest (z{} pixels, a pixel's x, y): {largest:?}",
                e.bodies.len(),
                e.z
            );
            Some(e)
        }
        Some(_) => None,
    };
    // (The archive in a folder of its own, removed however the step ends.)
    let work = WorkDir::new(scratch.join("water"))?;
    let local = match opt(args, "--archive") {
        Some(f) => PathBuf::from(f),
        None => work.0.join("water.tiles"),
    };
    let p = phase("writing the tiles' archive");
    let mut w = roadcore::archive::ArchiveWriter::create(&local, "{}")?;
    for (z, x, y, png) in &tiles {
        w.add(*z, *x, *y, png, png.len())?;
    }
    w.finish()?;
    drop(tiles);
    drop(p);
    if opt(args, "--archive").is_some() {
        return Ok(());
    }
    parts.start(2);
    let p = phase("cutting into packs and uploading");
    let arc = roadcore::archive::Archive::open(&local)?;
    let lo = layers::split_archive(out, &arc, wt::LAYER, "water-png", false, wt::STORED_MAXZ)?;
    drop(p);
    eprintln!("water: root {:?}, {} lo, {} hi packs", lo.root.is_some(), lo.lo.len(), lo.hi.len());
    if let Some(e) = &enclosed {
        out.put_bytes(wt::ENCLOSED, "bin", &e.to_bytes())?;
    }
    // Packs of an earlier water layer that this one doesn't have go from the manifest, and the small
    // islands and lakes' layer it replaces (`layers/smallwater/`, the dots of before).
    let keep: BTreeSet<String> = lo.root.iter().chain(lo.lo.values()).chain(lo.hi.values()).cloned().collect();
    let prefix = format!("layers/{}/", wt::LAYER);
    let gone: Vec<String> = out
        .manifest
        .keys()
        .filter(|k| {
            ((k.starts_with(&prefix) && !keep.contains(*k)) || k.starts_with("layers/smallwater/")) && out.may_remove(k)
        })
        .cloned()
        .collect();
    for k in gone {
        out.remove(&k);
    }
    out.save()?;
    pieces.into_inner().unwrap_or_else(|e| e.into_inner()).finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    /// A z6 tile's piece copied from the NAS is its input's measure once: the bytes the copy counts
    /// as it reads are the target's `bytes`, exactly (none added again by hand: they were doubled).
    #[test]
    fn a_pieces_copy_is_its_targets_bytes_once() {
        let d = tempfile::tempdir().unwrap();
        let root = store::nasfs::NasRoot::local_for_test(d.path().join("nas"));
        root.join("p.osm.pbf").parent().unwrap().create_dir_all().unwrap();
        root.join("p.osm.pbf").write(vec![3u8; 3 << 20]).unwrap();
        let n = super::copy_piece(&root.join("p.osm.pbf"), &d.path().join("p")).unwrap();
        assert_eq!(n, 3 << 20);
        assert_eq!(buildstore::costin::take()["bytes"], 3 << 20);
    }

    /// A set clipped where it lies on the NAS is counted by osmium's reads and opens
    /// (`inputs::osmpass::SMART`), exactly, and the clip is made.
    #[test]
    fn a_set_clipped_on_the_nas_is_counted_by_osmiums_reads() {
        use store::nasio::{get, own_held, Count};
        let d = tempfile::tempdir().unwrap();
        let opl = d.path().join("set.opl");
        std::fs::write(&opl, "n1 v1 x1.0 y50.0\nn2 v1 x1.1 y50.0\nw10 v1 Thighway=road Nn1,n2\n").unwrap();
        let pbf = d.path().join("set.osm.pbf");
        let st = store::spawn::status(
            ::inputs::osmpass::osmium().args(["cat", "--no-progress", "--overwrite", "-o"]).arg(&pbf).arg(&opl),
        )
        .unwrap();
        assert!(st.success());
        let poly = d.path().join("cover.geojson");
        std::fs::write(
            &poly,
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0.0,49.0],[2.0,49.0],[2.0,51.0],[0.0,51.0],[0.0,49.0]]]}}]}"#,
        )
        .unwrap();
        let size = std::fs::metadata(&pbf).unwrap().len();
        let root = store::nasfs::NasRoot::local_for_test(d.path());
        let (asked, files) = (get(Count::ReadBytes) + own_held(), get(Count::Files));
        let dest = d.path().join("clip.osm.pbf");
        super::osmium_clip_nas(&root.join("set.osm.pbf"), &poly, &dest).unwrap();
        assert!(dest.exists());
        let smart = ::inputs::osmpass::SMART;
        assert_eq!(get(Count::ReadBytes) + own_held() - asked, u64::from(smart.reads) * size);
        assert_eq!(get(Count::Files) - files, u64::from(smart.opens));
    }

    /// A pruned z6 tile's prepared files go, its normalized file and its side file both; another
    /// tile's stay.
    #[test]
    fn a_pruned_tile_loses_its_prepared_files() {
        let d = tempfile::tempdir().unwrap();
        let root = store::nasfs::NasRoot::local_for_test(d.path().join("nas"));
        let mut out = super::Out::unbound(&root, &d.path().join("scratch")).unwrap();
        for (x, y) in [(40, 20), (41, 20)] {
            for l in ::bld::bld::prepared_logicals(x, y) {
                out.put_bytes(&l, "sect", l.as_bytes()).unwrap();
            }
        }
        assert_eq!(super::prune(&mut out, &["bldprep 6/40/20".to_string()]).unwrap(), 2);
        assert!(out.get("work/bld/6-40-20").is_none() && out.get("work/bldsrc/6-40-20").is_none());
        assert!(out.get("work/bld/6-41-20").is_some() && out.get("work/bldsrc/6-41-20").is_some());
    }

    /// Task #1087: a deep target with no data past z12 (terrain::terrain_zoom::hollow) is dropped
    /// by terrain-deep's and slope-deep's runs, as one no target any more is: the plan offers one
    /// with outputs named as a drop (pipeline::agent::build::hollow_drops); one beside it with data
    /// is made.
    #[test]
    fn a_hollow_deep_target_is_dropped_not_made() {
        use terrain::terrain_zoom::{Detail, Presence, Set};
        let d = tempfile::tempdir().unwrap();
        let cov = buildstore::coverage::Coverage::fixture(
            &[buildstore::recipes::Recipe {
                id: "r".into(),
                name: "R".into(),
                outline: vec!["place:10.5,45.5,20".into()],
            }],
            None,
            d.path(),
        )
        .unwrap();
        let (x, y) = terrain::terrain_zoom::tile_at(10.5, 45.5, terrain::terrain_deep::PACK_Z);
        let set = |hollow: &[[u32; 2]]| Set {
            id: "fine".into(),
            line: "fine".into(),
            cover: inputs::dem::declared::Cover::of(None),
            detail: Detail::Pyramid(14),
            cut: None,
            every_zoom: false,
            presence: Some(std::sync::Arc::new(Presence::of(&[[x, y], [x + 1, y]]).with_hollow(hollow))),
        };
        let (a, b) = (codecs::tile::TileId { z: 10, x, y }, codecs::tile::TileId { z: 10, x: x + 1, y });
        let sets = vec![set(&[])];
        assert!(super::deep_made(&sets, &cov, &a) && super::deep_made(&sets, &cov, &b));
        let sets = vec![set(&[[x, y]])];
        assert!(terrain::terrain_deep::is_target(&sets, &cov, (x, y)), "still a target");
        assert!(!super::deep_made(&sets, &cov, &a) && super::deep_made(&sets, &cov, &b));
    }

    /// store-fetch's dataset is its argument, not the line's second word (the step's name): the
    /// store went in sources/fetched/store-fetch/ before.
    #[test]
    fn store_fetch_names_its_dataset() {
        let line: Vec<String> =
            ["scenic-build", "store-fetch", "glo30", "--index", "i.geojson"].iter().map(|s| s.to_string()).collect();
        assert_eq!(super::positional(&line), ["glo30"]);
    }

    /// Task #400: a target whose uploads were put off is noted done only once they've landed and
    /// the save naming them is made: after the next target's work (`then`), or at the end
    /// (`land`), or before a failure of the next one's work is returned (`after`); one whose
    /// upload failed isn't noted done, and the job fails.
    #[test]
    fn a_target_uploading_is_noted_done_once_its_uploads_have_landed() {
        use super::{cost_start, note_failed, set_aside, Landing, Out, TileId};
        // (Alone in a process of its own: a target's cost line takes this process's measures
        // (buildstore::costin, every NAS write any test here makes counted in them), and the done
        // and cost files are named by its environment: run beside the others, a test's put_file
        // landing between two cost lines was counted in this one's `wrote`, task #846's review.)
        const ALONE: &str = "SCENIC_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let mut c = store::spawn::command(std::env::current_exe().unwrap());
            c.args(["--exact", "tests::a_target_uploading_is_noted_done_once_its_uploads_have_landed"]).env(ALONE, "1");
            let out = store::spawn::output(&mut c).unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && said.contains(" 1 passed"),
                "{said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let done = d.path().join("done");
        // (The only test here that notes targets done or their costs.)
        let _done = store::testkit::EnvVar::set(jobrt::control::DONE_ENV, &done);
        let costs = d.path().join("costs");
        let _costs = store::testkit::EnvVar::set("SCENIC_COSTS", &costs);
        // (Its memory sampled from here, as a job's from its start: `job_measured`.)
        jobrt::sys::reset_group_peak();
        let now = std::time::Instant::now;
        // Each target's cost line, with its own uploads' bytes and files.
        let cost_of = |target: &str| -> Option<(u64, u64)> {
            let text = std::fs::read_to_string(&costs).unwrap_or_default();
            text.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()).find_map(|v| {
                (v["unit"].as_str()? == agentcore::coord::cost_key("slope", target) && v.get("peak_mb").is_some())
                    .then(|| (v["sizes"]["wrote"].as_u64().unwrap_or(0), v["sizes"]["creates"].as_u64().unwrap_or(0)))
            })
        };
        let root = d.path().join("nas");
        let mut out = Out::unbound(&store::nasfs::NasRoot::local_for_test(&root), &d.path().join("scratch")).unwrap();
        let put = |out: &mut Out, l: &str, bytes: &[u8]| {
            let p = out.scratch_file(l);
            std::fs::write(&p, bytes).unwrap();
            out.put_file_later(l, "pack", &p).unwrap();
        };
        let noted = || jobrt::control::read_done(&done, "slope");
        let saved = |l: &str| {
            buildstore::records::read_manifest(&store::nasfs::NasRoot::local_for_test(&root)).unwrap().contains_key(l)
        };
        let mut landing = Landing::default();
        put(&mut out, "layers/slope/hi/6-1-1", b"aaa");
        landing.then(&mut out, "slope", "6/1/1", "a".into(), now()).unwrap();
        assert_eq!(cost_of("6/1/1"), None, "written as it lands");
        assert!(noted().is_empty(), "not before its uploads have landed");
        let r: anyhow::Result<()> = landing.after(&mut out, |out| {
            put(out, "layers/slope/hi/6-1-2", b"bbbbb");
            put(out, "layers/slope/hi/6-1-3", b"bb");
            Ok(())
        });
        r.unwrap();
        landing.then(&mut out, "slope", "6/1/2", "b".into(), now()).unwrap();
        assert_eq!(noted(), ["6/1/1"]);
        assert_eq!(cost_of("6/1/1"), Some((3, 1)), "its own upload's bytes, not the next one's");
        assert!(saved("layers/slope/hi/6-1-1"));
        // The next one's work failing: the one uploading landed first.
        let r: anyhow::Result<()> = landing.after(&mut out, |_| anyhow::bail!("its work failed"));
        assert!(r.is_err());
        assert_eq!(noted(), ["6/1/1", "6/1/2"]);
        assert_eq!(cost_of("6/1/2"), Some((7, 2)));
        // An upload that fails: the target isn't noted done; the job fails.
        std::fs::write(root.join("hidata"), b"in the way").unwrap();
        let p = out.scratch_file("h");
        std::fs::write(&p, b"c").unwrap();
        out.put_file_later("hidata/6-1-3", "sect", &p).unwrap();
        landing.then(&mut out, "slope", "6/1/4", "c".into(), now()).unwrap();
        let e = landing.land(&mut out).unwrap_err();
        assert_eq!(noted(), ["6/1/1", "6/1/2"]);
        assert_eq!(cost_of("6/1/4"), None);
        assert!(landing.land(&mut out).is_ok(), "nothing uploading");
        // (Task #1567: each target's work's end noted, landing, so none of them counts as under way;
        // the landing that failed named its target, noted failed for the agent as the job ends.)
        let key = |t: &str| agentcore::coord::cost_key("slope", t);
        let c = cost_start("slope", "6/1/5");
        landing.then(&mut out, "slope", "6/1/5", "d".into(), c).unwrap();
        cost_start("slope", "6/1/6");
        let t = agentcore::agent::memguard::targets(&costs);
        assert_eq!((t.open, t.failed), (vec![key("6/1/6")], Vec::new()), "the one landing isn't under way");
        note_failed(&e.context("the job"));
        assert_eq!(agentcore::agent::memguard::targets(&costs).failed, [key("6/1/4")]);
        // (A z6 tile set aside, a server giving no answer, is noted failed as the job goes on,
        // whatever ends it, and no longer under way; one failing otherwise names itself. An end
        // naming none adds nothing: the agent's fallback holds the rest beside those set aside.)
        let mut aside = Vec::new();
        let down = anyhow::Error::new(roads::unit::SourceDown("no answer".into()));
        set_aside(&mut aside, TileId { z: 6, x: 5, y: 18 }, down).unwrap();
        let e = set_aside(&mut aside, TileId { z: 6, x: 17, y: 22 }, anyhow::anyhow!("a dangling link")).unwrap_err();
        assert_eq!(jobrt::control::failed_of(&e).map(|f| f.targets.clone()), Some(vec!["6/17/22".to_string()]));
        note_failed(&anyhow::anyhow!("the pass's reaches"));
        let t = agentcore::agent::memguard::targets(&costs);
        let set_aside_ones = vec!["6/5/18".to_string()];
        assert_eq!((t.failed, t.also, t.aside), (vec![key("6/1/4")], set_aside_ones.clone(), set_aside_ones));
    }

    /// Task #1586: every phase of a job falls in some target's cost line. A target's window runs
    /// from the line before it (or the job's start, `job_measured`, which starts the sampler) to
    /// its own: what the job held before its first target is the first's, and the next target's
    /// window starts again; a halo step's never does (each line the job's most so far); what it
    /// held past its last line is its tail's line, where the job ends well.
    #[test]
    fn every_phase_of_a_job_falls_in_some_cost_line() {
        use super::{cost_start, job_measured, note_cost};
        // (Alone in a process of its own: its memory is the test's, its costs file its environment's.)
        const ALONE: &str = "SCENIC_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let mut c = store::spawn::command(std::env::current_exe().unwrap());
            c.args(["--exact", "tests::every_phase_of_a_job_falls_in_some_cost_line"]).env(ALONE, "1");
            let out = store::spawn::output(&mut c).unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && said.contains(" 1 passed"),
                "{said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let costs = d.path().join("costs");
        let _costs = store::testkit::EnvVar::set("SCENIC_COSTS", &costs);
        let _done = store::testkit::EnvVar::set(jobrt::control::DONE_ENV, d.path().join("done"));
        // (Held long enough for the sampler, four times a second, to see it; then let go.)
        let hold_mb = |mb: usize| {
            let a = vec![1u8; mb << 20];
            std::thread::sleep(std::time::Duration::from_millis(800)); // (sleep ok: sampled four times a second)
            drop(std::hint::black_box(a));
        };
        let lines = || -> Vec<serde_json::Value> {
            std::fs::read_to_string(&costs)
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
                .filter(|v| v.get("peak_mb").is_some() || v.get("tail_mb").is_some())
                .collect()
        };
        let mb = |v: &serde_json::Value| v["peak_mb"].as_u64().or(v["tail_mb"].as_u64()).unwrap();
        let hold = || hold_mb(300);
        // (The process held 1.2 GB before the job: its peak resident memory, which a job whose
        // memory isn't sampled would note, is none of the job's.)
        hold_mb(1200);
        // The job: 300 MB held before its first target (a halo's fetch), then two targets.
        job_measured("slope-hi", || {
            hold();
            for t in ["6/1/1", "6/1/2"] {
                let c = cost_start("slope-hi", t);
                note_cost("slope-hi", t, c);
            }
            // A halo step's: its targets share what the job held for them; the next step's line
            // the window since the last that started one again.
            hold();
            for (s, t) in [("pack", "6/1/3"), ("pack", "6/1/4"), ("slope-hi", "6/1/5")] {
                let c = cost_start(s, t);
                note_cost(s, t, c);
            }
            // Past its last line.
            hold();
            Ok(())
        })
        .unwrap();
        let got: Vec<u64> = lines().iter().map(mb).collect();
        assert_eq!(got.len(), 6, "{got:?}");
        assert!(got[0] >= 300, "the first target's line holds what the job held before it: {got:?}");
        assert!(got[0] < 1000, "sampled from the job's start, not the process's peak: {got:?}");
        assert!(got[1] + 200 < got[0], "the next one's window began at the line before it: {got:?}");
        assert!(got[2] >= 300 && got[3] >= 300, "a halo step's lines hold the job's most so far: {got:?}");
        assert!(got[4] >= 300, "a halo step's lines start no window: {got:?}");
        assert!(got[5] >= 300, "the tail holds what came past the last line: {got:?}");
        // A job that fails: no tail (its last stretch is the target it failed on's).
        let r: anyhow::Result<()> = job_measured("slope-hi", || {
            let c = cost_start("slope-hi", "6/1/6");
            note_cost("slope-hi", "6/1/6", c);
            hold();
            anyhow::bail!("6/1/7 failed")
        });
        assert!(r.is_err());
        assert_eq!(lines().len(), 7, "its line, no tail");
    }

    /// Task #1586 review: a z6 tile's memory window ends where its measure is taken, the next's
    /// begins there (`window_end`, as every cost line's): unit_step builds its tiles over the
    /// whole extract (no test runs one), so its call is held to the code here.
    #[test]
    fn a_z6_tiles_window_ends_at_its_measure() {
        let src = include_str!("scenic-build.rs");
        let body = &src[src.find("fn unit_step(").unwrap()..];
        let body = &body[..body.find("\nfn ").unwrap()];
        let tile = &src[src.find("let b = Tile {").unwrap()..];
        assert!(tile[..tile.find(".held(").unwrap()].contains("group: window_end(\"unit\")"));
        assert!(!body.contains("reset_group_peak"), "its window started nowhere else");
    }

    /// Task #1567 review: an upload put off by a target landing beside the next one's work, failing
    /// where that work saves (its own save or put, `Out::settle`), is the uploading target's
    /// failure (buildstore::out::UploadFailed), named so, not the next one's; and a landing failing
    /// under the next one's own failure is noted failed as the job goes on.
    #[test]
    fn an_upload_failing_in_the_next_targets_save_is_the_uploading_targets() {
        use super::{cost_start, note_failed, Landing, Out};
        // (Alone in a process of its own: what it notes goes to its environment's costs file.)
        const ALONE: &str = "SCENIC_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let mut c = store::spawn::command(std::env::current_exe().unwrap());
            c.args(["--exact", "tests::an_upload_failing_in_the_next_targets_save_is_the_uploading_targets"])
                .env(ALONE, "1");
            let out = store::spawn::output(&mut c).unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && said.contains(" 1 passed"),
                "{said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let _done = store::testkit::EnvVar::set(jobrt::control::DONE_ENV, d.path().join("done"));
        let costs = d.path().join("costs");
        let _costs = store::testkit::EnvVar::set("SCENIC_COSTS", &costs);
        // (Its memory sampled from here, as a job's from its start: `job_measured`.)
        jobrt::sys::reset_group_peak();
        let key = |t: &str| agentcore::coord::cost_key("slope", t);
        let root = d.path().join("nas");
        std::fs::create_dir_all(&root).unwrap();
        let mut out = Out::unbound(&store::nasfs::NasRoot::local_for_test(&root), &d.path().join("scratch")).unwrap();
        // (6/1/1's upload can't land: a file where its folder goes.)
        std::fs::write(root.join("hidata"), b"in the way").unwrap();
        let mut landing = Landing::default();
        let c = cost_start("slope", "6/1/1");
        let p = out.scratch_file("a");
        std::fs::write(&p, b"a").unwrap();
        out.put_file_later("hidata/6-1-1", "sect", &p).unwrap();
        landing.then(&mut out, "slope", "6/1/1", "a".into(), c).unwrap();
        cost_start("slope", "6/1/2");
        let e = out.save().unwrap_err();
        note_failed(&e.context("the job"));
        let t = agentcore::agent::memguard::targets(&costs);
        assert_eq!((t.failed, t.open), (vec![key("6/1/1")], vec![key("6/1/2")]), "the uploading one's, not the next's");
        let r: anyhow::Result<()> = landing.after(&mut out, |_| anyhow::bail!("its work failed"));
        assert_eq!(format!("{:#}", r.unwrap_err()), "its work failed", "the next one's own failure returned");
        let t = agentcore::agent::memguard::targets(&costs);
        assert_eq!((t.also, t.aside), (vec![key("6/1/1")], Vec::new()), "its landing noted failed, not set aside");
    }

    /// Terrain for three z10 tiles of z6 tile 6/28/16 in `root` (its fixture's work in `scratch`):
    /// its hi pack (their z12 tiles) and a deep pack each (z13 tiles), each tile its own hill.
    fn slope_terrain(root: &std::path::Path, scratch: &std::path::Path) {
        use det::Det;
        let root = store::nasfs::NasRoot::local_for_test(root);
        let mut out = super::Out::unbound(&root, scratch).unwrap();
        let tile = |z: u8, x: u32, y: u32| {
            let e: Vec<f32> = (0..256 * 256)
                .map(|p| {
                    ((p % 256) as f32 * 0.37 + (p / 256) as f32 * 1.9 + x as f32 * 7.0 - y as f32 * 3.0 + z as f32)
                        .dsin()
                        * 40.0
                        + 300.0
                })
                .collect();
            let b = roadcore::grid::encode_terrain_png(&e, 256, 256).unwrap();
            let n = b.len() as u32;
            (z, x, y, b, n)
        };
        let hi: Vec<_> = (1792..1804).flat_map(|x| (1024..1028).map(move |y| tile(12, x, y))).collect();
        terrain::layers::write_pack(
            &mut out,
            "terrain",
            "terrarium-png",
            false,
            "hi",
            (6, 28, 16),
            &mut hi.into_iter(),
        )
        .unwrap();
        for x in 448..451u32 {
            let deep: Vec<_> = (x * 8..x * 8 + 2).flat_map(|x| (2048..2050).map(move |y| tile(13, x, y))).collect();
            terrain::layers::write_pack(
                &mut out,
                "terrain",
                "terrarium-png",
                false,
                "deep",
                (10, x, 256),
                &mut deep.into_iter(),
            )
            .unwrap();
        }
        out.save().unwrap();
    }

    /// Task #1557: terrain-hi's, slope-hi's and slope-deep's targets run live, as terrain-deep's
    /// (`live_target`): on a job's threads file, each target's costs line says it begins live and,
    /// once its live part ends, `live: false`; its outputs are those of a run without the file. Each
    /// step's own loop (terrain-hi's over a synthetic z6 tile's raw tiles, the slopes' over
    /// `slope_terrain`), in a process of its own (the threads file and the target are the process's).
    #[test]
    fn the_live_steps_targets_run_live_making_the_same_outputs() {
        const CHILD: &str = "SCENIC_TEST_LIVE_STEP";
        // (The child: "<step> <folder>", the step's targets made in <folder>/root.)
        if let Some(v) = std::env::var_os(CHILD) {
            let v = v.into_string().unwrap();
            let (step, dir) = v.split_once(' ').unwrap();
            let dir = std::path::Path::new(dir);
            // (Its memory sampled from here, as a job's from its start: `job_measured`.)
            jobrt::sys::reset_group_peak();
            let root = store::nasfs::NasRoot::local_for_test(&dir.join("root"));
            let mut out = super::Out::unbound(&root, &dir.join("scratch")).unwrap();
            let none = super::BTreeSet::new();
            match step {
                "terrain-hi" => {
                    let (t, cov, raw) = terrain::terrain_task::testkit::test_piece(&dir.join("piece"));
                    let src = terrain::terrain_pack::Sources {
                        sets: terrain::terrain_zoom::test_world_ref(),
                        ..Default::default()
                    };
                    let ts = [super::TileId { z: 6, x: t.0, y: t.1 }];
                    super::terrain_pieces_from(&mut out, &cov, &ts, &none, &raw, &src, &Default::default()).unwrap();
                }
                "slope-hi" => {
                    let b = roadcore::geo::tile_box(6, 28, 16);
                    let place = format!("place:{},{},5", (b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
                    let cov = buildstore::coverage::Coverage::fixture(
                        &[buildstore::recipes::Recipe { id: "r".into(), name: "R".into(), outline: vec![place] }],
                        None,
                        &dir.join("cov"),
                    )
                    .unwrap();
                    super::slope_pieces(&mut out, &cov, &[super::TileId { z: 6, x: 28, y: 16 }], &none).unwrap();
                }
                "slope-deep" => {
                    let ts: Vec<super::TileId> = [448, 449].map(|x| super::TileId { z: 10, x, y: 256 }).to_vec();
                    super::slope_deep_batch(&mut out, &ts, &[true, true]).unwrap();
                }
                s => panic!("{s}"),
            }
            return;
        }
        let d = tempfile::tempdir().unwrap();
        for (step, targets) in [
            ("terrain-hi", &["6/34/30"][..]),
            ("slope-hi", &["6/28/16"][..]),
            ("slope-deep", &["10/448/256", "10/449/256"][..]),
        ] {
            // (Its targets made in a folder of its own: with a threads file of 2 (`live`) or none.)
            let run = |name: &str, live: bool| -> std::collections::BTreeMap<String, String> {
                let dir = d.path().join(format!("{step}-{name}"));
                std::fs::create_dir_all(&dir).unwrap();
                if step != "terrain-hi" {
                    slope_terrain(&dir.join("root"), &dir.join("fixture"));
                }
                let mut c = store::spawn::command(std::env::current_exe().unwrap());
                c.args(["--exact", "tests::the_live_steps_targets_run_live_making_the_same_outputs"])
                    .env(CHILD, format!("{step} {}", dir.display()))
                    .env_remove(jobrt::control::DONE_ENV)
                    .env_remove(jobrt::control::CONTROL_ENV)
                    .env_remove("SCENIC_COSTS")
                    .env_remove(jobrt::control::THREADS_ENV);
                if live {
                    let f = dir.join("threads");
                    jobrt::control::grant(&f, 2).unwrap();
                    c.env(jobrt::control::THREADS_ENV, &f).env("SCENIC_COSTS", dir.join("costs.jsonl"));
                }
                let out = store::spawn::output(&mut c).unwrap();
                let said = String::from_utf8_lossy(&out.stdout);
                assert!(
                    out.status.success() && said.contains(" 1 passed"),
                    "{step}: {said}{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let root = store::nasfs::NasRoot::local_for_test(&dir.join("root"));
                buildstore::records::read_manifest(&root).unwrap().into_iter().collect()
            };
            let plain = run("plain", false);
            assert!(run("live", true) == plain, "{step}: the same outputs live");
            let costs = std::fs::read_to_string(d.path().join(format!("{step}-live/costs.jsonl"))).unwrap();
            let lines: Vec<serde_json::Value> = costs.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
            for t in targets {
                let key = agentcore::coord::cost_key(step, t);
                let said: Vec<(Option<bool>, Option<u64>)> = lines
                    .iter()
                    .filter(|l| l["unit"] == key.as_str() && l.get("live").is_some())
                    .map(|l| (l["live"].as_bool(), l["threads"].as_u64()))
                    .collect();
                assert_eq!(said, [(Some(true), Some(2)), (Some(false), None)], "{key}: {costs}");
            }
        }
    }

    /// Task #928: a slope-deep batch's targets each land their uploads beside the next one's work.
    /// Paused at a safe point with a target's uploads in flight, that target is landed (saved, noted
    /// done) and nothing after it, and the job's copies are deleted; the rest made after, the same
    /// bytes as a batch made at one go. An upload that fails: no target from it on is noted done or
    /// named, the job fails; made again, the same bytes. (In processes of their own: a pause exits.)
    #[test]
    fn a_slope_deep_batch_lands_each_target_beside_the_next() {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        // (The child: "<root> <scratch> <x/y,…>", its z10 tiles made as slope-deep's job makes them.)
        const CHILD: &str = "SCENIC_TEST_SLOPE_DEEP";
        if let Some(v) = std::env::var_os(CHILD) {
            // (Its memory sampled from here, as a job's from its start: `job_measured`.)
            jobrt::sys::reset_group_peak();
            let v = v.into_string().unwrap();
            let a: Vec<&str> = v.split(' ').collect();
            let root = store::nasfs::NasRoot::local_for_test(std::path::Path::new(a[0]));
            let mut out = super::Out::unbound(&root, std::path::Path::new(a[1])).unwrap();
            let ts: Vec<super::TileId> =
                a[2].split(',').map(|t| super::TileId::parse(&format!("10/{t}")).unwrap()).collect();
            super::slope_deep_batch(&mut out, &ts, &vec![true; ts.len()]).unwrap();
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let terrain = |root: &std::path::Path| slope_terrain(root, &d.path().join("fixture"));
        let fifo = d.path().join("control");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let run = |name: &str, ts: &str, control: bool| -> std::process::Child {
            let (root, scratch) = (d.path().join(name), d.path().join(format!("{name}-scratch")));
            let mut c = store::spawn::command(std::env::current_exe().unwrap());
            // (Its output not captured: its log says why it failed.)
            c.args(["--exact", "--nocapture", "tests::a_slope_deep_batch_lands_each_target_beside_the_next"])
                .env(CHILD, format!("{} {} {ts}", root.display(), scratch.display()))
                .env(jobrt::control::DONE_ENV, d.path().join(format!("{name}-done")))
                .env_remove("SCENIC_COSTS")
                .stdout(std::process::Stdio::null())
                .stderr(std::fs::File::create(d.path().join(format!("{name}-{}.log", ts.len()))).unwrap());
            if control {
                c.env(jobrt::control::CONTROL_ENV, &fifo);
            } else {
                c.env_remove(jobrt::control::CONTROL_ENV);
            }
            store::spawn::spawn(&mut c).unwrap()
        };
        let log =
            |name: &str, ts: &str| std::fs::read_to_string(d.path().join(format!("{name}-{}.log", ts.len()))).unwrap();
        // (Told `a` once the child listens on its channel: from its first safe point on, which keeps
        // it open, each say heard in order, one a safe point, jobrt::control::Say.)
        let answer = |child: &mut std::process::Child, a: jobrt::control::Say| {
            store::testkit::wait_for("the batch listening", || {
                match std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(&fifo) {
                    Ok(mut f) => Some(f.write_all(a.line()).unwrap()),
                    Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {
                        assert!(child.try_wait().unwrap().is_none(), "the batch ended before its safe point");
                        None
                    }
                    Err(e) => panic!("{e}"),
                }
            })
        };
        let slope = |name: &str| -> std::collections::BTreeMap<String, String> {
            let root = store::nasfs::NasRoot::local_for_test(&d.path().join(name));
            buildstore::records::read_manifest(&root)
                .unwrap()
                .into_iter()
                .filter(|(l, _)| l.starts_with("layers/slope/") || l.starts_with("work/slope-deep-mid/"))
                .collect()
        };
        let noted = |name: &str| jobrt::control::read_done(&d.path().join(format!("{name}-done")), "slope-deep");
        let all = "448/256,449/256,450/256";
        // At one go: every target noted done, its deep pack and deep mid named.
        terrain(&d.path().join("whole"));
        assert!(run("whole", all, false).wait().unwrap().success(), "{}", log("whole", all));
        assert_eq!(noted("whole"), ["10/448/256", "10/449/256", "10/450/256"]);
        let whole = slope("whole");
        assert_eq!(whole.len(), 6, "{whole:?}");
        // Paused at the second safe point, the first target's uploads put off and not yet landed:
        // it alone landed and noted done, the job's copies gone.
        terrain(&d.path().join("paused"));
        let mut child = run("paused", all, true);
        answer(&mut child, jobrt::control::Say::Run);
        answer(&mut child, jobrt::control::Say::Drain);
        let st = child.wait().unwrap();
        assert_eq!(st.code(), Some(jobrt::control::PAUSED_EXIT), "{}", log("paused", all));
        assert_eq!(noted("paused"), ["10/448/256"]);
        let first: std::collections::BTreeMap<_, _> =
            whole.iter().filter(|(l, _)| l.ends_with("10-448-256")).map(|(l, c)| (l.clone(), c.clone())).collect();
        assert_eq!(first.len(), 2);
        assert_eq!(slope("paused"), first, "the first target's outputs, landed");
        let copies = d.path().join("paused-scratch/terrain-copies");
        assert_eq!(std::fs::read_dir(&copies).map_or(0, |r| r.count()), 0, "no copy left behind");
        // Resumed with the targets not done: the same bytes as at one go.
        let rest = "449/256,450/256";
        assert!(run("paused", rest, false).wait().unwrap().success(), "{}", log("paused", rest));
        assert_eq!(slope("paused"), whole);
        // An upload that fails (the slope's deep packs' folder can't be made): the job fails, its
        // first target, whose upload it was, not noted done, and none after it.
        terrain(&d.path().join("failed"));
        std::fs::create_dir_all(d.path().join("failed/layers/slope")).unwrap();
        std::fs::write(d.path().join("failed/layers/slope/deep"), b"in the way").unwrap();
        assert!(!run("failed", all, false).wait().unwrap().success());
        assert!(log("failed", all).contains("upload layers/slope/deep/10-448-256"), "{}", log("failed", all));
        assert!(noted("failed").is_empty());
        assert!(slope("failed").is_empty());
        // Made again, the way clear: the same bytes.
        std::fs::remove_file(d.path().join("failed/layers/slope/deep")).unwrap();
        assert!(run("failed", all, false).wait().unwrap().success(), "{}", log("failed", all));
        assert_eq!(slope("failed"), whole);
    }

    /// A job's steps' programs are its own app's: `app/current` followed to the version it names
    /// as the job starts, not read again as a newer app is installed.
    #[test]
    fn a_jobs_programs_are_its_own_apps_not_currents() {
        let d = tempfile::tempdir().unwrap();
        let apps = d.path().canonicalize().unwrap();
        std::fs::create_dir_all(apps.join("v1")).unwrap();
        std::fs::write(apps.join("v1/scenic-build"), b"").unwrap();
        std::os::unix::fs::symlink("v1", apps.join("current")).unwrap();
        assert_eq!(super::app_folder(&apps.join("current/scenic-build")).unwrap(), apps.join("v1"));
    }

    /// A z6 tile whose step's server gave no answer is set aside, the job going on with its others
    /// and failing at its end naming it; any other failure ends the job at once.
    #[test]
    fn an_area_whose_server_gave_no_answer_is_set_aside() {
        use super::{aside_end, set_aside, TileId};
        let (a, b) = (TileId::parse("6/13/26").unwrap(), TileId::parse("6/11/26").unwrap());
        let mut aside = Vec::new();
        let down =
            anyhow::Error::new(roads::unit::SourceDown("elevations (elev): a server it reads gave no answer".into()));
        set_aside(&mut aside, a, down.context("unit 6/13/26")).unwrap();
        assert!(set_aside(&mut aside, b, anyhow::anyhow!("elevations (elev) failed (exit status: 1)")).is_err());
        assert_eq!(aside.len(), 1);
        let e = aside_end(&aside, 3).unwrap_err();
        assert_eq!(jobrt::control::failed_of(&e).map(|f| f.targets.clone()), Some(vec!["6/13/26".to_string()]));
        let e = format!("{e:#}");
        assert!(e.starts_with("unit 6/13/26: 1 of 3 z6 tiles set aside"), "{e}");
        assert!(aside_end(&[], 3).is_ok());
    }

    /// Task #1562: a z6 tile's roadside buildings, staged as links to this Mac's copies, are read
    /// by its tail however late it runs (taken back from a worker, z6 tiles after it): the job lets
    /// go of its own holds on them as those begin, room-making deletes what no one holds between,
    /// and the links still name their files. A later run whose kept folders' links name files gone
    /// since stages them again, and one taking its folders up holds them again.
    #[test]
    fn a_z6_tiles_staged_buildings_outlive_room_making_until_its_tail() {
        use super::TileId;
        use bld::buildtiles::{stage, tile_path, tiles_for, Index, TEST_RELEASE};
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let root = store::nasfs::NasRoot::local_for_test(d.path().join("nas"));
        let u = TileId { z: 6, x: 32, y: 21 };
        let near = tiles_for(u, None);
        let index = Index {
            fmt: 1,
            release: TEST_RELEASE.into(),
            zoom: 8,
            tiles: [(near[0].slash(), 5), (near[7].slash(), 9)].into(),
            tag: "0123456789abcdef".into(),
        };
        for (t, n) in [(near[0], 5usize), (near[7], 9)] {
            let p = tile_path(&root, TEST_RELEASE, t);
            p.parent().unwrap().create_dir_all().unwrap();
            p.write(vec![t.x as u8; 16 * n]).unwrap();
        }
        let (cache, scratch) = (d.path().join("cache"), d.path().join("scratch"));
        let (dir, bdir) = (scratch.join("units/6-32-21"), scratch.join("units/6-32-21-buildings"));
        let dirs = [dir.as_path(), bdir.as_path()];
        let copies: Vec<std::path::PathBuf> = [near[0], near[7]]
            .iter()
            .map(|t| cache.join(format!("blobs/buildings/0123456789abcdef/{}-{}.f32", t.x, t.y)))
            .collect();
        // Its tail's buildings step: every staged file read through its link.
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("step"), "#!/bin/sh\ncat \"$2\"/*.f32 > \"$1/bld\"\n").unwrap();
        std::fs::set_permissions(bin.join("step"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let tools = roads::unit::Tools {
            bin,
            cache: cache.clone(),
            buildings: Some(bdir.clone()),
            sources: None,
            shared: None,
            chm: None,
            stores_read_only: false,
            elevation: None,
            declared: None,
            snap: None,
        };
        // (Offered, its buildings sent.)
        let run = roads::unit::Run {
            what: "scoring the scenery (buildings)".into(),
            prog: "step".into(),
            args: vec!["{dir}".into(), "{buildings}".into()],
            env: Vec::new(),
            reads: vec!["{buildings}/*".into()],
        };
        let read_all = || -> anyhow::Result<()> {
            anyhow::ensure!(std::fs::metadata(dir.join("bld"))?.len() == 16 * 14, "every tile read");
            Ok(())
        };
        let tail = || -> anyhow::Result<()> {
            std::fs::remove_file(dir.join("bld")).ok();
            roads::unit::run_tail(std::slice::from_ref(&run), &dir, &tools)?;
            read_all()
        };
        // Its preparing (kept as its piece, as the job keeps it): the buildings staged, held as
        // they're copied.
        let prepare = |p: &mut jobrt::resume_log::Pieces| {
            p.folder_piece(roads::unit::PREPARE, &dirs, || {
                std::fs::create_dir_all(&dir)?;
                stage(&root, &index, u, None, &bdir, Some(&cache))?;
                Ok(Vec::new())
            })
            .unwrap();
        };
        // (The job's own holds let go as the z6 tiles after it begin: release_before.)
        let let_go = || copies.iter().for_each(|c| store::cachefile::release(c));
        let open = || jobrt::resume_log::Pieces::open(&scratch, (6, u.x, u.y), "unit", "a", true);
        let mut p = open();
        prepare(&mut p);
        // Built as the job builds it (`Tile::held`), its tail offered to other workers through
        // the coordinator; none takes it.
        let b = super::Tile {
            u,
            dir: dir.clone(),
            bdir: bdir.clone(),
            rep: Default::default(),
            tools: tools.clone(),
            carry: mapview::scache::Carry { dir: d.path().join("kept") },
            piece: root.join("piece"),
            t: std::time::Instant::now(),
            group: 0,
            disk: 0,
            anywhere: vec![run.clone()],
            sizes: Default::default(),
            pieces: p,
        }
        .held(None)
        .unwrap();
        let (c, port) = agentcore::coord::start_on_test_port(
            pipeline::agent::theplan::the_plan(),
            &d.path().join("coord"),
            "m4",
            "",
        );
        let o = pipeline::offload::Offload::for_test(
            coordwire::client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.job_token.clone(), "job"),
            1,
            "v",
            d.path().join("tasks"),
            std::time::Duration::ZERO,
            pipeline::offload::Waiting::ByPace,
            store::clock::real(),
        );
        let task = o.offer(u, &b.dir, b.tools.buildings.as_deref(), &b.anywhere).unwrap();
        // The z6 tiles after it under way, room-making between: nothing of its buildings freed.
        let_go();
        assert_eq!(store::cachefile::remove_tree(&cache).freed, 0, "held with the z6 tile");
        // Taken back and run here (`settle_tails`), then committed: its tail read every tile.
        let mut out = std::collections::VecDeque::from([(b, task)]);
        let mut committed = Vec::new();
        super::settle_tails(Some(&o), &mut out, true, &mut Vec::new(), &mut |b, how| {
            read_all()?;
            committed.push(how.to_string());
            // (Its pieces not let go: as a job stopped before its commit, its log kept.)
            drop(b);
            Ok(())
        })
        .unwrap();
        assert_eq!(committed, ["here"]);
        // Its process gone, its holds with it: room-making takes them. A later run doesn't take
        // its folders up: staged again, and its tail reads them.
        // (A sibling test's child may hold a copy of a descriptor a moment: five minutes a watchdog.)
        store::testkit::wait_for("the copies deleted", || {
            store::cachefile::remove_tree(&cache);
            Some(()).filter(|_| copies.iter().all(|c| !c.exists()))
        });
        assert!(tail().is_err(), "its links name files gone");
        let p = open();
        assert!(roads::unit::take_up(&p, &dirs).is_none());
        p.finish();
        let mut p = open();
        prepare(&mut p);
        drop(p);
        let_go();
        // Its folders as they were left: taken up, what they link to held again.
        let p = open();
        let linked = roads::unit::take_up(&p, &dirs).expect("taken up");
        assert_eq!(store::cachefile::remove_tree(&cache).freed, 0, "held again");
        tail().unwrap();
        drop((p, linked));
    }

    /// A pack job opens its tiles' owners and no other z6 tile (`owners_of`, as their keys read
    /// them): from the mirror where it has them (held, nothing copied), else read in part from the
    /// NAS (their way indexes kept in the cache); another z6 tile's file is neither read nor opened.
    #[test]
    fn a_pack_job_opens_only_its_tiles_owners() {
        use codecs::tile::TileId;
        let d = tempfile::tempdir().unwrap();
        let (root, mirror, cache) = (d.path().join("nas"), d.path().join("mirror"), d.path().join("cache"));
        std::fs::create_dir_all(root.join("state/build")).unwrap();
        let units: Vec<TileId> =
            ["6-32-21", "6-33-21", "6-40-30", "6-31-22"].iter().map(|s| TileId::parse(s).unwrap()).collect();
        let mut m = std::collections::BTreeMap::new();
        let mut names = std::collections::BTreeMap::new();
        for (i, u) in units.iter().enumerate() {
            let mut tb = codecs::hipack::tile_bounds(u.z, u.x, u.y);
            // (6-40-30's pack built by other reaches: its ways go west into 6/32/21, far past where
            // these put them.)
            if u.dash() == "6-40-30" {
                let t = codecs::hipack::tile_bounds(6, 32, 21);
                (tb[0], tb[3]) = (t[0] + 1, t[3]);
            }
            for (logical, sect, rec) in [
                (format!("base/{}", u.dash()), "ways", std::mem::size_of::<roadcore::WayRec>()),
                (format!("global/roads/{}", u.dash()), "roads", std::mem::size_of::<roadcore::sections::RoadRec>()),
            ] {
                let tmp = d.path().join("tmp.sect");
                let mut w = store::sect::SectWriter::create(&tmp, serde_json::json!({"unit": u.slash(), "extent": tb}))
                    .unwrap();
                w.add(sect, &vec![0u8; rec]).unwrap();
                w.finish().unwrap();
                let name = store::naming::content_name(&logical, &store::naming::hash16_file(&tmp).unwrap(), "sect");
                // (The first z6 tile's files in the mirror, the rest only on the NAS.)
                let dirs: &[&std::path::Path] = if i == 0 { &[&root, &mirror] } else { &[&root] };
                for dir in dirs {
                    std::fs::create_dir_all(dir.join(&name).parent().unwrap()).unwrap();
                    std::fs::copy(&tmp, dir.join(&name)).unwrap();
                }
                m.insert(logical.clone(), name.clone());
                names.insert(name, *u);
            }
        }
        std::fs::write(root.join("state/build/manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        let out =
            buildstore::out::Out::unbound(&store::nasfs::NasRoot::local_for_test(&root), &d.path().join("scratch"))
                .unwrap();
        let tile = [(6u8, 32u32, 21u32)];
        // (No reaches here: each z6 tile's ways taken to lie within its tile + 20 km.)
        let mut reach = roads::reach::Reaches::default();
        let owners = pipeline::agent::build::owners_of(Some(&reach), &m, &tile);
        assert_eq!(
            owners.iter().map(|u| u.dash()).collect::<Vec<_>>(),
            ["6-31-22", "6-32-21", "6-33-21"],
            "its neighbours' ways reach into it, a far unit's don't (its extent not kept yet)"
        );
        let (packs, reads) = super::open_units(&out, &cache, Some(&mirror), Some(&owners), None).unwrap();
        let opened: std::collections::BTreeSet<TileId> = packs.iter().map(|bp| bp.unit).collect();
        assert_eq!(opened, owners);
        // Read in part from the NAS (task #396): the owners' base packs the mirror doesn't have,
        // their way indexes kept in the cache, no copies there; the reads deleted with the job's.
        assert!(names.keys().all(|n| !cache.join(n).exists()), "no copies in the cache");
        let indexed: Vec<&String> = names.keys().filter(|n| codecs::basepart::index_path(&cache, n).exists()).collect();
        let want: Vec<&String> = names
            .iter()
            .filter(|(n, u)| n.starts_with("base/") && owners.contains(u) && u.dash() != "6-32-21")
            .map(|(n, _)| n)
            .collect();
        assert_eq!(indexed, want);
        // (What it read, and over what time: never under a second.)
        assert!(reads.bytes > 0 && reads.secs >= 1);
        let files = reads.files.clone();
        assert!(files.iter().all(|f| f.exists()));
        drop(reads);
        assert!(files.iter().all(|f| !f.exists()), "the reads deleted");
        // The mirror's files it opened are held: the mirror's delete leaves them.
        let held = mirror.join(&m["base/6-32-21"]);
        assert_eq!(store::cachefile::try_remove(&held), store::cachefile::Removed::InUse);
        // The packs' extents (codecs::extents), read by a job from their headers when the lead
        // hasn't kept them, in memory only; once the lead has, read from its file: the far z6 tile
        // whose pack spills into the tile is caught, and is an owner.
        let (e, read) =
            codecs::extents::fill(&store::nasfs::NasRoot::local_for_test(&root), &m, Default::default()).unwrap();
        assert_eq!(read, units.len());
        assert!(!root.join(codecs::extents::FILE).exists(), "a job writes nothing");
        assert_eq!(codecs::extents::keep(&store::nasfs::NasRoot::local_for_test(&root), &m).unwrap(), units.len());
        assert_eq!(codecs::extents::load(&store::nasfs::NasRoot::local_for_test(&root)), e);
        assert_eq!(
            codecs::extents::fill(
                &store::nasfs::NasRoot::local_for_test(&root),
                &m,
                codecs::extents::load(&store::nasfs::NasRoot::local_for_test(&root))
            )
            .unwrap(),
            (e.clone(), 0),
            "kept: no header read again"
        );
        reach.extents = e;
        assert_eq!(super::outside_their_ways(&m, &reach).iter().map(|u| u.dash()).collect::<Vec<_>>(), ["6-40-30"]);
        let owners = pipeline::agent::build::owners_of(Some(&reach), &m, &tile);
        assert_eq!(owners.iter().map(|u| u.dash()).collect::<Vec<_>>(), ["6-31-22", "6-32-21", "6-33-21", "6-40-30"]);
        assert_eq!(super::open_units(&out, &cache, Some(&mirror), Some(&owners), None).unwrap().0.len(), 4);
        // A job whose manifest lists fewer packs: its own view drops one, the lead's file keeps every
        // entry; the lead's own manifest listing fewer drops it from the file.
        let mut fewer = m.clone();
        fewer.remove("base/6-33-21");
        assert_eq!(
            codecs::extents::fill(
                &store::nasfs::NasRoot::local_for_test(&root),
                &fewer,
                codecs::extents::load(&store::nasfs::NasRoot::local_for_test(&root))
            )
            .unwrap()
            .0
            .len(),
            3
        );
        assert_eq!(codecs::extents::load(&store::nasfs::NasRoot::local_for_test(&root)).len(), 4);
        codecs::extents::keep(&store::nasfs::NasRoot::local_for_test(&root), &fewer).unwrap();
        assert_eq!(codecs::extents::load(&store::nasfs::NasRoot::local_for_test(&root)).len(), 3);
        // No tiles named: every z6 tile.
        assert_eq!(super::open_units(&out, &cache, Some(&mirror), None, None).unwrap().0.len(), units.len());
        for name in names.keys() {
            store::cachefile::release(&mirror.join(name));
            store::cachefile::release(&cache.join(name));
        }
    }

    /// A target's done line carries its inputs' measures (task #235): its tile's area, the store's
    /// reads and what the step noted since its start, the threads, and as Cost reads them back.
    #[test]
    fn done_line_carries_sizes() {
        // (Its memory sampled from here, as a job's from its start: `job_measured`.)
        jobrt::sys::reset_group_peak();
        let t = super::cost_start("terrain-hi", "6/33/22");
        store::nasio::read(4096);
        buildstore::costin::set("ways", 12);
        let l = super::done_line("terrain", "6/33/22", t);
        assert_eq!(l["unit"], "terrain 6/33/22");
        let i = &l["sizes"];
        assert_eq!(i["km2"], buildstore::costin::tile_km2(6, 33, 22));
        assert!(i["bytes"].as_u64().unwrap() >= 4096);
        assert_eq!(i["ways"], 12);
        assert!(i["threads"].as_u64().unwrap() >= 1);
        assert!(i["tiffs"].is_u64());
        let c: agentcore::coord::Cost = serde_json::from_value(l).unwrap();
        assert_eq!(c.sizes["ways"], 12);
        // (The next target starts again.)
        let t = super::cost_start("pois", "8/1/2");
        assert!(super::done_line("pois", "8/1/2", t)["sizes"].get("ways").is_none());
    }

    /// The tests' catalogues' moment: fixed, so two runs make the same catalogue whenever they run.
    const NOW: u64 = 1_790_000_000;

    /// The catalogue names the pass's lake fill in `global` and lists it among its files (so the
    /// server draws it and the mirror copies it); a fill of an older pass's basemap neither.
    #[test]
    fn the_catalogue_names_and_lists_the_passs_lake_fill() {
        let mut m = std::collections::BTreeMap::new();
        m.insert(
            "layers/basemap/world-2026-09-28".to_string(),
            "layers/basemap/world-2026-09-28.0123456789abcdef.pmtiles".to_string(),
        );
        m.insert(
            "sources/osm/2026-09-28/outlines".to_string(),
            "sources/osm/2026-09-28/outlines.0123456789abcdef.sect".to_string(),
        );
        m.insert("work/lakefill/2026-09-28".to_string(), "work/lakefill/2026-09-28.0123456789abcdef.sect".to_string());
        m.insert("work/lakefill/2026-03-01".to_string(), "work/lakefill/2026-03-01.0123456789abcdef.sect".to_string());
        let g = super::worldwide_globals(&m);
        assert_eq!(g.get("lakefill").map(String::as_str), Some("work/lakefill/2026-09-28"));
        assert_eq!(g.get("outlines").map(String::as_str), Some("sources/osm/2026-09-28/outlines"));
        let files: Vec<&String> = m.keys().filter(|l| super::served_file(l, &[], &g)).collect();
        assert!(files.iter().any(|l| *l == "work/lakefill/2026-09-28"));
        assert!(!files.iter().any(|l| *l == "work/lakefill/2026-03-01"));
        // A newer pass without its fill yet: none named.
        m.insert(
            "layers/basemap/world-2027-03-01".to_string(),
            "layers/basemap/world-2027-03-01.0123456789abcdef.pmtiles".to_string(),
        );
        assert_eq!(super::worldwide_globals(&m).get("lakefill"), None);
    }

    /// Under `global/`, the catalogue lists only what a step of today's build makes: a file an older
    /// pipeline left in the manifest isn't served (nor named in `global`).
    #[test]
    fn the_catalogue_serves_only_global_files_a_step_makes() {
        let g = std::collections::BTreeMap::new();
        assert!(super::served_file("global/railfreq", &[], &g));
        assert!(super::served_file("global/heritage/layer-summary", &[], &g));
        assert!(!super::served_file("global/legacy/details-poi", &[], &g));
        assert!(!super::served_global("global/legacy/ferries"));
    }

    /// A pack or lo job's base packs another such job uses (it holds them: store::cachefile) aren't
    /// pruned from under it: once, prune_cache deleted what the other read next.
    #[test]
    fn a_base_pack_another_job_uses_is_never_pruned() {
        let d = tempfile::tempdir().unwrap();
        let cache = d.path().join("base");
        let (used, idle) =
            (cache.join("base/6-1-1.0000000000000001.base"), cache.join("base/6-1-2.0000000000000002.base"));
        for p in [&used, &idle] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"pack").unwrap();
        }
        // The other job's hold (another open file: as another process's, to flock).
        store::cachefile::hold_existing(&used).unwrap();
        super::prune_cache(&cache, &std::collections::BTreeSet::new()).unwrap();
        assert!(used.exists(), "pruned from under the job using it");
        assert!(!idle.exists());
        store::cachefile::release(&used);
        super::prune_cache(&cache, &std::collections::BTreeSet::new()).unwrap();
        assert!(!used.exists());
    }
    /// A root as the catalogue's tests start it: the regions' accepted version, none in it, in its
    /// manifest.
    fn catalogue_root(root: &std::path::Path) {
        std::fs::create_dir_all(root.join("state/build")).unwrap();
        std::fs::create_dir_all(root.join("inputs/regions")).unwrap();
        let mut m = std::collections::BTreeMap::new();
        ::inputs::inputs::regions::accept_fixture(
            &store::nasfs::NasRoot::local_for_test(root),
            root.into(),
            &[],
            &mut m,
        );
        std::fs::write(root.join("state/build/manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    }

    /// The step run on `root` (`held`: into `root`'s `held/`, as into the lead's agent's held
    /// maps; or posting to `root`'s `posted.json.zst`): what it says of itself.
    fn run_catalogue(root: &std::path::Path, held: bool) -> agentcore::pubtimes::CatalogueStats {
        let mut out =
            buildstore::out::Out::unbound(&store::nasfs::NasRoot::local_for_test(root), &root.join("scratch")).unwrap();
        let (post, dir) = (root.join("posted.json.zst"), root.join("held"));
        super::catalogue(&mut out, held.then_some(dir.as_path()), None, &Default::default(), Some(&post), NOW).unwrap()
    }

    /// The map the step posted, published as the lead would serve it (the test root's map, what the
    /// next run reads with no coordinator: coordwire::map_now).
    fn publish_posted(root: &std::path::Path) -> store::catalogue::Catalogue {
        let p = root.join("posted.json.zst");
        let c = store::catalogue::Catalogue::decode(&std::fs::read(&p).unwrap()).unwrap();
        std::fs::remove_file(&p).unwrap();
        store::testkit::map_root(root, &c);
        c
    }

    /// The step posts its map to the lead's agent, which appends it to the map's log (its thread,
    /// agentcore::agent::publish::MapLog), and writes nothing else: no folder of its own anywhere.
    /// The next map is numbered after it, its sizes the map's and the records'.
    #[test]
    fn the_step_publishes_with_no_catalog_folder() {
        let d = tempfile::tempdir().unwrap();
        let (root, home) = (d.path().join("nas"), d.path().join("agent"));
        catalogue_root(&root);
        let nas = store::nasfs::NasRoot::local_for_test(&root);
        let mut out = buildstore::out::Out::unbound(&nas, &root.join("scratch")).unwrap();
        out.put_bytes("layers/roads/hi/6-1-2", "pack", b"one").unwrap();
        out.save().unwrap();
        let post = home.join(agentcore::agent::publish::MAPLOG).join(agentcore::agent::publish::POSTED);
        let run = || {
            let mut out = buildstore::out::Out::unbound(&nas, &root.join("scratch")).unwrap();
            super::catalogue(&mut out, None, None, &Default::default(), Some(&post), NOW).unwrap()
        };
        let mut log = agentcore::agent::publish::MapLog::default();
        let here = log.here(pipeline::agent::theplan::the_plan(), &home);
        let first = run();
        assert!(post.exists(), "posted");
        log.published(pipeline::agent::theplan::the_plan(), &home, false);
        store::testkit::eventually("the map's log takes the post", || here.feed.head() == Some(first.n));
        let c = here.catalogue().unwrap();
        assert_eq!((c.n, c.files["layers/roads/hi/6-1-2"].size), (1, 3));
        // (The log writes nothing to the NAS: no snapshot there.)
        assert!(!root.join("map").exists());
        // (The lead's map as the next run reads it: here, with no coordinator, the root's.)
        store::testkit::map_root(&root, &c);
        let mut out = buildstore::out::Out::unbound(&nas, &root.join("scratch")).unwrap();
        out.put_bytes("layers/roads/hi/6-1-3", "pack", b"three").unwrap();
        out.save().unwrap();
        let second = run();
        assert_eq!((second.n, second.files, second.stated), (2, 2, 0));
        log.published(pipeline::agent::theplan::the_plan(), &home, true);
        store::testkit::eventually("the next batch", || here.feed.head() == Some(2));
        assert!(here.catalogue().unwrap().files.contains_key("layers/roads/hi/6-1-3"));
        assert!(!post.exists(), "taken");
        for dir in [root.join("catalog"), root.join("catalog-held"), home.join("catalog")] {
            assert!(!dir.exists(), "{}", dir.display());
        }
    }

    /// Held for review (the pool's setting hold-catalog): the step writes the map it would publish
    /// whole to the folder it's given (the lead's agent's held maps), numbered as the next batch, and
    /// posts nothing; the hold lifted, the step's
    /// next run publishes that map as one batch (made again from the records: the same map).
    #[test]
    fn a_held_batch_is_appended_whole_when_the_hold_lifts() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        catalogue_root(root);
        let nas = store::nasfs::NasRoot::local_for_test(root);
        let put = |l: &str, b: &[u8]| {
            let mut out = buildstore::out::Out::unbound(&nas, &root.join("scratch")).unwrap();
            out.put_bytes(l, "pack", b).unwrap();
            out.save().unwrap();
        };
        put("layers/roads/hi/6-1-2", b"one");
        run_catalogue(root, false);
        let one = publish_posted(root);
        // Two z6 tiles drawn while held: one map held, numbered 2, nothing posted.
        put("layers/roads/hi/6-1-3", b"three");
        put("layers/roads/hi/6-1-4", b"four");
        let held = run_catalogue(root, true);
        assert_eq!(held.n, 2);
        assert!(!root.join("posted.json.zst").exists());
        let (m, _) = store::map::Snapshot::decode(&std::fs::read(root.join("held/2.json.zst")).unwrap()).unwrap();
        let held_map = m.catalogue().unwrap();
        assert_eq!(held_map.files.len(), 3);
        assert_eq!(store::map::root_map(root).unwrap().unwrap().seq, one.n, "the map served stays");
        // The hold lifted: the next map is the held one, whole, as one batch over the map served.
        run_catalogue(root, false);
        let two = publish_posted(root);
        assert_eq!(two, held_map);
        let b = store::map::Map::of(&one).unwrap().batch_of(&two, "", "").unwrap();
        assert_eq!((b.seq, b.set.keys().filter(|k| k.starts_with("f/")).count()), (2, 2));
    }

    /// Task #449: a layer's bundle is named for every root, lo and hi key its tiles fall in (over a
    /// pack of before), the markdata's for each tile it holds; the next map takes them from the map
    /// naming the same file, without reading it again.
    #[test]
    fn bundles_are_named_for_every_key_they_hold() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::create_dir_all(root.join("state/build")).unwrap();
        std::fs::create_dir_all(root.join("inputs/regions")).unwrap();
        let mut m = std::collections::BTreeMap::new();
        ::inputs::inputs::regions::accept_fixture(
            &store::nasfs::NasRoot::local_for_test(root),
            root.into(),
            &[],
            &mut m,
        );
        std::fs::write(root.join("state/build/manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        let mut out =
            buildstore::out::Out::unbound(&store::nasfs::NasRoot::local_for_test(root), &root.join("scratch")).unwrap();
        // A pack of before, and the bundle: tiles at z1 (root), z4 under 3/1/2, z10 under 6/9/20.
        out.put_bytes("layers/ov-whs/hi/6-1-1", "pack", b"old").unwrap();
        let gz = |b: &[u8]| {
            use std::io::Write;
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
            e.write_all(b).unwrap();
            e.finish().unwrap()
        };
        let tiles = vec![(1, 0, 1, gz(b"a"), 1), (4, 2, 5, gz(b"b"), 1), (10, 9 * 16 + 3, 20 * 16, gz(b"c"), 1)];
        let (l, zs) = terrain::layers::write_layer_bundle(&mut out, "ov-whs", "mvt", true, tiles).unwrap().unwrap();
        assert_eq!((l.as_str(), zs), ("layers/ov-whs/all", (1, 10)));
        let mut files = Vec::new();
        for (x, y) in [(9u32, 20u32), (10, 20)] {
            let p = root.join(format!("scratch/m-{x}-{y}.sect"));
            let w = store::sect::SectWriter::create(&p, serde_json::json!({"tile": format!("6/{x}/{y}")})).unwrap();
            w.finish().unwrap();
            files.push((6, x, y, p));
        }
        let meta = serde_json::json!({"bundle": "markdata"});
        assert!(terrain::layers::write_file_bundle(&mut out, codecs::marks::MARKDATA_BUNDLE, meta, files).unwrap());
        out.save().unwrap();
        run_catalogue(root, false);
        let check = || {
            let c = publish_posted(root);
            c.validate().unwrap();
            let l = &c.layers["ov-whs"];
            assert_eq!(l.root.as_deref(), Some("layers/ov-whs/all"));
            assert_eq!(
                l.lo.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>(),
                [("3/1/2", "layers/ov-whs/all")]
            );
            assert_eq!(
                l.hi.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>(),
                [("6/9/20", "layers/ov-whs/all")]
            );
            assert_eq!(
                c.markdata.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>(),
                [("6/10/20", "markdata/all"), ("6/9/20", "markdata/all")]
            );
            c
        };
        let first = check();
        // The bundles gone from the NAS: the next map (another file new) names them as the map did,
        // its sizes the map's.
        for l in ["layers/ov-whs/all", "markdata/all"] {
            std::fs::remove_file(root.join(first.content(l).unwrap())).unwrap();
        }
        let mut out =
            buildstore::out::Out::unbound(&store::nasfs::NasRoot::local_for_test(root), &root.join("scratch")).unwrap();
        out.put_bytes("layers/roads/hi/6-1-1", "pack", b"new").unwrap();
        out.save().unwrap();
        let second = run_catalogue(root, false);
        assert_eq!(second.stated, 0);
        assert_eq!(check().n, 2);
    }

    #[test]
    fn a_catalogue_says_what_it_did_once_written() {
        jobrt::timings::start("catalog");
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::create_dir_all(root.join("state/build")).unwrap();
        std::fs::create_dir_all(root.join("inputs/regions")).unwrap();
        let mut m = std::collections::BTreeMap::new();
        ::inputs::inputs::regions::accept_fixture(
            &store::nasfs::NasRoot::local_for_test(root),
            root.into(),
            &[],
            &mut m,
        );
        let mut put = |logical: &str, bytes: &[u8]| {
            let name =
                store::naming::content_name(logical, &format!("{:016x}", bytes.len() * 7 + logical.len()), "pack");
            std::fs::create_dir_all(root.join(&name).parent().unwrap()).unwrap();
            std::fs::write(root.join(&name), bytes).unwrap();
            m.insert(logical.to_string(), name);
            std::fs::write(root.join("state/build/manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        };
        for i in 0..40 {
            put(&format!("layers/roads/hi/6-2-{i}"), format!("tile {i}").as_bytes());
        }
        // (What a catalogue says of itself, agentcore::pubtimes::CatalogueStats: the files it
        // stat'ed, those neither the records nor the map size, and its phases once written.)
        let first = run_catalogue(root, false);
        publish_posted(root);
        assert_eq!(first.n, 1);
        assert_eq!(first.stated, first.files, "written by hand: no sizes recorded");
        put("layers/roads/hi/6-1-3", b"three");
        let second = run_catalogue(root, false);
        assert_eq!((second.n, second.stated, second.files), (2, 1, first.files + 1));
        let written = second.phases.iter().find(|(p, _)| p == "writing the catalog").expect("the write's phase");
        assert!(written.1 > 0.0, "{:?}", second.phases);
        let line = second.line();
        assert_eq!(agentcore::pubtimes::CatalogueStats::from_log(&line), Some(second));
    }

    #[test]
    fn catalogue_times_both_ways() {
        for t in ["2026-10-05T03:55:11Z", "2024-02-29T23:59:59Z", "1970-01-01T00:00:00Z", "2000-03-01T12:00:00Z"] {
            assert_eq!(super::utc(super::epoch_of(t).unwrap()), t);
        }
        assert_eq!(super::epoch_of("1970-01-02T00:00:01Z"), Some(86401));
        assert_eq!(super::epoch_of("2026-10-05 03:55:11"), None);
    }

    #[test]
    fn a_boxs_canopy_files() {
        // Z6 tile 6/20/22 grown by its margin (New Brunswick): one 10° square, its three files.
        let b = roadcore::geo::tile_box_grown(6, 20, 22, roads::staging::MARGIN_KM);
        assert_eq!(
            super::canopy_files(b),
            ["median", "p95", "cover5m"].map(|s| format!("meta_chm_lat=50.0_lon=-70.0_{s}.tif"))
        );
        // A box across 50° N and 0° E: four squares.
        let names = super::canopy_files([-0.5, 49.5, 0.5, 50.5]);
        assert_eq!(names.len(), 12);
        for (top, left) in [(50, -10), (60, -10), (50, 0), (60, 0)] {
            assert!(names.contains(&format!("meta_chm_lat={top}.0_lon={left}.0_p95.tif")), "{top} {left}: {names:?}");
        }
    }

    /// The road → z6 tiles index from the z6 tiles' road ids (a z6 tile built before them: its road
    /// values), reading only the lists changed since the index before: the same index as one made
    /// from every list.
    #[test]
    fn the_road_index_reads_only_the_lists_changed() {
        use codecs::legacy::RoadRec;
        use codecs::tile::TileId;
        let rec = |road: u64| RoadRec { road, len: 1.0, offset: 0.0, dir: 0, _pad: [0; 7] };
        let (a, b, c) =
            (TileId::parse("6/1/1").unwrap(), TileId::parse("6/1/2").unwrap(), TileId::parse("6/1/3").unwrap());
        // (a built before the road ids: its road values alone; b and c with theirs.)
        let fill = |out: &mut buildstore::out::Out, c_roads: &[RoadRec]| {
            super::put_roads(out, a, &[rec(5), rec(1), rec(5)]).unwrap();
            for (u, rs) in [(b, &[rec(1), rec(2)][..]), (c, c_roads)] {
                super::put_roads(out, u, rs).unwrap();
                super::put_road_ids(out, u, rs).unwrap();
            }
        };
        let pairs = |out: &buildstore::out::Out| -> Vec<u64> {
            let f = out.path(out.get("global/roadunits").unwrap()).open_plain().unwrap();
            store::sect::SectReader::open(f).unwrap().read_pod("pairs").unwrap()
        };
        let flat = |v: &[(u64, u64)]| v.iter().flat_map(|&(r, u)| [r, u]).collect::<Vec<_>>();
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let mut out =
            buildstore::out::Out::unbound(&store::nasfs::NasRoot::local_for_test(root), &root.join("scratch")).unwrap();
        fill(&mut out, &[rec(3)]);
        super::roadunits(&mut out).unwrap();
        let (ka, kb, kc) = (a.key(), b.key(), c.key());
        let mut want = vec![(1, ka), (1, kb), (2, kb), (3, kc), (5, ka)];
        want.sort_unstable();
        assert_eq!(pairs(&out), flat(&want));
        // c's list changed, a's and b's files gone from the NAS: only c's is read.
        for l in ["global/roads/6-1-1", "global/roadids/6-1-2"] {
            (out.path(out.get(l).unwrap())).remove_file().unwrap();
        }
        super::put_road_ids(&mut out, c, &[rec(4)]).unwrap();
        super::roadunits(&mut out).unwrap();
        let mut want: Vec<(u64, u64)> = want.into_iter().map(|p| if p.1 == kc { (4, kc) } else { p }).collect();
        want.sort_unstable();
        assert_eq!(pairs(&out), flat(&want));
        // Made afresh from every list: the same file.
        let fresh = tempfile::tempdir().unwrap();
        let mut o2 = buildstore::out::Out::unbound(
            &store::nasfs::NasRoot::local_for_test(fresh.path()),
            &fresh.path().join("scratch"),
        )
        .unwrap();
        fill(&mut o2, &[rec(4)]);
        super::roadunits(&mut o2).unwrap();
        assert_eq!(o2.get("global/roadunits"), out.get("global/roadunits"));
    }
}
