# Building

How the work is divided into z6 tiles and jobs, and how the pool's Macs run them.

## 1. How the work is divided

**The grid.** Most work is per z6 tile (about 600 km across at the equator). The z6 tiles are fixed
by the OSM pass's cut; a split into z7 or z8 tiles waits until a z6 tile outgrows the largest Mac, the mini (task
#480). Packs for serving are per z6 tile (hi), per z3 tile (lo) and one root (z0–2). (The step that
makes a z6 tile's roads is named `unit`, as it is stored; docs/pipeline.md §1 has the terms.)

**Where it runs.** All work runs on the pool's Macs (§2, The pool). The jobs (§2 has their order
and keys):
1. **The OSM pass**, when the declared planet is newer than the last pass (fetched first, once, by
   the lead's `planet-fetch`: docs/steps.md §1): the filtered planet, the worldwide sets
   (rail, ferries, designated areas, places, outlines, labels, summits, hiking routes,
   heritage-named objects, water), the worldwide basemap, z6 tile extracts (filtered OSM per z6 tile, 10 km
   buffer, ways whole) and worldwide road values (docs/steps.md).
2. **Worldwide jobs, once per pass:** missing sets, the outlines, hiking routes' ends, each z6 tile's
   reach (docs/regions.md), summits, place labels, the water, the lake fill.
3. **Heritage sites and designated areas:** one job over the coverage plus 20 km.
4. **Global-source layers near the coverage:** terrain, slope and tree cover, a run per z6 tile
   and an assembly per z3 tile.
5. **Per z6 tile**, for every z6 tile meeting the coverage, a region at a time: base(U), the ways U owns
   (a way belongs to the z6 tile of its first node) that touch the coverage, with per-vertex
   elevations, grade and scenic channels.
6. **Then chains** that don't wait for each other: **roads** (road → z6 tiles index, pack(T) per z6
   tile from the base data of the z6 tiles whose ways come into it, lo packs, rail stops and ferries, roots,
   then a map update), **rail service** (docs/steps.md), **landmarks** (`docs/phase5.md`) and **3D buildings**
   (`docs/buildings3d.md`).

Because road values come from the whole planet, adding a region changes nothing outside its own
z6 tiles and the packs of the tiles their ways come into.

## 2. Building

**Regions:** the agent works out what a region change affects from job keys. After an edit to
`inputs/regions/` the regions' work waits a quarter of an hour for more edits, an hour at most
from the first (`edit_held`).

**Scheduler.**
- **The plan:** every step's targets come with their keys (the records' `keys`, pool.md §6.2); a target is
  stale when its key changed.
