# The pipeline: one shape for every step

How the build is described, so that a few concepts read the whole of it: every step is one row of
one table, every job is a step over targets, every text about a step is templated from its row,
and the build page, the menu bar and `scenic status` show the same checklist of stages and steps.
What each step does in detail is `docs/steps.md`; how jobs are placed on Macs, `docs/pool.md`;
tasks for any worker, `docs/coordinator.md`.

## 1. The concepts

| Concept | What it is | Where |
|---|---|---|
| **step** | one kind of work, described by one row of the steps table | `crate::agent::steps::TABLE` |
| **target** | what one run of a step is for: a z6 tile, a z3 tile, an input, the world (`scope`) | the plan (`agent::jobs::Work`, a job's record) |
| **z6 tile** | the build's working grid: most per-tile steps (terrain-hi, slope-hi, trees, `unit`, …) make a z6 tile's files at a time; `6/x/y`, named `6-x-y` in files | `Scope::Z6` |
| **z10 tile** | 16 × 16 per z6 tile: a deep pack's (the terrain's and the slope's past z12: terrain-deep, slope-deep); `10/x/y`, `10-x-y` | `Scope::Z10` |
| **z3 tile** | 8 × 8 z6 tiles: the zoomed-out levels (the `…-lo` steps) are assembled per z3 tile; `3/x/y`, `3-x-y` | `Scope::Z3` |
| **z8 tile** | 4 × 4 per z6 tile: the 3D buildings' tasks (`bldtile`), tree cover's blocks and terrain's subtrees are made per z8 tile; the terrain's deep levels are planned over theirs | `bld::task`, docs/coordinator.md §3 |
| **area** | geography only: a polygon or map feature (a region's outline, protected and heritage areas, the area overlays, a rule's areas), never a grid tile; a number is a *size* (km²) | |
| **key** | a target's version and inputs by content; a target is done when its record's key is the plan's | the records' `keys` (`Records::keys`, docs/steps.md §12) |
| **job** | a step over a batch of its targets, run on one Mac | `agent::jobs::JobSpec` |
| **task** | a pure piece a running job offers any worker, described as a step is | `steps::TASKS`, coordinator.md §3 |
| **record** | what a job's hand-off puts in the records, within its step's write-set | the manifest and jobs (pool.md §7.3) |
| **stage** | a group of steps in the build's order: the checklist's lines, the page's cards and colours | `steps::STAGES` |

## 2. A step's row

Every row has the same fields. Still kept outside the table (docs/consistency-report.md F15,
open): the lead's steps (`every::LEAD_ONLY`), the worldwide targets (`every::names_target`), the
NAS-loading, quiet and halo steps (`coord::sched::NAS_STEPS`, `budget::nas::QUIET_STEPS`,
`needs::HALO_STEPS`) and the resumable ones (`resume::RESUMABLE`).

| Field | Meaning | Values |
|---|---|---|
| `id` (`name`) | the stored name: in the records, the hand-offs, the leases, the timings, the floors, the `work/` paths; and the name every reader shows (task #659: no display names, the build page's, the menu bar's and `scenic status`' alike); renamed only with its old name read as the new (§3) | `unit`, `terrain-lo`, … |
| `does` | one sentence: what it makes from what | |
| `kind` | where its output goes | `fetch` (`sources/`, from outside), `derive` (`work/`, `global/`: what other steps read), `pack` (what the map serves), `publish` (a map update), `keep` (checks, lists, removals, backups) |
| `scope` | what one target is, and the noun its targets are counted in | `world` (one target: a run), z3 tile, z6 tile, `input` (an inputs folder); a task's `task`. Counted in "z3 tiles", "z6 tiles", … (`Scope::noun`); sent as `scope` `area` and `tile` by `/api/steps` (`Scope`'s serde names, its only reader the build page), read as `z3` and `z6` too (task #858; planned: sent as `z3` and `z6` once no page reading only the old names can be served) |
| `stage` | its stage | `pass`, `sites`, `terrain`, `slope`, `trees`, `depth`, `roads`, `tiles`, `finish`, `trains`, `landmarks`, `buildings`, `publish`, `upkeep` |
| `place` | which Mac runs it: derived from the pool's rules (`agent::every::offered`), not kept | `any` (any member whose measured room fits), `lead` |
| `reads` | what one target reads of other tiled steps' targets, and the waiting note said while one is left (`steps::Reads`, task #864): the planner offers a target once none it reads is left, the forecast's waits and `after` arrows and the page's notes derive from it alike. Declared for terrain-lo, slope-deep, slope-hi, slope-lo, trees-lo and unit (the roads: the terrain packs over their tile + `staging::MARGIN_KM`; each checked against its key's inputs where its key names them); a world step's waits are its own plan's. Planned (task #879, docs/readiness.md): every step's waits and key derived from one declaration | slope-deep `10/x/y`: terrain-deep of it and its edge neighbours |
| `key_versions` | for a step whose key is made outside the table (its key isn't derived from its reads), the code versions that key names, read with `versions` for its cost version alone. Its cost version (`steps::cost_version`, `coord::cost_version`): the way it runs now, as far as its memory and time go, derived as a hash of its `versions` and `key_versions` lines, so a change that builds its targets again has its costs and floors learned again, its own alone; costs and floors of another way count for nothing; never a build key (docs/pool.md §7.7, One model per step) | `pack` `PACK_V`, `lo` `LO_V`, `lakefill` `LAKEFILL_V`, `names-todo` `namestodo::VERSION`, `regions-extract` `extract::VERSION`; none for the rest; a step declaring neither has cost version 0 |
| `memory_v` | its memory's version: raised with a change that moves its memory or time and not its outputs, folded into its cost version (the line `v memory <n>`), so its costs and floors are learned again with no target built again; never a build key | 0 (none) for every step but `unit`'s, 1 (task #1263) |
| resources | whether members take it and at what rank (`shared`), a whole-build run alone (`alone`), whether it keeps the pass's answers (`answered`), its write-set (`writes`). The rest is measured, not kept: each target's memory, disk, cores, time and NAS rate by the step's model (`needs::Book`), targets per job (the batch length: `coord::sched::Sched::batch_len`, pool.md §7.7), and whether a job runs with others on a Mac (packing, by those measures) | pool.md §7.2, §7.7 |

Stages, steps, tasks, jobs, targets, parts and phases have no display names: each is said by the
name the code gives it (a stage's `id`, a step's `id`, a job's id: its step and first target, a
target's name, a part's or phase's words as the job emits them). Every text about a step is
templated from its row (its `id`, `steps::said`, `counted`):

| Text | Template | Example |
|---|---|---|
| a job's name (agent, menu bar) | `{id}: {n} {noun}s`; a worldwide step `{id}` | "terrain-hi: 8 z6 tiles", "outlines" |
| a job's name (the build page) | its id: `{id} {first target}`; a worldwide step `{id}` | "terrain-deep 10/259/338", "outlines" |
| a checklist count | `{done} of {total} {noun}s` (thousands grouped; the done that made nothing for the map, and those with no data and not run, apart), `{left} {noun}s left`, "done", "to come" (not sized yet): served as `counts`/`count` and `finished` (progress::Line::said), printed as is by the menu bar and the page | "156 of 284 z6 tiles", "7,837 of 7,849 z10 tiles (6,814 with nothing to publish)" |
| a step waiting | `{id}: {why}` | "lakefill: failed 3 times in a row: …" |
| an event | `{who} finished {job's name} in {time}` | "m4 finished unit 6/33/22 (unit: 6 z6 tiles) in 10 min" |

The build page, the menu bar and `scenic status` have no words of their own for a step: the page
reads the table from the coordinator (`POST /api/steps`: every row and the stages), `scenic
steps` prints it.

## 3. The table

Ids are the stored names, kept as they are: a rename would call every record of the step stale
(its records, hand-offs, timings, floors and `work/` paths all carry it), for nothing people
see. A test pins them (`steps::tests::the_ids_are_the_stored_names`). The one rename, task #639's
(the terrain's and the slope's steps by the pack each makes: `terrain` → `terrain-hi`, `slope` →
`slope-hi`), keeps the old names readable: `pool::records::RENAMED` and `current` (a row looked up by
either name, a hand-off's done targets recorded under the new one), and the
records' `terrain` and `slope` keys read as `terrain_hi` and `slope_hi` (`jobs.json`); the `work/`
paths (`terrain-mid`, `slope-mid`) and a mid's `step` field keep the old names. Place: any member
(⇄) or the lead.

| Stage | Step | kind | each target | place |
|---|---|---|---|---|
| `pass` | `osm-pass` | derive | the world | lead |
| | `planet-fetch` | fetch | the world | lead |
| | `pass-sets` | derive | the world | lead |
| | `outlines` | derive | the world | lead |
| | `trailends` | derive | the world | lead |
| | `reach` | derive | the world | lead |
| | `buildings` | fetch | the world | lead |
| | `summits` | derive | the world | lead |
| | `labels` | pack | the world | lead |
| | `polar-points` | pack | the world | lead |
| | `lakefill` | derive | the world | lead |
| | `water` | pack | the world | lead |
| | `spoken` | derive | the world | lead |
| | `regions-extract` | derive | the world | lead |
| | `regions-land` | derive | the world | lead |
| `sites` | `heritage-sites` | derive | the world | lead |
| `terrain` | `terrain-water` | derive | the world | lead |
| | `pyramids-fill` | fetch | a z6 tile | lead |
| | `terrain-hi` | pack | a z6 tile | ⇄ |
| | `terrain-deep` | pack | a z10 tile | ⇄ |
| | `terrain-lo` | pack | a z3 tile | ⇄ |
| | `terrain-root` | pack | the world | lead |
| | `polar-terrain` | pack | a polar block | ⇄ |
| | `terrainsub` (task) | | a task of `terrain-hi` | ⇄ |
| `slope` | `slope-deep` | pack | a z10 tile | ⇄ |
| | `slope-hi` | pack | a z6 tile | ⇄ |
| | `slope-lo` | pack | a z3 tile | ⇄ |
| | `polar-slope` | pack | a polar block | ⇄ |
| | `polar-root` | pack | the world | lead |
| `trees` | `trees` | pack | a z6 tile | ⇄ |
| | `trees-lo` | pack | a z3 tile | ⇄ |
| | `treeblock` (task) | | a task of `trees` | ⇄ |
| `depth` | `lake-depth` | derive | a z6 tile | ⇄ |
| | `depth` | pack | a z6 tile | ⇄ |
| | `depth-lo` | pack | a z3 tile | ⇄ |
| | `depth-root` | pack | the world | lead |
| `roads` | `unit` | pack | a z6 tile | ⇄ |
| | `tail` (task) | | a task of `unit` | ⇄ |
| `tiles` | `pack` | pack | a z6 tile | ⇄ |
| | `lo` | pack | a z3 tile | ⇄ |
| `finish` | `prune` | keep | the world | lead |
| | `roadunits` | derive | the world | lead |
| | `stations` | pack | the world | lead |
| | `ferries` | pack | the world | lead |
| | `slope-root` | pack | the world | lead |
| | `available` | pack | the world | lead |
| | `region-tiles` | pack | the world | lead |
| `trains` | `rail-feeds` | fetch | the world | lead |
| | `rail` | derive | the world | lead |
| `landmarks` | `pois` | derive | a z6 tile | ⇄ |
| | `peaks` | derive | a z6 tile | ⇄ |
| | `items` | fetch | the world | lead |
| | `heritage` | derive | the world | lead |
| | `marks` | pack | the world | lead |
| | `overlays` | pack | the world | lead |
| `buildings` | `bld-fetch` | fetch | the world | lead |
| | `bldprep` | derive | a z6 tile | ⇄ |
| | `bldtiles` | pack | a z6 tile | ⇄ |
| | `bldfield-lo` | pack | a z3 tile | ⇄ |
| | `bldtile` (task) | | a task of `bldtiles` | ⇄ |
| `publish` | `catalog` | publish | the world | lead |
| | `catalog-held` | publish | the world | lead |
| `upkeep` | `inputs` | keep | an input | lead |
| | `names-todo` | keep | the world | ⇄ |
| | `timetables-todo` | keep | the world | ⇄ |
| | `gc` | keep | the world | lead |
| | `redo` | keep | the world | lead |
| | `backup` | keep | the world | lead |

Updating the map has no lane of its own: it goes per z6 tile (docs/building.md §2, Updating the map), and the
forecast marks each region where it's all on the map (`map_at`).

## 4. The checklist

The agent's status carries the build to the end as a line per stage (`agent::progress::Line`), each
with an item per step counted (`agent::progress::Item`: its step and noun, and its targets
`done` of `total`, or `left` (a worldwide step's run: 1 or 0; a chain step's: the targets of its
works to come), or neither while it can't be sized yet, "to come"). A line names every step of its
stage (`steps`); its own `done` and `total` count the items of one noun (its `unit` field: the first sized
item's), never z6 and z3 tiles as one, and its `left` every item's targets left (none while an item
isn't sized); its counts in words are a noun at a time ("398 of 398 z6 tiles · 18 of 18 z3 tiles", "2
runs left": `Line::counts`, said the same by the page and the menu bar); then its jobs to come in
order (`next`), why it waits or which Mac is on it (`note`), and which of its steps any member may
take (`shared`). `agent::build::fold` makes the lines from the items; the planet's and its
worldwide steps' items are the agent's own (`Planner::checklist`), the regions' `build::checklist`'s, made
with each plan from the keys it worked out (`seam::Planned::checklist`, one `build::KeyMemo`): so it is as fresh as the plan (a job's end
kicks one), and while no plan gets as far as the regions' work (records or coverage unreadable, the
pass's outlines being assembled) the checklist has the pass's lines alone.
A step with a job running, on any Mac, is never done (`Line::under_way`).
The landmarks' heritage details, points and overlays are sized as the planner decides them
(`landmarks_work`, `marks_ready`), not after the chain's candidates, peaks and items: a run left
while what they read isn't all built or their key isn't recorded.

The same lines are shown three ways, each the same shape: the build page's stage cards (§5), the
menu bar's menu (`tools/status`: "To the end", a line per stage with its counts, under it a line
per step with its count, then its jobs to come; its panel is the page itself), and `scenic status`'s
"To the end" (the same lines, a step's place marked ⇄).

## 5. The build page

`web/buildpage/` (coordinator.md §7). One rule: an element is a card or a row of the same cells as its
kind's others, with templated words.

The shell (task #685): a header kept at the top (the title, the verdict, Pause, Freeze or Resume),
then two panels side by side, the world map on the left and the tabs on the right (their bar,
then the tab), split by a bar to drag (1:1 at first; the arrow keys step it, a double click puts
it back; this browser's own, kept), each scrolling on its own while the page doesn't; and a footer
fixed at the bottom (the charts' range, the Live dot). Under 720 px the panels stack, the map
first, and the page scrolls; what's in the tabs' panel lays out by the panel's width
(`@container tabs`), so one dragged narrow beside the map reads as a phone's. A tab per part, in
this order, chosen by the address's `#hash` (`#overview`, `#jobs`, `#machines`, `#nas`,
`#regions`, `#inputs`, `#activity`, `#details`, `#device`; none or another: Overview), so a
link or a reload opens the same tab; an alert links to the tab that says more (a held change: Inputs).
Each answer of the build's (`/api/swarm`, every 10 s) renders the header, the map and the tab
shown; another tab is made as it's opened (task #793). What's worked out from the answers is kept
while its inputs are the same: the map's queued and finished tiles, their counts and cards (made
again when the queue, the history's ends, the keys' built tiles, the last map update, the Macs or
the running tiles' keys change, or the 6 h window passes an end), the map's legend (while what it
says is the same), the schedule's week of past jobs and their packing (while the history and the
zoom are); the running tiles are worked out each time, and the map is drawn again only when what
it shows changes. A tile's card says its times as of the last render.

Progress is the work left in the queue, never a share of a whole (no percentage, no "x of y" for
the build): a build has no definite start, its keys invalidate and the map is updated as it goes.
The Jobs tab's stages are the one exception.

- **Header's verdict:** one sentence (paused, out of touch or idle; the queue's finish, done ≈), the
  pause controls: Pause at a safe point (each job stops at its next safe point), Freeze now (each job frozen where it
  is), Resume. Each press opens a small confirmation card (Cancel, or the ask); the confirmed button shows pending
  (its words, every control disabled) and the page asks the build's state each second, up to 60 s, until it says what
  was asked. The sentence is always the state as the build reports it.
- **Footer:** the range the Machines tab's live charts show (1, 5, 10 or 30 min, 1, 2, 6, 24 or 72 h, or 7 days, its time words then every two days; this browser's own,
  kept); the Live dot, green and blinking while the
  build's state answered in the last 30 s, else Stale with the time of the last answer.
- **Overview tab:** the alerts (full width, each linking to the tab that says more), then the
  overview: the work left in the queue (the forecast's steps' `work_s`) and its finish (done ≈, a
  best case: each Mac at its quietest sustained state over the last 48 h),
  the stages with work left as a coloured strip, each its share of the queue (each segment with
  the stage's card on hover, pinned on click or tap: its work left and finish, no counts of a
  whole), the tiles queued, in progress and not yet on the map (the map's, every member's), the
  stages under way; two numbers that aren't a step's (the last map update: its time, how long ago,
  its number and kind (with the low zooms or map tiles only); the next map update ≈ and the map
  tiles to draw; each Mac by name, a line each, with its jobs, idle or out of touch).
- **World map** (`worldmap.js`, the left panel; a canvas in Web Mercator, the world 0–1000 each
  way, as tall as the panel leaves it): the z3 grid (z6's too once its cells are 24 px), opening on
  and zoomed out at most to the whole square (its side the box's shorter one); one rule for every
  pan and zoom input (`constrain`, #865): on each axis by itself the map no bigger than the box is
  centred and fixed, a bigger one pans with its edges kept outside the box, a crosshair over it, the countries (`countries.json`) and large lakes as the sea (`lakes.json`),
  the regions' outlines (`/api/regions`) coloured by state (on the map or done, building, to
  come). The tiles (`sums.js` mapTiles), each keyed by its step and tile ("<step> z/x/y"), in its
  stage's colour, a state each (`sums.js` runningState, finishedState):
  - **queued** (task #685): every tile the lead's last forecast places, on any Mac (`sums.js`
    queuedTiles from `/api/tocome`, asked once a forecast, pool.md §10; a forecast cut at its
    budget, those it placed), and a running job's tiles not begun: faint under a dotted outline;
  - **in progress**: each running job's target tiles (the history's start or lease event, else the
    tiles its id or words name: `sums.js` targetsOf), outlined, filled as far as done (`sums.js`
    runningTiles: from the job's `live`, its targets done taken as the first of its list and the
    one under way at its time so far against the step's `each_s`, under 95%; where `live` is
    missing, the job's progress spread over its tiles);
  - **completed, not yet on the map** and **on the map** (the states `completed` and `published`): the finished tiles (`sums.js`
    finishedTiles, #674: every tile the build's keys record as built, `/api/built`, and those the
    history's ends held finished in the Jobs tab's past window, not merged into the keys yet; its
    time and Mac the last end held for it). Every step making what the map serves (its kind
    `Pack`) tells its files by name (`agent::steps::output_names`: deep, hi, lo, trees, depth,
    buildings, unit, pack and lo's map tiles, the roots), and a tile of one is published while
    the latest map names one of its outputs and has each with the file the build has
    (`/api/built`'s `published`, #866: a batch deleting its entry ends a tile's time on the map
    whatever map named it before; a tile built again with new files is still to publish), else
    completed; one before the catalogues are read, or ended after the records read were saved
    (`/api/built`'s `saved`), is completed too (until its answer names a map update the page asks
    `/api/built` again in 3 s, each wait twice the last, up to the minute).
    The steps that publish nothing (`/api/built`'s `no_map`, from the steps' kinds: the derive and
    fetch steps' work files, bldprep, lake-depth, peaks, pois, pyramids-fill) have no finished
    tiles on the map, in its totals or in its legend's counts; their queued and running tiles are
    drawn as any other.
    Completed pale under a dashed outline, each fading in as it comes. An end for a tile whose
    record is a drop's none key (`/api/built`'s `dropped`, ended by when the keys were read) is
    the drop run's: not drawn at all (Alaska's deep drops of 29 Oct had been
    drawn as published from their job ends). Tiles on the map are drawn
    only while a step or stage is soloed, by when a map update last changed each (#833).
  - **built, nothing for the map** (#839): a finished tile whose job made no file for the map (a
    deep tile with no fine data there: its run finds none in its presence grids, logs "nothing
    stored, no pack" and is recorded done), told by `/api/built`'s `empty`, as no map will name
    it. Hidden until toggled on in the legend (counted
    there all the same, not in a step's count), then barely tinted under a hairline; its card says
    no files were made. The checklist counts them apart: "7,837 z10 tiles done (6,814 with
    nothing for the map)", on the page and in `scenic status`. A deep tile the plan knows has no
    fine data (#842: its sources' hollow tiles, docs/steps.md §2) isn't run at all: no record, so
    the map draws nothing there; the checklist counts it done and says it apart ("…; 306 with no
    data, not run"). One an earlier run left outputs of is dropped once its key moves (#1087): a
    drop's record, not drawn either, then counted the same.
  A tile in two of them is the running one, else the queued one: built before and to be built
  again, its finished tile isn't drawn. It was on the map before (sums.js publishedBefore) when a
  map update kept changed its step's own output there (#994: `/api/catalogs`' `steps`, the last
  map update giving one of its names or a new file of it), record or not; for a step whose files
  those times don't tell by name (a root's, its one tile at z0), its tile's last map update (any
  step's files there), counted only when its step's key records it built (current or not, or an
  end held names it); a step that publishes nothing never was. A solo then draws the queued tile in that map update's
  age colour, fainter than one on the map, under its dotted queued outline, and its card says when
  it was last on the map. Nothing new is in the status for it: `/api/built` and `/api/catalogs`
  hold both (the page asks `/api/built` again within seconds, then less often, while the agent's
  first read is under way). Steps at one spot
  (slope and roads on 6/57/16) are entries of their own, drawn across the whole square as
  diagonal stripes in each step's colour in turn, and each its own card in the stack.
  Its cards (drawn as the Jobs tab's) show the whole stack under
  the point, one after another under a line: every tile there at every zoom (the deepest first),
  then the one region there: the innermost (an island, not the waters round it; an enclave, not the
  country round it: the smallest of those under the point, #831). A tile's card: its stage and state, its share done and phase, step, job, Mac,
  the degrees it covers, a minimap of it and half a tile around; a queued one's start and Mac
  ("to come at ≈ HH:MM on <Mac>"); a finished one's when and whether it's in the app; a soloed
  one on the map: its map's number and when. A region's: its folders, its download and tiles left (stat
  tiles), a bar of the build's stages (built solid, the one under way striped, to come faint),
  state, times, place in line, its work left by step (chips), its outline's recipe. Under a mouse
  the stack follows the pointer, every item in it outlined (the canvas's `data-outlined` counts
  them); a click or a tap pins it (the map takes its own clicks at their pointerup, never leaving
  them to the page: Mobile Safari, #615).
  Under it the legend: the regions by state and the tiles by state, counted (every member's, or
  the member chosen's), each a toggle showing or hiding its kind (off: struck and dimmed; hovered:
  the rest of the map faint); the tile levels by the packs the steps make (#659, `sums.js` LEVELS:
  `root` z0, `lo` z3, `hi` z6, `deep` z10, each with its outline's weight), toggles the same; and
  every step that draws tiles, by its id and counted (its tiles to build or put on the map), grouped by
  its stage (the stage's id first). A step's item **solos** it (#685): hovered by a mouse, that
  step's tiles alone are drawn while the pointer's on it; a click or a tap holds the solo until
  it's clicked again (a stage's item: its steps). Soloed, no other step's tiles show; the step's
  queued, in progress and completed tiles look as above, and its tiles on the map, the whole
  world's, are painted by when a map update last changed that step's own outputs there
  (`catalogues.js` stepPublishedAt, #994: `/api/catalogs`' `steps`, asked for as a solo first
  needs a step; a slope-deep pack published leaves terrain-deep's tile as old as it was). A step
  whose files those times don't tell by name (the roots, at z0; the steps that publish nothing
  have no tiles on the map) takes any step's time at its tile (publishedAt: the tile's own z3 or z6 time, a deeper tile's z6 one, the root's newest z3 one). Then "Show only
  for" one pool member (the tiles it ran, runs or will run: the history's ends, its running jobs
  and leases, the queue's placed on it).
  Then the **age controls** (`catalogues.js`, #629; top-level since #685, applying the same to
  whichever step is soloed): a pair of inputs setting the colour map's range (a ramp from deep blue,
  older, to light yellow, newer). Each takes a local date and time (`2026-10-23 14:05`, a date
  alone, "now") or a span (`48 hours`, `7 days`, `90 min`, `2 weeks`), the span in one of the two
  at a time, counted from the other: the left's always back (`-48 hours`), the right's always on
  (`+48 hours`); two times with the left the later swap as one is committed (Enter or leaving
  it); anything else is refused, said under them, the pair kept. Defaults: the left `-48 hours`,
  the right now at render (kept as "now", moving on with the clock, until another time is
  committed there). "Hide tiles outside the date range": unticked, those take the nearer end's
  colour; ticked, they aren't drawn. Then a timeline across the panel: every map update a mark (a batch
  of the map's log; a tall one the view's start, naming everything the map had), labelled "number · time" (with the date on the first labelled of a
  day) where the label fits (none overlapping, the latest first, the dated ones kept first), the
  range in its middle 80% and the tenth beyond it each side dimmed, a time axis under it (times
  of day up to two days, then days; local time, said once). Hovering a mark (a tap holds it,
  again lets it go) names the map update (number, time, its tiles) and lights its
  tiles on the map in magenta, apart from the ramp, solo or not, whatever the hide box: z6 tiles
  filled, z3 outlined. Its data: `/api/catalogs` (docs/pool.md §10), the map updates after the
  last the page has, every 30 s while the page is seen, every 2 s while the agent is reading. The
  sums (`parseWhen`, `commit`, `tileTimes`, `publishedAt`, `stepPublishedAt`, `paint`, `labelled`, the axis) are
  tested by web/test/catalogues.test.mjs.
  The view (states, areas, solo, member) and the age controls' range and hide box are this
  browser's own (localStorage). On a touch screen, zoomed out, a finger moves the map sideways
  only: up and down is the page's scroll. Moved by a drag, zoomed by a pinch (ctrl+wheel in
  Chrome, gesture events in Safari, two fingers on a touch screen), a double click, its +/− and
  whole-map buttons or the keyboard; a two-finger scroll moves it only once zoomed in. Jobs with no
  tile (a worldwide step's) are named under it. Drawn only when something it shows changes; a
  theme change redraws it and the minimaps shown.
- **Jobs tab, the schedule:** lanes grouped by Mac (its short name over a lane per slot, the lead
  first, a Mac gone after; beside the name the Machines tab's chips for what keeps it from work:
  paused or pausing (paused alone, `scenic pause --here`: the forecast gives it no lanes, the
  lead's own too while it still leads; its jobs from before the pause still show, and with no lanes in view its row stays, chips
  only), out of touch, on battery), each segment in its stage's colour (a `--st-<stage>` token in
  theme.css, a hue each in either theme): the jobs that ran (the history's job ends: a lead's
  `end` on its slot's lane, a worker's leased `done` or `fail`, which names no slot, on its Mac's
  first lane free by then; the history's whole seven days, read back from `/api/history` 5 000 events at a time, about 3.4 MB
  of JSON in four asks for a week's ~18 000 events, measured 23 Oct; runs of one step closer than
  a pixel at the view's zoom packed into one segment: `sums.js` pastRuns, packRuns, laneGroups, pastFrom, tested by
  tools/check/worksums.test.mjs). A Mac's lanes are one group whatever names its slots had: an
  older agent's "(second job)" is slot 2, and a name that starts a Mac's current one up to a "-"
  is that Mac (`sums.js` macSlot: macOS renamed "Mac-mini" to "Mac-mini-de-Brandon"; the history
  names no Mac otherwise). Failed ones outlined red, those running now (to the now line)
  and the forecast's to come, faint; a red now line capped by a dot labelled "now"; each region's mark where it's all on the map; a
  dense time axis (`chartmath.js` timeTicks, midnight a day's name); the pages' lane when a page
  helps. A timeline one moves (task #787, `timeline.js`; the view math in `sums.js` viewRange,
  viewZoom, viewPan): it opens 12 h either side of now, now in the middle, and moves with now; its
  domain is the history's seven days back to the forecast's end. Moved by a trackpad's two-finger
  drag sideways (an up or down one scrolls the panel), a mouse's drag, one finger sideways on a
  touch screen; zoomed by a trackpad's pinch (ctrl+wheel in Chrome, gesture events in Safari),
  Opt+wheel on a mouse, two fingers' pinch on a touch screen, about the pointer; 10 min at the
  narrowest. Each track is a canvas: its segments are data, those in view drawn on it once a frame
  as the view moves, so a pan or zoom lays nothing out (measured 26 Oct in Chrome, windowed at 120 Hz, a week with ~4,200 segments: a frame 8.3 ms median, 10 ms at the 95th percentile while a sideways wheel pans or a pinch zooms, under 1 ms of script; before, as each segment an element, 17–18 ms at the 95th). At its far left end an archive sign: older history is in the archive
  (`state/coord/history-archive`), not reachable from the page. A job that ran alone in its segment
  (not packed with others at the zoom) or one running is a link to its page (task #1105, below): a
  real `<a target="_blank">` laid over the segment under the pointer (a finger's tap too), so a
  click or a tap opens it in a new tab and Cmd-click, a middle click and the menu's copy work; a
  drag that starts on it still moves the view (the click after it is eaten). Its card says its job
  id. A job hovered: red square-cornered arrows from each forecast job it waits on and to each waiting on
  it (the forecast's jobs and their dependencies, `/api/tocome`'s `runs`, `jobs` and `deps`, job to job from the targets' readiness, task #879: a running job is
  its lane's first run of its step, that run's first job its time left, drawn as the running job
  to its forecast end, never as a job to come, task #863), and for a job that ran or one running, from each job that
  ran it waited on and to each that ran or runs waiting on it (its start's or lease's `after` in
  the history, task #791: per step its targets waited on in the forecast's dependencies, the job
  of that step that finished last; none on events before #791), and for a job to come from each
  finished job it waits on (`/api/tocome`'s `after`, drawn only when its `epoch` is the history's),
  everything else dimmed, its
  tiles lit on the map (only the map's lit tiles drawn again, once a frame); a legend item hovered (a stage, ran, failed, running, to come): its jobs
  at full strength and all their tiles lit on the map.
- **Jobs tab, the stages:** done and left of all the enabled regions' work (the one place the
  page counts a whole, task #685), in each step's noun (map tiles, z3 tiles, runs): a stage's line
  (mark, id, counts, bar), then a row per step (mark, id, ⇄ when any Mac may take it, "12 z6 tiles
  done · 468 left", bar), and under a step that ran in the footer's range ("Charts show the last
  6 h"), its **time breakdown** (task #844): a bar of its jobs' time by phase, those that ended in
  that range (the lead's `phase_times`, docs/pool.md §10, Time by phase; again as the range is
  picked), each part as wide as its share, coloured by what it waits on (NAS read or write, local
  disk, internet, CPU, a wait, mixed) and labelled where it has room, the time in no phase last and
  faint; a part hovered: its card (its share, the time summed and a job's, the jobs and how many
  failed, what it waits on, CPU over wall, the NAS's and the internet's bytes where counted, and a
  line on what it does: web/buildpage/sums.js `PHASE_ABOUT`, else its name and class). A step's card: done and left, what it makes, kind,
  where it runs, memory, its forecast; its time by phase as chips.
- **Cards:** everything in the Jobs tab has a card (#659: a head
  with the stage's swatch, a kicker ("terrain-hi · step", "terrain-deep · job under way", "stage")
  and the code's name as its title; a world map of a job's tiles, 190 px until pinned, then the
  card's width up to 1000 px; stat tiles; a bar; key–value rows; chips; a foot with its names;
  560 px wide, twice the map's cards): a job's (where, when, how long, how it went, its part,
  what's inside it; its targets as chips; the schedule's job cards are the map's width and layout, 280 px, #794), a step's (its targets done, what it makes, kind, where
  it runs, memory, its forecast and jobs; its time by phase as chips), a stage's (steps done, its
  counts, what it makes, work left, done ≈, now or next, its note; its steps as chips), shown on hover with a mouse or trackpad
  and pinned on a click or tap, refreshed with each render; not the schedule's, whose jobs are
  links (a tap on a segment of no page, one to come or several packed, shows its card as a hover's,
  gone with the next tap or scroll). A following card never catches the
  pointer (pointer-events none; placed beside the point, never over it) and goes as the pointer
  leaves what it's about (into anything else, off the map, out of the window). Every tooltip on the page
  (these cards, the map timeline's) has a slightly transparent background with a 6 px backdrop blur
  (`--tip-glass`, `-webkit-backdrop-filter` for Safari). A pinned card is
  modal (#627): a clear veil under it, not dimmed, takes every click and scroll behind it (the
  page doesn't scroll), a click on it only closing the card; the card itself scrolls and stays
  live. Escape or × close it too. A running job's card says what's inside it (the status's `jobs[].live`, docs/pool.md §10,
  Live: its phase and since when, its target under way against the step's `each_s`, its targets done, its NAS and internet
  bytes). No phase bars yet: they wait for the lead's measured phase shares (task #511).
- **A job's page** (task #1105; `job.html`, `job.js`, its sums `jobview.js` tested by
  web/test/jobview.test.mjs) at the build page's `job/<epoch>-<n>`: one job run, from the lead's
  `GET /api/job/<id>` (docs/formats.md, Job spans). A header (its name, outcome, id and Mac); a
  sidebar fixed at the left: its step (and stage), name and targets, its Mac and slot, its job id
  and lease (and how many times its run was held again under a new lease), the app its agent ran;
  threads granted, cores busy (CPU over wall) and peak memory (its timings' record, once it ends),
  what its Mac gave it (the record's `supply`, task #1418: the cores of each kind free of load
  outside the build, those kept for the owner and the build's, the memory available and its least
  over the floor, the NAS's answer time, the jobs' NAS throughput and the pool's with the NAS's
  busiest disk; `jobview.js` `supplyText`),
  the NAS weight it was granted under (its lease event's `nas_w`, a share of the NAS, and whether
  its targets' rates were measured, `jobview.js` `nasWeightText`; "not recorded" for a grant with
  the NAS budget off, or an older lead's); its start, how long it took, its outcome and why (its error, its agent's exit,
  the history's notes, a pause, spans cut); its figures (wall, CPU, cores busy, peak memory,
  threads, NAS and network waits) beside its step's medians over the lead's last 20 records of its
  kind (`/api/timings`, itself left out); the history's other runs of its targets (links) and the
  jobs beside it on its Mac. The main part: its spans on a timeline (`timeline.js`, the schedule's
  look and gestures, down to 2 ms; laid out by `runlanes.js`, the dev job dashboard's too: the flat
  spans' tree rebuilt by `parent`): the run, its main thread's phases by depth (a phase coloured by
  what it waited on most: the NAS, the network, the disk, other work, else its CPU; cut ones
  outlined red, running ones bright to the now line), each other thread's spans; its waits as
  intervals, a lane a kind; its markers (its leases, a lease after the first its run held again: a
  lapse, a restart or a take-over; retries, safe points, pauses, its end and its agent's exit); its
  log's lines, a mark each; its Mac's CPU (the build's and the rest's cores, of its cores), memory,
  NAS and network traffic as stacked charts from that Mac's `/api/live` (its live store's ring
  that covers it: a point a second within the hour, every 10 s within the day, coarser to seven
  days; past that "not kept"; the lead's own port, another Mac's at its addresses), and the other
  jobs on its Mac meanwhile (links to their pages). A card on hover (a chart's: its values at the
  pointer). A span clicked: it and what it's in and under lit, its log lines under the timeline (a
  log mark clicked: its line); the log in full otherwise (4,000 lines, then "show all"), its middle
  left out said. Times as T+ since its start (`T+05:01.158`: hours only for a run an hour long,
  milliseconds once the axis's step is under a second), or the device's clock (the date as a run
  crosses midnight, a midnight on the axis named), by the fixed footer's button, kept in this
  browser (`localStorage` `job-times`). A job still running: asked again every 5 s (its spans
  come with its Mac's beats), its Mac's measures every 15 s, the view kept whole as it grows unless
  zoomed. A job with no spans (`legacy`: from before them, an older app's, or kept by an earlier
  lead): said in place of the timeline, the sidebar as far as its history and record have it.
- **Machines:** a card per Mac, one under the other at every width (the pool's cards too): name, role, app, state, heard from;
  a chip "loop stuck 6 min, in <phase>" while its status's `loop_age_s` is past its `loop_stuck_s` (the
  agent's `beat::LOOP_STUCK`, which its plan's stall log goes by too; the age, the round's or a running plan's, the older, counted on from the status's `beat`; task #899; an agent that doesn't say both:
  none), also among the Overview's alerts; a block per running
  job by its slot, about that job alone (name, progress in words, running since, memory; frozen or stuck; Cancel);
  its memory against its floor; its speed (task #1418: the lead's `speeds`, docs/pool.md §10, Each
  Mac's speed; `words.js` `speedWords`, tested by web/test/words.test.mjs): the instructions a
  second of a performance core's CPU and of an efficiency core's, over how many steps (fitted with
  the Macs of its group, named, or its own where it shares none) and clean runs, the steps on hover; none until the lead has measured it;
  then **Live** (`live.js`): the Mac's own `/api/live`, asked every 1.5 s while the tab is shown
  (the footer's range, then the points since), drawn by `chart.js` (its sums in `chartmath.js`,
  tested by web/test/chartmath.test.mjs): each core's
  share busy now (bars, the efficiency and performance groups named: `cores_now`); four transfer
  charts (the jobs' NAS reads and writes, the internet in and out, each its last minute's mean
  said; each with a second line, thin and dashed, on its own scale in a 40 px gutter at the right,
  its 0 and top and its unit once between them, in its colour: `nas_files_s` and `nas_creates_s` as
  files/s, `net_req_s` on both internet charts as req/s; task #620); then a chart a measure. Each row is its name over its figures in a
  150 px column, its chart beside (the scale's 0, half and top in a 58 px gutter, a 40 px one at the right in every chart, the time under it
  as time ago, limits dashed in the warning's colour, the newest point a dot): CPU use (the build's and the rest's,
  stacked, against the Mac's cores and the cores the build may use now; P and E said), the load
  (against the cores; what waits for a core said), memory in use (the Mac's less what's available; the build's and the rest's, stacked, in
  GB, against the memory floor's line: use past it leaves less than the floor available; what's
  available and the floor said), its pressure (100 % less memory free, the line coloured by
  macOS's level, 50 % and 80 % dashed; the memory compressed said; what the memory guard last did,
  its status's `memory.last`, marked and said while in the range), the swap (GB), the disk's free space (against the room
  target; the disk's size and the jobs' reservations said), its writes, the battery (shaded while on mains), the NAS's answer time with the calls in flight and missed, the
  heat (macOS's thermal state, nominal to critical), and
  whether the owner is using the Mac (shaded while so; how long since a touch). What the agent's
  loop reads (power, idleness, the limits) is said while under 15 min old. Each chart (chart.js):
  at most five times under it, its scale's numbers with the unit once beside them (words for the
  heat and the owner's use), each limit a boxed tag on its dashed line. A settable limit (the
  build's cores, the memory floor, the room target) is set on its chart:
  its line or tag dragged up or down (a mouse at once; a touch after a long press
  on the tag) previews the value snapped to whole cores, 1 GB or 5 GB, within what
  agent/settings.rs takes (cores 1 to the Mac's, the memory floor 1 GB to under the Mac's, room 1 GB
  to under its disk), and sets it on release through POST /api/settings, as the Settings
  rows do (Escape cancels); its ✎ opens a small editor on the chart (a number, Set, Off, Cancel).
  Each Mac's lines set that Mac's. Set, a line holds the new value till the agent's loop reports it (15
  min at most). The Settings rows stay, for the keyboard. Gaps where the Mac was silent shaded faintly, and a footer with the range, the resolution and how long
  it was silent. What the lead offered a member is one line (its steps and the pieces it can
  take), the steps on a click. Pages one card.
- **The pool:** `pool.js`, under the machines (the Machines tab): each member's card with a
  Pause/Resume of its own (task #873): `POST /api/hold` to this page's agent, always with the member's id
  (its own set at once; another's written on the NAS as its hold, so one out of touch has it kept
  until it's back, said in the button's tip), and its hold's stage as its own status serves it,
  matched by member id, never by host (`Status::hold`: asked,
  pausing with its jobs named, paused, resuming; the button disabled while asked or resuming, and
  while a press is posted, 60 s at most).
- **Settings:** `settings.js`, under the pool (the Machines tab): a row per setting (its name, its
  value, who set it and when, a field with Set and Off) for the in-use share, memory floor and disk
  room target, a block per Mac named by its host (this page's own first; each other Mac's asked at
  its broker's address, as live.js asks `/api/live`), and the pool's NAS reserve once,
  through the first Mac that reaches the NAS (`/api/settings`, coordinator.md §7); read every 30 s while the
  Machines tab is shown, and after each Set or Off. Every control on the page (Pause, Freeze,
  Resume, the lead's, Accept, Cancel, Try again, the settings) works from any device.
- **NAS tab:** `nas.js`, every measure a chart over time (task #634), without a heading of its own (the tab names it):
  the Machines tab's rows (`live.js`'s `row` and `words`: its name, its figure at the base size
  with dim small lines under it, the chart beside; the same widths, `chart.js`, and the footer's
  range), one column, under a line saying the range, its resolution and when the NAS's capacity
  was last measured (the best of how many probes over the last day). From the lead's status
  (`nas`) and its `/api/live` answer, which `live.js` asks while the Machines or NAS tab is shown:
  **response time** (the lead's listing on its jobs' session, `nas_ms`, and its probe apart's read
  on its own ssh, `nas_apart_ms`; the server's name, protocol and free space,
  `nas.mount`), **requests waiting** (`pool_nas_calls`, every Mac's calls in flight, against
  `pool_nas_held_cap` dashed: the most the Macs hold past their deadline, their caps summed), **timed out** (`pool_nas_missed`, a minute; the range's count),
  **NAS budget** (`pool_nas_used_pct` filled, the weight the pool's jobs hold, against
  `pool_nas_window_pct`, the pacing's window, both shares of the NAS as probed; what its last
  reading did, `nas.pace.verdict`, why it held, `nas.pace.hold` (stale readings among them), and the
  least a paced job weighs, `nas.tuning.small`: docs/pool.md §7.7), **answers vs best**
  (`pool_nas_answer_x`, the counted Mac's ratio judged: one more than its answer time less its floor,
  over the least floor among those answering the same way (the second-highest with two Macs or
  more), and `pool_nas_apart_x`, its probe apart's ratio, judged or in shadow, against
  `nas.tuning.slow` and `nas.tuning.near` dashed; the Mac, its time
  and its floor, or that it misses its deadlines, and where it answered, its own ssh and how often
  or its jobs' SMB session, `nas.pace.counted`'s `apart_s`; undecidable said, `nas.pace.undecided`;
  its probe's ratio and best, judged or in shadow, cadence, connections and answers past their
  deadline, or why it's down, `nas.pace.probe_ratio` and `nas.pace.counted.probe`), **NAS disks busy** (`nas_disk_busy_pct` against the owner's target dashed),
  then the pool's use against the limits its probes give (`nas.limits`, dashed,
  with its share of each): **data moved** (`pool_nas_read_mbs` and `pool_nas_write_mbs` stacked),
  **files created**, **entries listed**, **files looked up** (`pool_nas_creates_s`,
  `pool_nas_listed_s`, `pool_nas_stats_s`), and **files opened** (`pool_nas_files_s`). The pool's
  series are the lead's alone, a point every 10 s. Each Mac's own NAS response, calls in flight
  and calls missed in the last minute are its Live block's NAS row. A measure missing, or a lead
  that doesn't answer, is said so, never drawn as zero.
- **Regions:** the regions' list in its box headed Regions, as tall as the panel (no map of its
  own: a row under the pointer lights its region on the left panel's map, #685). The list is
  virtual (only the rows in view are made) and ordered as the regions reach the map, A–Z or by most
  work left; found by name, id or any folder. A row per region: its folders and name, state, when
  it's done and all on the map, its work in time and download size, and a segmented bar, a
  segment named in it per stage that builds regions: built solid, the one under way striped, to
  come faint, each saying on hover its targets left (the lead's counts, `/api/regions` with
  `steps`, docs/pool.md §10, Regions: all less built, task #636; else the forecast's), never a
  share. Above, what's left in all regions by step, summed in the page (sums.js `stepTotals`). Its
  card (also in the map's stacks, as above).
- **Activity:** the hours, and a sentence per event. Below them,
  from every Mac's `/api/live` (`activity.js`, asked every 2 s while the tab shows; docs/pool.md
  §10, Live): the **file stream**, what each Mac is moving now, newest first (the NAS files its
  jobs opened to read or made, with their size and the open's or copy's time, and the internet
  transfers that ended, downloads and breaks), each Mac a chip in its colour on the page, and
  **internet by website**, a row per host: requests and MB a second over the last 30 s, the
  connections open now (those opened since each Mac's agent started on hover), retries and 429
  holds since then, the budget it is metered by, and its robots.txt: allowed or disallowed (with
  when it was read), not checked yet (a crawled host whose robots.txt is still to be read), or n/a (an
  API, a data download or a page read as a person would: no robots.txt applies), as the jobs told their Macs' proxies (the newest
  told). Not shown: a NAS read's MB/s (a read file's bytes aren't counted per file, so its line says its
  size and the open's time), and the tokens left in a budget's window (pool-wide, on the NAS; a
  Mac holds only its batch). Below 640 px a line's time is left out (it shows on hover).
- **Details:** tables, unfolded, among them the steps table itself, each step with where its runs'
  time goes: its three largest phases by their mean share of a run's wall time, each with its share
  of the bytes read and written (local disk, NAS and internet: "I/O"), over its last 10 runs that ended well (the lead's status's `phase_shares`,
  docs/pool.md §10; measured, none typed by hand; blank before a step's first run).
- **Inputs tab:** the gate (docs/inputs.md §4.7), from the status's `inputs`: a banner per held
  unit (its held files, each finding, Accept per warning, Accept all; errors say what to fix, the
  only actions here: the inputs are otherwise read-only through the page), a quiet line per unit
  being checked, else a line naming the inputs folders, all taken in. The Overview's alerts still say a
  change is held.

Each Mac's measures over time (NAS latency, load, cores busy, memory, the build against the other apps, disk space and writes, power, jobs, its NAS calls in flight and missed, the internet by host and its last transfers; on the lead the NAS's disks' busy share and the pool's NAS traffic) come from its own
`/api/live` (docs/pool.md §10, Live); a series missing is shown as no measure yet. The Machines,
NAS and Activity tabs draw them, each asking only while it is shown.

Colours are the stage's (`STAGE_COLOURS` in `dash.js`), never a step's own.