- **Keys** are derived from each step's declared reads (docs/readiness.md §4): every enumeration of
  targets says which targets there are and which are "none" (a target the coverage left, listed to
  drop its outputs), and keys each through one helper (`build::key_now`: a "none" target's
  `steps::none_key`, any other's `steps::derived_key`, `UNKNOWN` while that can't be worked out),
  with the planner's context (`build::KeyCtx`; the pass's steps in a `build::PassCtx`, before
  there's a coverage). The records are read as saved: no reader re-keys them. A z6 tile recorded
  without its mid (by an earlier scheme's re-keying) has it made in idle time, expected the same
  (Order).

- **A job** is one step over a run of stale targets: as many as fit the batch length (15 minutes
  unless the pool's `batch-minutes` says) by their measured times on its Mac (docs/pool.md §7.7,
  Batch length), a step kept to the lead in one job, so a failure or a new app
  costs one run.
- **Order:** the lead offers its plan in its order through its coordinator, and every Mac's agent,
  the lead's included, asks it for work (docs/pool.md §7.2). The plan is the lead's **plan** part's
  (`agent::plan`, docs/agent-parts.md §4.4), on a thread of its own: it plans again when a job
  ends, a gate ask comes, what the plan depends on changes (`Planner::plan_seen`, looked at every
  5 s: the records, hand-offs, the gate, the pool's membership, held maps and map updates, redo
  asks, a newer app, publishing's switches), at the earliest end of its timed waits (`replan_at`),
  and otherwise every five minutes (`why_plan`), but no sooner after a plan than that plan took. A
  change to what granting reads alone (the leases, the pause, the placement switch, the pool's
  gates: `plan::Granting`) filters the last plan's work again instead (`refilter_due`). Each plan is numbered
  (from the time in ms, so past every earlier lead's) and published whole; the round grants from the
  last one at once, each grant carrying its number (`coord::Grant::plan`), so
  a plan of minutes holds no grant, pause or heartbeat, and a grant from a plan no newer than a
  cancel of its job or target is dropped. The checklist and the regions' counts are the plan's
  too. Planning reads the terrain packs' indexes once each by content name, kept in the agent's
  `pack-idx/` (the lead's alone: a member plans nothing, and removes its own as it starts). On the
  lead, the hand-offs posted it are merged each round.
- **Jobs at once** (docs/pool.md §7.2, §7.7): every job starts by a grant of the lead's
  coordinator, the lead's own too, packed by their measures: a job beside others only when their
  measured memory, disk and cores fit the Mac's room. Never beside a cold start (a step none of
  whose targets has run), and one job at a time of a step kept to the lead. When the Mac is below its
  memory floor (docs/pool.md §7.1), the memory guard stops one beside the largest at its next safe
  point, or while the memory brake acts (critical, or on with the Mac below its floor) freezes one at once (`agent::memguard`). Room is made only while no other job runs. Each slot past
  the first has its own scratch (`scratch-<k>/`), record and threads, and is a worker of its own in
  the history ("<host> #<k>"); the status has every slot's job in `jobs`, each with its slot.
- **A newly installed app:** nothing new starts and every running job is asked to stop at its next
  safe point (what it finished kept); once every slot is free the agent exits and the launcher
  starts the new one. A job reaching no safe point in time is left running then, and the new agent
  takes it over (Restarts, below), its time spent kept (`Agent::update_wait`):
  the time its target under way is expected to need, by its progress's pace, else its expected time
  (its own measured run, else its step's model, `needs::Book::secs`, from the coordinator's costs;
  else its step's time on this Mac lately) less the time since the job last noted a target done (or
  began), ×1.5 (a target's time varies by about a third between runs), at most 3 hours, never under
  15 minutes; 15 minutes for a target with no estimate. A member, without the coordinator's costs,
  goes by its pace, else its step's time there, else 15 minutes. Once 15 minutes have passed, a job
  whose processes used less than a core-minute of CPU over the last 30 minutes (the memory guard's
  sampler) holds the restart no longer: by its CPU, since a long step may print no progress for hours; nor
  does a job the memory or disk guard holds frozen, which reaches no safe point until that guard lets
  it go on (task #1137: the new agent holds it frozen, Restarts, below). The log and the status's Waiting line say how long and
  why. Pauses, the memory guard and the disk guard keep their own rules. The lead
  grants nothing to an agent on another app, and an agent with a newer app waiting asks for
  nothing.
- **Pausing** (`jobrt::control`): one pause for the whole build, every Mac's jobs and the pages'
  tasks.
  - **Asked for** from the menu bar (Pause building; Option: Pause building now), the map's build
    panel or `scenic pause [--now]`, lifted by Resume or `scenic resume`: an ask in the agent's folder
    (`pause-request.json`) passed to the lead's coordinator; an ask older than the build's last
    change is passed over. One the lead refuses (task #922) is said in the menu bar and on the build
    page until seen, and `scenic pause`/`resume` exit 1 with the lead's reason.
  - **Held** by the lead's coordinator (in its store, `coord/store/`) and
    told to every worker; each agent keeps what it last heard.
  - **At a safe point** (the default): each job finishes its target, notes it done (`SCENIC_DONE`)
    and exits as paused (75; `SCENIC_CONTROL` said "drain"); the steps keeping a resume log (depth,
    depth-lo, terrain-hi, terrain-deep) stop mid-target instead, at the next block kept, and the
    terrain's between their sampling's chunks, the target unsaved; pyramids-fill before its next
    tile fetched (docs/pool.md §7.2, Resuming); a
    job not there within 15 minutes is frozen instead. **Now:** every job frozen at once (SIGSTOP).
  - **While paused** no lease lapses, and a job stopped by the pause, sleep or a restart is given
    back, not failed.
  - A job without the NAS is frozen at once and goes on when it's back.
  - **Any job's end** records the targets it noted done.
- **Room on the disk:** before a job starts, when the Mac has less free than the job needs (the
  owner's room target past its measured disk and the other jobs' reservations; the OSM pass 80 GB
  past the target; no fixed reserve; pass-sets, which makes the pass's missing sets, copies the
  filtered planet here only with its size and 20 GB free past the target), copies of what the NAS keeps
  lose files until there's a sixth more.
  - **Mid-job, safely by design** (`store::cachefile`): every cache read goes
    through one accessor that refills a missing file from where that cache fills from, so a wrong
    deletion costs a fetch, never a failure. A job holds each cache file it uses with a shared
    `flock`; a file is deleted only under an exclusive lock taken without waiting, and whether one
    is held is asked without a lock (`fcntl`'s F_GETLK, `cachefile::held_by_job`, the caches'
    counts), so a count never makes a freeing beside it skip a file; a file is made
    under a temporary name and named only if the name is free. A folder staged as links to cache
    files (a unit z6 tile's roadside buildings) holds what they name for as long as its z6 tile is
    built, its tail too however late that runs, here or with another worker
    (`cachefile::hold_links`); a z6 tile resumed holds them again, and one whose kept links name
    files gone since is staged again (`resume_log::Pieces::folders_as_kept`). A guard test fails on code naming a
    cache path outside the accessor (`tests/cache_accessor.rs`), and chaos tests delete cache files
    under real steps and check the outputs are byte-identical. What can't be refilled (the heritage clip without its planet, raw tiles and pageview
    months the NAS lacks) stays. What a job on this Mac is known to read goes after what none is,
    the file read furthest ahead first (`room::Hints`, `room::order`): the queued and running jobs'
    (now) last, and the jobs the lead's forecast places on this Mac (its tiles to come,
    `forecast::ToCome`, task #843) at the time each placing starts: the lead's from its own
    forecast, a member's asked of the lead every 5 minutes (`/api/tocome`, `{"raw": true}`, on a
    thread of its own, each loop whether or not it has a slot free); an hour old, they hint
    nothing. Only an order: nothing is deleted for it. The agent's log says what room-making
    deleted by cache, and each job's end line what it read from this Mac's disk and from the NAS,
    so the order's effect can be measured.
  - **Disk measured** (docs/pool.md §7.7): what each job writes is counted by the accessor and by
    the agent's sampler over the job's scratch folder; the most a target took is its **disk floor**
    (the lead's `disks.json`). The **disk guard**: below the owner's room target, the fastest-growing
    job is frozen, room is made, and the job goes on or is given back; with no target set, only at
    a full disk.
  - The order of freeing: first what no job here is known to read, then what's read furthest ahead
    (`room::Hints`, the basemap's and the lakes' fill's copies among them for a job of a shared
    cache's steps); within each, canopy squares and copies idle an hour, least recently used first;
    then raw tiles a folder at a time and the squares read since. A file goes once the NAS has it at the
    same size; what the NAS lacks is put there first (raw tiles packed as an archive), or kept.
    Within each too, a file larger than what's left to free (`Room::passes_over`, the basemap's copy
    on a laptop) waits until the others read at the same time have gone, but only until what they
    freed in its place since its last use reaches its own bytes, the cost of copying it back (task
    #998: the M4 lost it to shortages of 0.3 to 19 GB and copied its 27 GB back 10 times in 16 days).
  - **A finished step's whole copies** (the basemap's, the lakes' fill's and the depth sources'
    packs' copies, the depth steps' shared cache) don't hold a later job off a member with a room
    target: for a job of a step reading none of them, while no job there reads them, the lead
    counts them free beside the member's disk (docs/pool.md §7.1, `sched`'s `Copies`), and the
    member's room-making frees them for it in the order above (no hand `scenic clean` needed).
  - **Otherwise** nothing is emptied: a Mac keeps its caches while it has room, and frees them
    only when the disk is short of a job's room or of the owner's room target (`room::toward`), as
    far as that needs, in that order. A file no upcoming job reads isn't deleted while there's
    room: it costs nothing until the room is needed, and the room target already frees it first.
  - **On the owner's ask** (`room::clear`, `room::Level`), at any moment, jobs running (the build
    never ends: regions are added and updated): the menu bar's Clear the build caches or `scenic
    clean` (level `caches`), Clear caches deeply or `scenic clean --deep` (level `deep`), after a
    confirmation naming each cache, how it comes back and what stays, writes `clear-request.json`
    (`{by, at, level}`; one without `level` is `caches`).
    - `caches`: everything a later job copies back cheaply from the NAS: canopy squares, raw terrain
      tiles and pack copies, records' file copies, pageview months, the regions check's pieces
      (made again by its next check), base packs, copies of NAS files, retired caches, those the
      queued jobs will read included.
    - `deep`: those and what's costly to make again: the heritage clip (an hour of osmium; only while
      the NAS's manifest names its filtered planet and it's there, else kept, saying why), and the
      Wikidata and Wikipedia answers (`crate::answers`: copied back from the NAS's archives at the
      steps' next start, hours of asking should those be lost): a pass's set only when the NAS has
      all of it, a heritage working copy (`heritage-<date>/`) whole or not at all, none while an
      items or heritage job runs here or holds them.
    - Either keeps what a running job holds, what exists only on this Mac (files the NAS lacks once
      it can't take them, `scenic-units/` not on the NAS yet), and does nothing while a job an
      earlier agent left runs or without the NAS (`caches.declined`, why said).
    - The status says what each level would free (`caches.clearable`, `caches.clearable_deep`,
      `caches.each` with `deep` on the deep-only caches) and what the last of each freed and kept,
      and why (`caches.cleared`, `caches.cleared_deep`: `freed`, `left`, `stayed`).
  - **The owner's room target** (`room::Target`, `room::toward`): `scenic room <GB>` / `scenic room
    off` or the build page's chart, per Mac (`room-target.json`). A job starts only with the target free
    past its own room; one that can't waits, saying so in `waiting`. Whenever the disk is short of
    the target, the agent frees its caches toward it on a thread of its own, the cheapest to refill
    first (copies, base packs, the heritage clip last), measuring as it goes; short with
    nothing more to free, it says so (`caches.room.short`). It never deletes what a job holds.
  - **The NAS reserve** (`buildstore::room::NAS_RESERVE`, `nas_room`): `scenic nas-room <GB>` / `scenic
    nas-room off` on any Mac, one pool-wide value on the NAS (`state/pool/nas-room.json`), off by
    default; with no argument, how it stands. Apart from the Macs' targets (another disk). `bld-fetch`
    fails when what it still has to fetch is more than the NAS's free space past it; `planet-fetch`
    is planned only when the planet fits past it, and stops before writing when it doesn't
    (docs/inputs.md §6.9); the other steps
    writing to the NAS check no space before writing (depth, terrain and its deep packs, the OSM pass's
    upload, `fabdem-fetch`), so it doesn't bind them yet.
  - **With the mirror's reserve** (docs/macs.md, Mirror): the map server's mirror keeps the larger
    of its reserve and this target free (`buildstore::room::RoomTarget`, read again at most every 5 s), so a
    download never fills room the agent freed. The mirror deletes nothing for the target, and the
    agent never touches the mirror.
  - A clear or freeing runs on its own thread; jobs run meanwhile. Nothing goes through a link.
    Each ends early when the agent is asked to stop.
- **Z6 tiles run in map order** (by 10° square, then tile), so what one fetches serves the next.
- **Retries:** a failed job is retried after `own-retry-start-minutes` (10), doubling to
  `own-retry-ceiling-hours` (6), pool settings (docs/pool.md §7.5, Failures back off).
- **Stopping a job** (a cancel, a lapsed lease, a guard, the Mac's sleep, a quit): SIGCONT and
  SIGTERM to its process group, SIGKILL after the grace (`jobs::Running::stop`). A SIGKILL can
  miss a member: a fork under way as it goes out makes a child after it, never signalled (task
  #987: 56 groups in 12,600 killed as they started, the M4 under load). So the stop sends SIGKILL
  again every 10 ms while any of the group runs, for 2 s at most (`jobs::KILL_AGAIN`); a group with
  no running member stays so (a member mid-fork is running). The group's head, the agent's child,
  is reaped only once none of it runs, so the group's id can't meanwhile be another process's; a
  head already reaped (a cancel taken after its job's end was seen) holds nothing, and the group
  is then known by `jobs::Group::is_the_jobs`. A group still running after those 2 s (a member
  stuck in the kernel) is killed again at each round until none of it runs (`jobs::Outlived`); so
  too a job an earlier agent left that outlived its stop, and a cancel's group on **jobs**'
  thread (`agent::slots`), each tick past its 30 s: both known by `jobs::Group::is_the_jobs`.
- **Pausing a job** (a pause, a guard's freeze): SIGSTOP to its group, and again at each round
  while it's frozen (`jobs::Running::keep_paused`, `memguard::Sampler::keep_frozen`). A SIGSTOP
  misses a member as a SIGKILL can, and a member in exec loses its stop as the new program starts
  (task #987, the M4: 404 groups in 2,400 stopped as their shell started ran on; stopped again
  300 ms later, none). A member it missed runs until the next round.
- **Restarts** (task #393): a job outlives its agent. Its record (`job[-k].json` in the agent's
  folder) holds its spec, threads and log from its start, and the agent saves its slot there (its
  lease, its grant's disk and memory, the budgets' proxy's port, which guard holds it frozen: the
  memory guard, the disk guard, or both) whenever that changes
  (`Agent::save_hands`); a shell at the head of its process group writes its exit status beside
  the record (`job[-k].status`). An agent that ends for anything but a quit (a newer app's
  restart, its launcher restarted, a SIGTERM) leaves its jobs running, its leases not ended
  (`hand_over_jobs`); so does a crash after the first save. The next agent, as it starts and
  before it plans, takes each over (`adopt_jobs`, `jobs::adopt`): its group still the job's (its
  head's start time), or ended with its status written (then no group is kept: nothing signals
  an id another may have taken). The lead's own lease is renewed, or held
  again under a new id if its coordinator's restart ended it (never if another holds its targets:
  then the job is stopped, as at any lapse), its grant's disk reservation kept; a member's stays
  the lead's, and is held in the member's own coordinator at once if it takes the lead in its
  process. Its channel is set to
  "run" (a drain the agent before asked for is this one's to ask again), or "drain" while this
  Mac's build is paused (the pool's or its own), the memory guard watches it, a guard's freeze
  holds (task #1137, below), the pool doesn't hand its folder off as left (`take_left`), the budgets' proxy listens again on
  the port the job was told (task #588): the old agent stops its proxy before it lets go of
  its lock, and the new one binds the port as soon as it holds the lock, before it joins the pool,
  so the job's connections are refused only while the agent restarts. A fetch refused by its
  Mac's proxy (`fetch::net`: the job's loopback HTTPS_PROXY not listening) waits for it, polling
  its port, up to 5 minutes in all per request (a refusal only: a proxy busy or resetting is retried as any other), then asks again without counting the try; one whose proxy listens
  (the remote host's failure) is retried as any other, and a job pausing (its channel "drain")
  doesn't wait. No
  other socket may bind beside the proxy (no `SO_REUSEPORT`). A port that can't be had is tried
  again by the agent's loop, and if it still can't be, the jobs taken over are stopped as
  interrupted, their targets given back; and the updater's pruning keeps its app's folder
  (`job_apps` in the status). (scenic-build runs its steps' programs from that folder, `app/current`
  followed as it starts, so an app installed while it runs changes none of them.) Its end is read from the status file: a pause's 75 counts as paused;
  a group gone with no status (killed while no agent tended it) is interrupted, not failed. A
  record an older app wrote, or one with no slot saved, isn't taken over: its job is stopped at
  start when provably ours, as before. **A frozen job** (task #1137): an agent restarting while a
  guard holds a job frozen (an update's drain waits on it only the time a pause gives: frozen, it
  uses no CPU and reaches no safe point) leaves it frozen and says so in its slot, rather than letting it go on
  first: the guard holds it because the disk or the memory is still short, and let go between two
  agents it would grow with neither watching. The next agent holds it frozen for that guard
  (`memguard::Sampler::hold_frozen`), which lets it go on by its own rule, as for a job it froze
  itself (the disk at the room target again; the Mac back above its memory floor), or gives it
  back; the memory guard's minute and its 15 minutes count from the take-over. A group found
  stopped with no word of why (`jobs::Running::stopped`: state T; a slot an older app saved, a crash
  before the freeze was saved), not by the build's pause, is held frozen by both guards, so it
  goes on once neither would hold it (11 Nov, the M4: a unit the disk guard froze, taken over
  into the next release with nothing saying so, sat stopped 78 minutes with the disk at 40 GB of
  a 30 GB target, its slot and lease held). A member's task leased from the lead (`run-task`) is taken
  over the same way, its lease kept by the next agent's beats (docs/coordination.md §6.1) and its
  result sent from its outbox by that agent, a lead's too (one taken over as the Mac restarted into
  the lead). The app's quit stops its jobs as before (control::Quit). An adopted job offers its
  tasks through the new coordinator as before: the jobs' token is kept (`agent/coord/jobs-token`,
  this Mac's alone), and the coordinator holds 127.0.0.1 on its port beside its wildcard listener,
  so no other process (a test's coordinator) answers its jobs there (#906); one that finds it
  taken (the agent before a restart, still letting go) waits, serving nothing, and tries again every 2 s till it's free (the map's server the same on 7311). A task it offered
  before the restart is gone with the old coordinator's memory: it runs that one itself.
- **The heartbeat:** written by the agent's beat (`agent::beat`, docs/agent-parts.md §4.2) on a
  timer of its own, every 10 s whatever the loop waits on, and at once when the loop publishes a
  new view or this Mac's hold changes, in the agent's folder alone (`status.json`; the lead's asked
  of its coordinator by other Macs: no copy on the NAS, task #1119). The loop publishes what
  it composed each round; the beat stamps it, says the hold as it stands, and how old the loop's
  part is (`loop_age_s`). The owner's asks of the Mac (its pause alone, the app's quit, the room
  target, in-use share and memory floor) are taken up the moment their files change by the
  agent's control (`agent::asks`, §4.1 there), which publishes them for the loop and the beat and
  cuts the loop's wait short; a cancel and another member's pause are taken at once by the jobs'
  own thread (`agent::slots`, §4.5 there: a cancelled job stopped there and then, its timings taken as `cancelled`, recorded by the
  loop at its next round), which also wakes the loop the moment a job ends, so its slot is filled
  at once (the loop otherwise waits 20 s between rounds). It holds the job, its progress (from the job's `progress:` lines)
  with the time left, and a checklist of the build to the end: a line per stage with an item per
  step (docs/pipeline.md §4), its targets done of all in its noun, its jobs left in order, and why
  work isn't this Mac's now. A job of several parts says them (`parts: <i>
  [names]`) and the status lists them, done, under way and to come. A long part says how far it is;
  osmium's `--progress` counts. A `unit` job's z6 tile counts by its stages, each weighted by its learned
  time (`unit-stages.json`), a stage partly by how far it is: a program's by its own progress lines,
  the packs' staging by its reads (`roads::staging::Reading`: each pack it reads and each grid's
  tiles, the one under way by its NAS bytes or tiles), also logged every 30 s
  (`staging layers from the packs: 12 of 31 parts …, 2154 MB from the NAS in 340s (6.3 MB/s); now …`).
  Work in a job's own process says how far it is every 5 s beside it (`jobrt::jobs::saying`: the
  staging, a depth level's blocks and the floor's shading, terrain-hi's, terrain-lo's and
  terrain-deep's tiles, the regions check's resolve by its steps (docs/inputs.md §6.1.4), the
  peaks' z8 packs copied, the items' z6 tiles' candidates read), so the slow and stuck flags
  (docs/pool.md §10) judge it by its progress while it works; heritage's park facts say theirs as
  each Wikidata batch comes. Within a stage the share never goes back (`jobs::within`: a stage's
  second program from 0 says the most so far until it passes it). A part's time left comes from
  its own pace; a stuck part shows as such.
- **The heartbeat's resources:** each Mac's memory, cores and load, disk free and droppable caches,
  NAS latency and free space; its build caches (`caches`) and room target (`caches.room`).
- **The forecast** (`agent::forecast`), made with each plan and in the heartbeat: the work left run
  through as the pool runs it: a lane per slot each Mac may run now (docs/pool.md §10, Each Mac's
  jobs), each starting with its slot's running job; as a lane frees, its Mac asks the coordinator's
  own scheduler for a job each of its free lanes, offered the work ready in the plan's order (the
  pass's worldwide jobs, the map tiles, a region at a time, the slope and tree cover, the chains'),
  and gets what it would grant then (docs/pool.md §7.2, One scheduler), each Mac at its quietest
  sustained room over the last 48 hours: a best case, as the build page says.
  Z6 tiles reading stale terrain count `forecast::EXPECTED_STALE` (0.6) as work to come. A target
  the coordinator holds done at the key the plan has, its record not yet read by the plan (a plan
  made from records read before the job's hand-off was merged, such as one under way as the job
  ended, task #1375), is not work to come (`forecast::unread`); one whose hand-off the merge
  refused is work to come again (the coordinator lets it go: `Coordinator::merged`). The map is
  updated per z6 tile: a region's map tiles (`RegionLeft::packs`: its z6 tiles' map tiles stale now or to be
  once its z6 tiles left are built) are drawn once its z6 tiles are, ahead of the regions' work, each at
  its own measured time; a region is all on the map as it's built now (`map_at`) at its last
  z6 tile's end, plus its map tiles, plus at most a minute for the map update (`CATALOGUE_EVERY_S`). The
  whole-map steps go by their cadence (`publishes`): the low zooms, the landmarks and the area
  overlays each once its cadence has passed since it last went (the low zooms by the map log's mark of their batches, docs/formats.md, Marks; the
  others by `LastCatalogue`'s runs), or once no z6 tile or
  terrain is left, whichever comes first (the low zooms may go sooner, half their packs stale).
  Each target takes, in this order, whatever its step (a shared step's targets through the cost table,
  the lead's own and the chains' jobs through `mine`, target by target; `forecast::Basis` says which, and
  the step's card on the build page counts its targets by it): what is left of a run of it that stopped
  short (a pause, a lapse, a restart: its job's progress line's total and what its part made, over the
  time that took, kept on the history's "end", "done" or "fail" event as `progress`; `forecast::partials`:
  its pace over its whole total where no run of the step among the history's events took blocks from an
  earlier run's resume log, its job's timings record says (`JobFacts::resumed`, `done.resumed`), the step
  redoing its target, else over what is left), else its needs on the lead's Mac (its
  own run of the way its step runs now at the two Macs' speeds, else its step's needs model for its
  size: docs/pool.md §7.7, as the coordinator sizes it), else its step's mean over the targets measured
  (a shared step's), else what the lead's own jobs of the step took lately, else a first guess
  (`first_secs`). A step the lead runs (its chains', `mine`), whose runs note no cost line, takes
  its target's own last run that ended well the way the step runs now, in any slot or on any member
  (the history's "end" and "done", `forecast::ended`, task #1514; not a member's "done" of only
  some of its lease's targets, `partial`, nor a run that resumed an earlier one's log), else what its first slot's jobs
  of the step took lately, else the step's mean over its targets' last such runs, else the first
  guess. A job of several targets sums its targets', those not stopped at the step's figure.
  That is the cost table, at the lead's pace. A job the run grants takes, target by target, its needs
  over the Mac's supply then (task #1413, `forecast::needs_secs`: its own run at the two Macs' speeds,
  else its step's model's work at the Mac's speed over the threads granted, plus the rest of its time,
  or its NAS moves at the NAS budget where longer; its job's start at the step on the first; a step
  whose jobs of the last 12 h took less than they were sized to, at that share, `forecast::needs_pace`), and a job
  under way its needs less how long it has run (`forecast::lease_busy`); a stopped run's rest and a
  step not measured the way it runs now at its cost at the lane's pace. A stopped run's time, its own
  run's and the lead's own jobs' count as measured, a step's model's, its mean and a guess as
  estimated. Run three times for
  a range. It says when each step, region and everything will be done, when each region is all on
  the map, when each cadenced step may next go, and each machine's schedule, or why there's no
  finish. It doesn't model the lead's duties planned outside the regions' work, one list
  (`forecast::UNFORESEEN`): the OSM planet's fetch and a new pass (whose work it says it's blind
  to), the daily backup, the owner's redos and GC (its chunks due as the clients' cursors and the
  leases move, granted as the NAS budget leaves room then); a job of theirs under way holds its
  slot's lane until its measured time. The departure check leaves them out (docs/pool.md §7.2,
  One scheduler), and a test holds every job the plan makes outside the forecast to that list.
  The forecast's input before the regions' is every job the plan makes ahead of the regions' work (the pass's
  worldwide jobs, the timetables' to-do, the summits), and a
  held catalogue is its `catalog-held`, as it is granted.
  Every plan has its forecast, whichever way the planner leaves (`Planner::region_jobs`, the one exit): the
  regions' work as above, or, where it stops short of it (the build's records unread, an app older than the
  regions' readers' switch, the pass's outlines under way, no regions declared or readable, no pass yet, the
  coverage unread or still being read), the jobs it did return, placed, with the reason as the forecast's own
  `why` (the build page says it, no finish shown). A forecast is of one shape: the regions' work (with why it
  can't all be listed, when it can't: a newer pass declared changes it) or a stop (by its reason, not its
  jobs). It is made again at most each minute, or at once when the plan's shape changes: the held one is
  cleared, a run under way for the old shape ends first (one at a time) and its answer is dropped whole, no
  effect of it applied (`Planner::refresh_forecast`, `take_forecast`). The build page's forecast is this
  one, the status's (task #1487): each one taken in is handed to the lead's coordinator with its tiles to
  come, the three under one lock (`Coordinator::hand_forecast`), the held one cleared there with the
  status's (`drop_forecast`), never run again for the page; so
  the page's forecast is about a minute old, plus the next run's time, as the status's is (its `at` taken
  as its run starts; docs/pool.md §10, the page's data).
- **The history** (`coord::history`): every day's events on the lead's disk, a file a day
  (`coord/history/<day>.jsonl`: docs/storage.md, The pool's store), the last week's in its
  coordinator's memory: jobs, leases, tasks, map tiles planned,
  map updates, pauses, workers, agents, conditions, cache clears and freeings (a member's noted to
  the lead with its beats: docs/coordination.md decision 4). Summed by the hour for the build page, and the
  forecast's measure of members' pace and of the map updates' time.
- **Timings** (`jobrt::timings`; `dem/timings.py`): every
  job's run is broken into named phases, each with wall time, its own CPU time (task #1116: each
  thread's CPU, macOS's `thread_info`, charged to the span innermost on it; the job's on threads in
  no phase, a pool's workers and child programs, to the main thread's innermost span, the part that
  came while another thread's phase was open said as uncertain; a run's phases and its CPU in no
  phase add up to its CPU), its wall time
  split by measured waits (task #870: NAS, network, local disk, other work, the rest computing;
  the Python twin measures its own the same way; pages still declare a class), spans, bytes and files. One
  level of sub-phases; a child program's phases arrive as sub-phases (`SCENIC_PHASES_TO`). Rules:
  every bulk data move, compute stage and external program is a phase; `Out::open` and `Out::save`
  are phases for free; a loop is never a phase per iteration; nothing is timed per item in a hot
  loop; untimed time stays under about 5 %. A run keeps where its untimed time lies (`gaps`: the
  main thread's time between two top-level phases, named by them), and `scenic timings` shows it
  as "(unaccounted)" with its three largest gaps, flagging a kind past 5 % (`UNACCOUNTED_MAX`) with
  a closing line naming every such kind. Background phases are marked, and a phase's uncertain CPU
  is said (`scenic timings` marks its CPU/wall `~` past a tenth, `UNSURE_MARK`). Each phase keeps the most memory the job held
  while it was open (`peak_mb`, sampled four times a second over the job's process group), shown in
  the log's table and as `scenic timings`' peak column; `scenic pool needs` ends with each
  step's heaviest phase over its last 20 timed runs (`timings::peak_holders`). A run also keeps
  what it needed apart from what its Mac supplied (task #1419): the instructions and cycles its
  processes retired, the performance cores' apart (`work`), its peak with the threads then, its NAS
  bytes asked apart from those the NAS served, and the work it did (how it ended, its targets, a
  resume's skipped blocks); its agent checks each record (CPU within its threads, instructions
  consistent with its CPU at its Mac's clock, phases summing to the run) and keeps one that fails
  unlearned from, said on the build page's job view. The record
  (docs/formats.md, Timings) goes to `SCENIC_TIMINGS`; the agent keeps `timings.jsonl`, the lead's
  coordinator `coord/timings.jsonl` for every worker. `scenic timings [kind] [--last N] [--host
  mac]` prints them (`--here` this Mac's own).
- **The map updates' times** (`agentcore::pubtimes`, task #250): each stage from a z6 tile's job to its
  tiles on every Mac's map leaves an event. In the history: the z6 tile's job ending; its hand-off
  merged (`merged`: each hand-off's key, member, step and targets); the map tiles
  first planned at their keys (`planned`: noted once per tile and key, what was noted known again
  from the history after a restart or a change of lead; with, per z6 tile, the tiles its change made
  stale: their owners whose base pack or road values differ from the map served's), leased and
  done; and map n appended (`catalog`: its `n`, its job's time, the files listed and stat'ed, its
  phases once written, from the step's own `catalog-stats:` log line). A map server's adoption of
  each map is its cursor in the map's log moving there (docs/formats.md, Cursors), which the lead notes
  in the history (`adopt`); it follows each batch by a long poll (docs/macs.md). Its mirror's round
  copying a map begun and through everything wanted are what its own cursor (`mirror/<host>`) says
  (`copying`, `synced`: docs/macs.md, Mirror), which the lead notes the same way (`mirror-start`,
  `mirror-end`). `scenic timings publish [--last N]` joins them: a z6 tile is in the first map update begun
  once it was merged and its stale tiles packed; per map update and per z6 tile, the hand-off, planned, leased, packed, map update, servers
  and mirrors, the tiles each z6 tile restaled, which of ferries, stations, roadunits, marks and
  names-todo ran, and the medians (the map updates' phases among them).

**The pool** (`docs/pool.md`; `crate::pool`, `crate::agent::membership`; other workers: `docs/coordinator.md`),
always on. Every Mac's agent is a member; the declared one leads. A process not in the pool (no NAS at
start, or its member lock held) starts nothing new. `scenic pool [status]` shows it, and `scenic
status` labels the Mac by its part: "lead, coordinator", "member", or "not in the pool: waiting to
join (why)" (`Status::role`, `out_of_pool`). The map is served by the M6 alone (always on;
https://map.brandontsang.net, docs/macs.md, Devices; task #874).
- **Joining after an update** (task #423): the agent before may still hold the member lock while it
  drains, so a new agent tries the lock each second for up to two minutes as it starts
  (`join_wait`), and joins as it starts once the lock is let go. Still held past that, it starts
  out of the pool: the jobs it took over beat their leases with the lead over HTTP as before, and
  a member's job that ends well there gives its hand-off to the lead to journal (told done,
  `journaled: false`), its folder removed once the lead takes it (kept if the lead refuses it or
  isn't reached, for the next process to hand off as a job it left). A passing error opening the
  member is tried again within the same wait. Each loop it tries the lock again,
  and once it gets it, restarts at once (`Agent::restart_now`), not once its first slot is free: its
  jobs are left running for the next agent, which joins as it starts and takes them over
  (Restarts).
- **Who leads** is fixed: the Mac mini, the member `state/build/lead-member.json` declares
  (pool.md §6.1, task #881). It plans, runs a coordinator (`agentcore::coord`, port 8090) from which
  every other worker asks for work, and merges the hand-offs into the records. Restarted, it takes
  its own records up in a new epoch of its coordinator's store (docs/coordination.md §4.3) and
  goes on with its leases; woken, it goes on in the epoch it led. No other
  Mac leads: with the mini gone, the members finish their jobs and wait (pool.md §6.3). Each Mac
  reads its role once as its agent starts (`pool::lead::role`, docs/agent-parts.md §9.1) and builds that
  role's parts; when the owner moves the declaration, the agent restarts into its new role at once,
  its jobs handed over to the next process.
- **What's offered** (crate::agent::every): every step to every member except the lead's own
  (`LEAD_ONLY`: map updates, prune, `bld-fetch`, `planet-fetch`, the OSM pass, GC, backup, input checks, …), the steps
  that keep the pass's answers, and the worldwide steps; `names-todo`'s and `timetables-todo`'s
  own jobs go by fit to any Mac (`every::PORTABLE`, docs/pool.md §7.10). The steps table (`agent::steps`, docs/pool.md
  §7.2) ranks the shared steps (`agent::steps::SHARED`): terrain's and slope's z6 tiles, tree cover's
  z6 tiles, roads (`unit`), the landmarks' candidates and peaks, bldprep and bldtiles. The status marks a step
  any member may take with ⇄ (`agent::steps::place`).
- **What fits a member:** each target is offered with its expected memory: a `unit` job's from its extract;
  another's what its last run took (sampled four times a second, every phase of its job in some
  target's line, `SCENIC_COSTS`) times its step's spread over its reruns, else a related
  measure (its neighbours', its step's fit or runs: `needs::Book`; the 3D buildings fitted by the
  rows they read). Nothing is a hand-kept figure: before its step has run the way it runs now, a
  target is a cold start (docs/pool.md §7.7), sized by its step's runs of an earlier way, terrain-hi's
  by its code's bound (`seam::Plan::terrain_peak`, with what its process holds of the coverage it reads,
  `coverage::Coverage::read_peak_mb`: the memos' cap and each shape's own, its rings, grids and
  edge trees read in place from the kept file, the file cache's pages, docs/inputs.md §6.1.4),
  else run alone. Measures
  of another `coord::cost_version` (derived from the step's code versions) count for nothing. A member asks only for steps its disk has room
  for, never while a newer app waits, and takes the earliest step with a fitting target, from the
  front of the plan (the coordinator's `pick_every`; after its own last target of the step when
  that's open).
- **The same app** (docs/pool.md §6.1): a member on another app than the lead's gets nothing (409,
  why in words), since its work would be recorded under keys another app's code made. Its jobs under
  way go on.
- **The contact:** each Mac's agent keeps its lead's (`lead.json`: the coordinator's addresses and
  the agents' token; the build page needs none: docs/coordinator.md §7), the lead's agent its own,
  a member's from its beats' answers; with none, the declared lead's host's addresses
  (`coordwire::lead`, docs/pool.md §7.5).
- **Leases:** ten minutes on the coordinator's clock, renewed by a beat each minute (those the lead's running jobs hold never lapse: docs/pool.md §7.6); a lapsed lease's
  work is offered again, its "lapse" in the history saying why (no word from its worker for ten
  minutes: `coord::lapse_why`). A member's job that fails saying nothing goes to the lead with a
  reason all the same (`fail_why`). Paused, every lease is held. The lead's own jobs hold leases too, so a
  target is never built twice at once. A worker's failed z6 tile isn't offered to it for the
  backoff (an hour by default, doubling to 32 h: docs/pool.md §7.5).
- **The coordinator's state** (leases, costs, the pause) is in the store on the lead's disk
  (`agent/coord/store/`, docs/coordination.md §4); the workers' token and accepted devices are the pool's
  (`state/coord/`); the history is the lead's coordinator's on its disk, a file a day kept for good (`agent/coord/history/<day>.jsonl`, docs/storage.md, The pool's store).
- **Every job hands off:** under a lease `<epoch>-<id>` it saves into `agent/pool/jobs/<epoch>-<id>/`
  (`SCENIC_HANDOFF`, `buildstore::handoff`), then as an entry (its done record and costs) kept by its
  member and posted to the lead by HTTP (docs/coordination.md §5.3). The lead merges entries
  into its records all or nothing, checking each against its step's write-set
  (`agent::steps::writes`) and, for a shared step, the files it saved. Readers read its
  snapshot at the one path, `state/build/records.json` (docs/pool.md §6.2), which it keeps on its
  own disk first; no lead writes today's files (`manifest.json`, `jobs.json`, `pending.json`,
  `sizes.json`), the records before the pool. Until merged, the agent
  plans with its done records on top.
- **Raw terrain tiles a job fetches:** it packs them and puts the archives on the NAS itself, handing
  the lead only their names (`Handoff::raw`); the lead names them in the raw store's index, which
  it alone writes.
- **A job that fails** hands off the targets it finished; the rest are held against it.
- **A map update** goes out only once the lead's records reflect what's handed off. **GC** runs only
  on a step whose read of the declaration found this Mac the lead, caught up; it removes only what its queue on the lead frees (no
  map a client holds, nor the records, name it, past its grace and every older lease), each name
  marked deleted on the lead before it goes, and the merge refuses a hand-off that brings or reused
  one being removed or removed under its lease (docs/storage.md, GC).
- **Temporary names** are each Mac's and each process's own.

**Order:**
0. **The input check** (`inputs <unit>`, docs/inputs.md §4.3), before every other job: a unit whose
   inputs folder, acceptances or accepted index changed is checked (in full once a day), in the first
   slot or beside a job.
1. **The OSM pass**, when the declared planet is newer than the last pass: `planet-fetch` first,
   when the NAS lacks it (docs/steps.md §1).
2. **The pass's worldwide jobs:** `pass-sets`, `outlines` (the rest waits for them), hiking routes'
   ends, `reach`, roadside buildings (once per release; z6 tiles wait), summits,
   labels, the lake fill, the water.
3. **The regions' build,** a region at a time (`agent::build::plan`):
   - heritage-sites first;
   - regions the map hasn't at all first, then those it has; of each, the one with the fewest z6 tiles
     left first. For each: the stale terrain z3 tiles it reads (z6 tiles, then each assembly once its
     z6 tiles are current with mids), then its z6 tiles whose terrain is built, then slope and tree
     cover; but first, the slope and tree cover of the regions done that the map hasn't as they are
     now. Other members take the earliest step offered them with work that fits, from the front of
     the plan (the coordinator's `pick_every`).
   - **Updating the map**, before all of the regions' work (after heritage-sites), as soon as the records
     change, from the records as they are (nothing is fixed as of a time): a prune of what the
     coverage no longer builds (docs/regions.md, Shrinking), then the map update's chain (4, Roads), its map tiles
     whose owners changed a z6 tile's together (`build::by_unit`: the z6 tiles whose base pack or road
     values differ from the map served's, in build order; the tiles no z6 tile's change explains
     by their z3 tile), each group its own work and offer, so a job of them opens one halo of base
     packs (crate::needs::HALO_STEPS: its disk the halo's cache, not its tiles' summed, its NAS
     weight what it writes; docs/pool.md §7.1, §7.7), offered in the plan's order to every
     Mac asking, the lead's agent among them (docs/pool.md §7.2); once the map tiles and the road
     index are drawn (`build::CATALOGUE_GATE`) and none of their hand-offs waits to be merged (or ten
     minutes after it was first held back), a
     map update (5), listed before the chain's rest (the low zooms, rail stops, ferries, roots), which
     goes out with a later one. The map isn't updated before a z6 tile is
     built, while the regions have work left. The lead keeps `publishing.json` in its agent's folder
     (`publish::LastCatalogue`: when a map update due was first held back since, and the cadenced
     steps' runs); when its last map update went out, and the last with the low zooms made, are the
     map's log's (its head batch, and its last batch whose `why` says so: docs/formats.md, Marks),
     and records what the map updates do and why (`publish::PublishLine`), shown in the build status
     (`publishing`), the build page and `scenic status`, and logged when it changes. Beside it the
     status's `published` (`agent::Published`): the last map update (number, when, with the low zooms
     or map tiles only), the map tiles being drawn by Mac (pack's targets leased), and the map
     the map server last adopted (its cursor in the map's log). The build page
     and `scenic status` say these in the same words, with the cadenced steps' next runs (the
     forecast's `publishes`); `scenic status` and the menu bar say a region
     still building as "x of y tiles, on the map as they come", and when all of it is.
   - **The low zooms' cadence** (`build::low_gate`): the low zooms (roads' and rails' lo packs,
     terrain's and slope's roots, and with `near-slope` the slope and tree cover assemblies) are
     planned when nothing else is queued (no `unit`, terrain, slope or tree cover z6 tile, 3D buildings or
     depth work), at once; else `build::LOW_EVERY_S` (three hours) after a map update last went out
     with them made (the map log's last batch saying so, `publish::LOW`), when half the roads' lo packs are stale
     (`build::low_due`), or once everything is built. The gate decides only when; their keys stay
     by content. Zoom ranges don't overlap, so a region new since shows its roads from z9 until the
     low zooms are next made.
   - **The map updates' switches** (crate::agent::publish::Switches), the pool's settings the lead
     keeps (`scenic pool set <name> on|off`, the build page's Settings), off while not set:
     - `hold-catalog`: map updates held for review (step 5 below).
     - `near-slope`: a done region's slope and tree cover are the z6 tiles near it
       (`Publishing::near`), not every stale z6 tile around; it's recorded built with those.
4. **Four chains:**
   - **Roads** (the map update's chain, `build::publish_chain`): a prune of map tiles no z6 tile is near,
     pack (the map tiles), the road → z6 tiles index, lo, stations, ferries, the slope root (the terrain's is the terrain stage's),
     its first stale step at a time.
   - **Rail service**, from the start: `rail-feeds`, then `rail` (docs/steps.md §10).
   - **Landmarks**, from the start, each step once what it reads is built
     (`agent::build::landmarks_work`): candidates, peaks, items, the heritage chain, marks, then the
     overlays. Marks at most hourly while z6 tiles build (`MARKS_EVERY_S`), the overlays at most every
     6 h (`OVERLAYS_EVERY_S`) on their own gate, from the dots the last marks run wrote; both at
     once after the last z6 tile.
   - **Gated by time** (`build::GATED`: marks, overlays, names-todo): the gate decides only when
     a step is planned; its key stays by content. When each last ran is the lead's observation of
     its recorded key changing (`LastCatalogue::observe`, kept in `publishing.json`; not known: due).
   - **3D buildings** (`docs/buildings3d.md` §3.3; `agent::build::bld_work`): `bld-fetch`, a prune,
     `bldprep` per z6 tile, then `bldtiles` once a tile and its 8 neighbours are prepared, in the
     regions' order.

   The trains', landmarks' and buildings' work is listed after the regions'. Last, in idle time: the
   mids of z6 tiles current without one, each made again with `--expect-same` (`scenic-build
   trees|terrain|slope --expect-same`: a pack differing from the manifest fails the job).
5. **A map update** (the lead's `catalog` step, `LEAD_ONLY`) whenever the served files, the regions
   or which of them are done change
   (`build::catalogue_key`), at most one each `publish::CATALOGUE_EVERY_S` (a minute) since the last
   began. It waits while the map tiles or the road index are left to draw (`build::CATALOGUE_GATE`)
   or a hand-off of theirs waits to be merged. That wait is counted from when a map update due was
   first held back, whether or not one was made before (`Publish::held_for`: the lead's agent keeps
   that time in `publishing.json`, `LastCatalogue::held_at`, so a restart doesn't reset it; a new
   lead's agent, with a record of its own, starts the count afresh). It's reset by each map update
   made, and when none is held back, none is due and none waits out its minute: past
   `publish::CATALOGUE_CAP_S` (ten minutes) one goes out with what's drawn and merged, its minute
   allowing, the status saying which held it (the map tiles or the road index to draw, or their
   hand-offs waiting to be merged). It records as built (`--ready <id>=<outline
   digest>,…`) the regions done whose z6 tiles are merged, whose map tiles are drawn and merged and
   whose slope and tree cover are made, and the others as the map had them; the status
   says why a done region isn't yet ("waiting to be merged", "map tiles to draw", "slope and tree
   cover to make"). A z6 tile's hand-off waiting holds no map update: it goes out with a later one.
   - **One batch appended to the map's log** (docs/formats.md, The map and its log). The step
     (`scenic-build catalog --post <file>`) reads the map from the lead (`coordwire::map_now`),
     builds the whole served map from the records (the staged files, each region's files, the
     coverage, the credits, the elevation labels: a catalogue), each file's size the records' or the
     map's (the NAS looked at only for a file neither sizes: the `catalog-stats:` line's `stated`),
     and posts it to its agent as a file (`maplog/posted.json.zst`). At the job's end the agent's
     writer (`agent::publish::MapLog`, a thread of its own, never the agent's loop) takes it, makes
     its entries one at a time against the map, appends the difference as one batch with the names
     it frees, and checks the map equal to what was posted (a mismatch is logged, `maplog:
     MISMATCH`). The batch's `seq` is the step's number: the head's next. A map that changes nothing
     appends nothing. The step's next post replaces one not taken yet.
   - **Consistent:** the gate decides what goes into a batch, and every client takes a batch
     whole, so a z6 tile's base pack, road values, hi data and hi packs change in one batch and the
     map is never seen half updated.
   - **Held for review:** while the pool's `hold-catalog` is on, the job is `catalog-held`: the map
     it would post goes to the lead's disk instead (`--held`: `maplog/held/<seq>.json.zst` in its
     agent's folder, the newest three; its coordinator serves the newest for review, `GET
     /map/held`), the plan reads its regions from there, and the map isn't updated. The hold
     lifted, the step's next run appends that map, made again from the records, as one batch.
   - **Rolling back:** the map is never set back to an earlier `seq`; a bad update is fixed by the
     next. (`publish.sh --rollback` rolls the app back, not the map: App publishing, below.)
   - **Planned** (with #880's incremental planning): build each batch from the records that
     changed since the last update, a whole build kept as the check; today every update builds the
     whole map and the writer finds the difference.
6. **Daily:** the backup. **GC** whenever its queue has a chunk or a sweep is due (docs/storage.md, GC).

**Planned:** stale work after step-version bumps done oldest first in idle time; registers, Overture
and timetables refetched every ~6 months.

**Interruptions.** Any Mac may be asleep, away or unplugged at any time; nothing depends on it being
available. Until work is done, the map stays as its last update left it.
- When the NAS goes, the agent freezes the job (`SIGSTOP`) and resumes it (`SIGCONT`) when it's back.
- Sleep often breaks SMB handles, so a job touching the NAS restarts after wake.
- **Kills** lose only the target under way: each target is noted done as it's saved. The OSM pass is
  a chain of stages with completion markers. The planet's copy and the mirror resume by byte range.
- **Atomic writes** (docs/storage.md); **caches are disposable**.

**Status.**
- `scenic status` (the lead, its jobs, what waits, the checklist by stage and step, the regions;
  its flags: a Mac idle while work it could take waits (refused for its room, the first target
  past it, what it needs and what the Mac is short of, each by how much, then every other target
  past it by step), a job whose work stopped moving (stuck),
  a map update due that hasn't gone out, docs/pool.md
  §10, Flags; `--flags` alone, with the pool's warnings and the failures
  since a time, as tools/dev/health.sh reads them),
  `scenic steps` (the steps table: docs/pipeline.md), `scenic clean [--deep]`, `scenic room` (Room on the
  disk, above), `scenic nas-room` (the NAS reserve, above), `scenic memory` (the memory floor, the memory the Mac keeps available: docs/pool.md §7.1).
- The app's status bar: the NAS or map server out of reach, new data or a new app.
- **The menu bar item** runs `scenic menu` (`agentcore::menu`, every 5 s, 10 s at most), which
  reads this Mac's disk alone, never the NAS (docs/macs.md, The menu bar): this Mac's agent's status, and
  on a member the build in a line as the lead's last beat answer carried it (`agent/lead-view.json`:
  its state, its pause, when the lead answered). An agent or a lead not heard from for ten minutes (the status's `out_of_touch_s`, the pool's
  `OUT_OF_TOUCH_S`) shows as out of touch. The menu prints what the agent says (task #846): each
  Mac's state (`verdict`; on the lead the build's, `build`: `Status::build_said`, the line its
  members are told), this Mac's pause's stage (`hold`) and the checklist's counts, and the
  lead's flags (its status's `flags`; on a member, its lead line's); it lists
  every running job, slot by slot. A Mac whose loop hasn't finished a round for longer than its
  agent's stuck threshold (the status's `loop_age_s`, counted on from its `beat`, past its `loop_stuck_s`, `beat::LOOP_STUCK`,
  task #899) gets a line "<Mac>: loop stuck 6 min, in <phase>" (`loop_phase`, the loop's phase
  then); its status still beats on its own timer, so it isn't out of touch.
  - **Its menu** (any click on the icon, left or right; its items in sentence case): the state,
    this Mac's memory and caches, and a line when this Mac's agent runs another app than the menu
    bar's (its own status's `app`); Pause building (Option: Pause building now) or Resume building;
    Pause this Mac or Resume this Mac; Cancel <each running job> (Option: rerun on a newer app);
    Clear the build caches; Clear caches deeply; Open the map on this Mac; Open the build log; Show
    the Scenic window; Quit Scenic. The build page is the browser's (docs/coordinator.md §7).
  - Its timers run in the run loop's common modes, so it updates while a menu is open
    (`scenic-status --menu-proof`).
  - **The input check** (docs/inputs.md §4.7): a held input badges the icon, its menu has a line per
    held unit (Accept its warnings; Show on the build page, in the browser). `scenic status` and
    `scenic inputs` print the units' states; the build page shows a banner
    per held unit.

**Determinism:** the same inputs give the same bytes, on any machine: sorted
outputs, no hash-map order, reductions independent of thread count, and every transcendental
function from one implementation (the `det` crate, over `libm`; `clippy.toml` refuses the
platform's), and the geometry (the Earth, the Web Mercator, the box-grower, the even–odd test) once,
in `roadcore::geo`. Checked per step by hand and by
`tools/check/`; planned: a "build twice, compare hashes" test per step.

**Validation:** every upload is read back and checked against its hash, and a map update fails on a
missing file. A held map is compared with the current map by hand. Planned: decode checks,
plausible ranges, and holding a map update when a z6 tile loses over 20 % of its ways without its coverage
shrinking.

**Tests:** a test holds on any Mac in any state, so none turns on the wall clock, the real machine
or its siblings' order:
- A decision is a function of its inputs, the time among them (`edit_held`, `runs_at`).
- Code that waits takes a clock (`store::clock`: `Offload::clock`, `Shared::clock`,
  `Side::set_clock`); tests use a virtual clock and count waits rather than time them.
- The agent reads its Mac through `cond::Mac`, fixed in tests (`Mac::TEST`), the disk's free space
  set (`room::TEST_FREE`, `free_set`).
- Exchanges with real threads or processes hold on gates, not sleeps.
- What must happen eventually is waited for, bounded only by a five-minute watchdog that says what
  never came.
- File times come from the time the code is given, or far off.
- A test that would see other tests' work runs alone in its own process. Unit tests are offline.
  Tests reading real data (the NAS, `data/build`) are `#[ignore]`d.

**Format bumps:** publish an app that reads both forms, then the data; drop the old reader once
everything is rebuilt.

**App publishing:** `tools/app/publish.sh`, run on the test Mac, the M1 (its suite runs there:
`tools/app/test-mac.zsh`; on another Mac it stops before building, unless the PM asked for tests
there, testing.md's "Where a test run goes"), with the "Scenic Code Signing" identity in its login
keychain and the app installed (`tools/app/install.sh`), reaching the lead, at home or away (over
ssh too: it puts brew's and rustup's folders on the PATH itself and takes the rest from mise.toml,
so no shell profile is needed). A release goes live on **the lead** (The lead's releases, below), over
HTTP: the app's ~840 files as one archive. It
1. builds the tip of origin's main, fetched now, in its own snapshot
   (`~/Library/Caches/scenic-publish/tree`, kept as a build cache), whatever this checkout holds,
   with that commit's own scripts: it takes the commit's `tools/` and `scripts/` into a scratch
   folder and runs that `publish.sh` in its place, in this checkout, so the checkout's own scripts
   (its edits, its branch, however far behind it is) play no part and the checkout may change while
   it runs (a rollback runs as it is: it builds nothing); a step of the release's that fails (a file
   `services_stage` can't copy) stops it;
   refuses without the signing identity, or when codesign can't use its key unprompted;
2. reads the lead's live release (through this Mac's installed app's `scenic releases`) and
   stops there when the lead's coordinator doesn't answer; refuses while the lead's role's old name appears in the code, docs or UI (the task board's list
   of where tasks ran, `tools/devtools/schema.mjs`, exempt), or when its commit doesn't contain the live version's (below);
3. builds the server and pipeline, and runs the release server through `crates/server/tests/serves.rs`
   (below), on this Mac, before the suite: the suite's run of it starts the test profile's program,
   this one the program published (the test's binary run with `CARGO_BIN_EXE_server` naming it);
4. runs the crates' tests, the type check and the web build, and checks every Python step loads
   from a copy of `dem/` in a fresh environment and passes pyflakes. Among the tests, the built
   server on a fixture map (`crates/server/tests/serves.rs`: packs written with the build's codecs,
   the program on a free port, no NAS) answers every route the app starts with (`/api/ping`,
   `/api/meta`, `/api/catalog`, the page) and a terrain, road, slope and depth-shade tile, as stored
   and made from an ancestor (past one from before the shading's encoding and one that won't
   decode), each 200 with a body that decodes;
5. signs the programs and Scenic.app;
6. puts the app's folder together in a scratch folder and packs it as the version's archive (a
   gzipped tar of its files, modes kept: `app_pack`), makes its manifest (every file's SHA-256 and
   the archive's, `app_manifest`), and puts it live on the lead (`lead_install`, through the
   snapshot's own `scenic releases`): the lead's releases read, the order checked (`fast_forward`,
   on the lead's live release, a rollback since the publish began refusing it), the archive
   uploaded and put live from the live version read; the lead checks the archive's SHA-256, unpacks
   it and checks every file's, and takes it only while that version is still live. Refused for
   that (another publish or a rollback went in meanwhile), it reads and checks again, up to three
   times. A push that fails otherwise counts as live when the lead's releases, read again, say so
   (its answer lost after the lead took it).

**The lead's releases** (#1118, docs/coordinator.md §10): the lead keeps the live release (its
archive and manifest) and the one before, and serves them over HTTP with the workers' key; every
Mac's updater fetches from it (docs/macs.md, The updater). It checks every upload as the updaters
check it and takes a release only over the live one the publish names (its `base`), under the
releases' lock: the order is checked on the publishing Mac (it needs git), the lead's compare
keeps two publishes from both going in over one. Every Mac holds the lead's two releases
(`~/Library/Application Support/scenic/app/releases/`), so a Mac made the lead serves them as they
were. The lead down, nothing is published and the updates wait.

Two publishes may run at once: the second takes a second tree (`tree-2`, kept as a build cache
like the first, failed builds included, and removed by a publish that finds it unused for 3 days;
each publish prunes the `target/` of the tree it builds in; a third waits, polling every 2 s and
saying so once, until one of the two frees, never making a third tree), and
its tests wait for the first's (`tests.busy`, per Mac); the lead takes the second only over the
first (its compare of the `base`, under the releases' lock), so the second, refused, reads the
lead's releases again and goes in after it. Two publishes' suites take the test Mac's publish slot
in turn (tools/app/remote-tests.sh's slot 0). A publish installs only when its commit contains the live
version's (fast-forward; a live commit published since this one's fetch is
fetched): one of an older or diverged commit fails, saying so, as does one begun before a rollback
(a rollback waits for no publish). Its last line is
`published <version>` or `publish: FAILED, nothing published (exit N)` (the lead unreachable, a
check failed, the lead refused it), or, when the push failed and the lead's releases couldn't be
read after it, `publish: FAILED, unknown whether <version> went live on the lead` (`scenic
releases` says).

`publish.sh --rollback` puts the release before back live on the lead (`lead_rollback`, through this Mac's installed app: the lead's two releases read, then swapped only from them), unless the previous version is before the live one's rollback floor (its commit doesn't contain the commit the first line of `tools/app/rollback-floor` names in the live one's tree, `lib.zsh`'s `rollback_ok`; the refusal quotes the file's why): once a change after which an older app can't run the pool safely is on origin's main, the floor is raised to its commit, with why (`tools/app/guards.sh` refuses a floor that isn't the full id of a commit the tree contains), and a fix goes forward instead. The floor is now task #1595's coverage answering code by its digest (`96bd86937`): an app before it reads a coverage record's `answering` only as a number, and this one writes the digest's text, so there every record put since would read as unparsed and its target run again. Before it, task #1002's reader of both shapes of the unverified uploads (`68b23234b`): an app before that reads `pending` only as an object, and this one writes a list (docs/formats.md). Older still, before task #1175's last change (`8bcf6142e`), an app writes the lead's contact to the NAS's removed `state/coordinator.json`, where an app from before task #1119, unsafe beside this NAS, finds the lead again. A first line that isn't a full commit id refuses the rollback (an abbreviation, a branch name or a tag would resolve to something else); a commit missing here even with origin's main fetched refuses the rollback, saying which. The agent never fetches from git.

The publishing Mac's signing identity, set up once by the owner at that Mac (the key never leaves
the keychains). An ssh session can't use the login keychain the desktop unlocked, so a Mac that
publishes over ssh (the mini) keeps the key in a keychain of its own, which publish.sh unlocks with
the password beside it (`~/.config/scenic/signing-keychain-pass`, mode 600): `security create-keychain`
`~/Library/Keychains/scenic-signing.keychain-db` with a new password, `set-keychain-settings` (no
auto-lock), `security import` the .p12 exported from the M1 with `-T /usr/bin/codesign`,
`set-key-partition-list -S apple-tool:,apple:,codesign:` on it, add it to `security list-keychains -d user`,
save its password in that file, and delete the .p12. A Mac publishing at its desktop uses its login
keychain as before.
The check: `ssh m6 'security unlock-keychain -p "$(<~/.config/scenic/signing-keychain-pass)" ~/Library/Keychains/scenic-signing.keychain-db && cp /usr/bin/true /tmp/t && codesign -s "Scenic Code Signing" -f /tmp/t'`.

**Programs:** three binaries: `scenic` (the user's command and the agent), `scenic-build` (the
build steps) and `server`. The programs the steps and tasks run are scenic-build's tools,
`scenic-build tool <name> …` (`agentcore::cli::TOOLS`, src/bin/tools/): the `unit` job's `extract`,
`elev`, `areaflags`, `landcover`, `tile`, `scenic-metrics` (rail runs `extract` and `railfreq`, tree
cover `trees`, the tasks `trees`, `bldtile`, `terrainsub`), and `lakefill` and
`scenic-polar` run by hand. Jobs and tasks name a tool as a program (a task's spec its `prog`), and
`agentcore::cli::program` runs it from the app version's own folder: through its scenic-build, or,
in a version from before #917, its binary of that name; so a task offered by one version runs on a
worker with the other. One binary for them all links the library once (measured on the M1, 1 Nov 2026, release: the
shipped binaries 112 MB as 13 files, 84 MB as 3; the binaries' phase of a release build, 15 thin-LTO
links side by side, 17 min, then 5.5 min). `scenic` stays apart: the agent is a launchd program under its own signing
identifier (`local.scenic.agent`), which Network privacy and the firewall know it by (docs/macs.md);
`server` is its own crate, signed `local.scenic.server`. The app also carries `dem/` (the Python
steps), Scenic.app, `web/`, `fonts/` and `services/`, the dev tools app and the map's site in Caddy, which the Mac mini runs
beside it (`tools/app/services.zsh`, docs/macs.md, Services). The Python steps run in one environment per lock file
(`dem/uv.lock` with `dem/.python-version`), in `~/Library/Application Support/scenic/pyenv/<key>/`
beside the versions, never inside one, and shared by every version with that lock
(`jobrt::pyenv`): `install.sh` makes it (`scenic-build pyenv`), and a Python step makes it when
it's missing (an update with a new lock). It's made by `uv sync` into a `.tmp-` folder and renamed
into place, one making per lock file at a time (a flock on `pyenv/.lock-<key>`). The updater removes an environment no installed
version uses a day after its last use. `tools/app/install.sh` gives the agent a PATH with uv, osmium, zstd
and Java 21.

**Command lines:** every program checks its arguments before it does anything. `--help` (or `-h`)
prints its usage and exits 0; an unknown flag, command or argument, a flag without its value or
given twice, or two that can't go together is refused with the usage (exit 2). Nothing is run
either way: no default action on a typo. The Rust binaries parse with clap: each one's definition
is in `agentcore::cli` (the server's in its `main.rs`), where the agent's tests also check the
command lines it makes for its jobs and tasks (`cli::check_command`); `scenic-build`'s steps read
their flags by name from the line clap checked. `scenic-status` (Swift) has a small parser of the
same rules (`argsProblem`; a mode at a time). The shell tools in `tools/` do the same with a `case`
on their arguments, first thing. `crates/pipeline/tests/cli.rs` runs every binary of the workspace
with `--help` and a flag it doesn't take, in an empty home (a new binary fails it until added to
`agentcore::cli`), checks the calls in the docs and in `tools/` against the definitions, and that
every shell tool checks its arguments; `crates/server/tests/cli.rs` does the same for the server.
Planned: the launcher (`tools/launcher/launcher.c`, one argument, its run file's name, else exit 2)
taking `--help` too (a change to it changes its signature's hash, so it's done on its own).
