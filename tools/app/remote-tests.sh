#!/bin/zsh
# Runs a test command on the test Mac, in the source tree given, within the test Mac's capacity: the
# test Mac is the PM's own Mac, where every agent works (tools/app/test-mac.zsh's is_test_mac, the
# M1), so the run is here. On another Mac it runs only when the PM asked for tests there
# (test-mac.zsh's tests_local: SCENIC_TESTS_LOCAL or SCENIC_CHECK_LOCAL set, or the PM's
# .claude/tests-local), outside any slot; else it runs nothing: a line "remote-tests: NOT RUN: <why>
# …" and exit 3 (`refuse`; the owner's rule, 31 Oct: tests run on the test Mac, and a run elsewhere
# in its place had passed check.sh silently, task #668's review). Its exit status is the command's.
# (Task #442: the heavy test runs of tools/dev/check.sh and tools/app/publish.sh go to one Mac, a
# bounded number at a time, so its builds and the pool's jobs keep going.)
#
#   tools/app/remote-tests.sh <key> <source dir> <shell command>
#
# The key names the run in its slot: an agent's own runs', its worktree's folder name; check.sh's
# tests part's, <name>.check (#1524); publish.sh's, `publish` (its own slot, below).
# The command runs in the source dir under `mise env` of the tree, with 8192 open files and its
# stdin closed, at the default QoS and its builds below it (low_builds, #1583: rustc at utility
# priority, `taskpolicy -c utility`, through this Mac's sccache when it has one), so one slot's
# build gives the cores to another's tests, and a build alone has them all. It prints this Mac's
# rustc, cargo and nextest versions first.
# As many runs at once as the test Mac's capacity's slots (capacity, below: from its cores and memory,
# or ~/scenic-check/capacity), each with its share of the cores the pool's jobs leave as test
# threads (pool_busy); publish's run (key `publish`, publish.sh's alone: SCENIC_PUBLISH) in a slot of
# its own besides, which has the test Mac to itself (#1563, reserve_all): while it runs no other run
# starts, it takes every check slot as it frees, and its tests start once the runs under way have
# ended (wait_alone, called by its command), its test threads then held from the pool's jobs there
# for its run's length (hold_tests, #1570: the agent lowers their threads to the cores left); slots
# in ~/scenic-check/.slots, each naming its process and its start time; a gone process's slot is
# freed); the rest wait for one, up to 30 min (behind publish's run, as long as it lasts), then
# refuse. A measurement run (#1575: its command marked #perf or #repro, or setting SCENIC_PUBLISH
# under another key, is_measure) takes a measurement turn first, one at a time by default
# (take_turn), then a slot as any run.
# Each run is recorded for the dev job dashboard (tools/dev/devjob.py wrap, the script run again
# under it): its waits for a slot and a turn, the compiles, each suite and each test, from what it
# prints.
self=${0:A}
setopt extendedglob
# Owner ids (proc_id, proc_alive) are tools/app/lib.zsh's; which Mac is the test Mac, test-mac.zsh's.
lib=${self:h}/lib.zsh
(( $+functions[proc_id] )) || source $lib
source ${self:h}/test-mac.zsh
[[ -n ${SCENIC_TESTS_TRACE:-} ]] && set -x

loadavg() { sysctl -n vm.loadavg | tr -d '{}' | awk '{print $1}'; }
versions() {  # the toolchain this Mac runs
  print -r -- "remote-tests: $1: $(rustc -V 2>&1 | head -1); $(cargo -V 2>&1 | head -1); $(cargo nextest --version 2>/dev/null | head -1 || true); NAS $([[ -d /Volumes/personal/projects/scenic-roads ]] && print mounted || print absent)"
}

slot_wait=${SCENIC_TESTS_SLOT_WAIT:-1800}  # (seconds a run waits for a slot or a measurement turn, 30 min; shorter in this script's test)
agent_home=~/"Library/Application Support/scenic/agent"

# The test Mac's capacity (#1539): how many checks' runs it takes at once and how many test threads
# each runs, so together they stay within its cores (20 Nov: three runs of 14 threads each, their
# tests' own threads and builds beside, put a 14-core Mac's load at 108-229, and tests of 14-17 s
# alone timed out at 3 min). Derived from its cores and memory: a slot per 4 cores and per 12 GB,
# the fewer (the M1, 10 cores and 16 GB: 1), each run's test threads its share of the cores the
# pool's jobs leave, over the check slots taken as it starts (its own too: share_out reads them)
# and two threads a test (RAYON_NUM_THREADS), within what the other live runs' tests take, rounded
# down, one at least (the M1 with no pool: alone 10 / 1 / 2, 5; derived with no runs read, as
# every slot taken). So every slot's tests at once stay within those cores (#1583: the tests, at
# the default QoS, outrank the pool's jobs only within that share; read from the jobs' own CPU,
# which a share past it would starve, reading fewer busy cores at the next run).
# Publish's run (key `publish`, publish.sh's alone: SCENIC_PUBLISH in its environment)
# has its own slot besides (slot 0: it never waits behind a check) and every core: it comes first,
# and while it runs the test Mac takes more than its cores. Set otherwise by ~/scenic-check/capacity,
# lines `slots=<n>` and `threads=<n>` (either, each a whole number from 1 to 999; spaces, CRs and `#`
# comments left out; a key given twice, the last; also `publish_threads=`, `publish_wait=` (minutes)
# and `measures=`, the measurement runs at once), which every run reads as it starts, printing each
# line it doesn't take, a key given again, and a folder or unreadable file in its place (the
# capacity then derived). Each run says its slot, the slots and its threads, and where each was set;
# the dev jobs page records them. A caller's own NEXTEST_TEST_THREADS (or nextest's --test-threads)
# is taken as it is. Builds aren't shared out: a run's cargo builds with every core, below every
# run's tests (low_builds, #1583: a check's compile is the larger part of its time, and its tests
# are what time out).
capacity() {  # <capacity file> <cores> <memory GB> [<cores the pool's jobs keep busy> [<check slots taken, this run's too: every slot by default> [<cores the other live runs' tests take>]]]: reply=(<slots> <test threads a run> <where each was set> <publish's test threads, set, or none> <publish's wait for the other runs, s> <measurement runs at once>)
  local f=$1 cores=$2 gb=$3 pool=${4:-0} slots threads line k v n=0 from_s from_t pthreads= pwait=$(( 30 * 60 )) measures=1
  local -A at  # (the line each key was read from)
  slots=$(( cores / 4 < gb / 12 ? cores / 4 : gb / 12 )); (( slots < 1 )) && slots=1
  from_s="derived: $cores cores / 4, $gb GB / 12"
  if [[ -e $f && ( -d $f || ! -r $f ) ]]; then
    print -r -- "remote-tests: $f is a folder or can't be read: not read, the capacity derived"
  elif [[ -e $f ]]; then
    while IFS= read -r line || [[ -n $line ]]; do
      (( n++ ))
      line=${${line%%\#*}//$'\r'/}; line=${${line##[[:space:]]#}%%[[:space:]]#}
      [[ -z $line ]] && continue
      k=${${line%%=*}%%[[:space:]]#}; v=${${line#*=}##[[:space:]]#}
      if [[ $line != *=* ]]; then print -r -- "remote-tests: $f line $n: $line isn't <key>=<value>: not read"
      elif [[ $k != (slots|threads|publish_threads|publish_wait|measures) ]]; then print -r -- "remote-tests: $f line $n: $k=$v: unknown key (slots=, threads=, publish_threads=, publish_wait=, measures=): not read"
      elif [[ $v != <1-> || ${#v} -gt 3 ]]; then print -r -- "remote-tests: $f line $n: $k=$v isn't a whole number from 1 to 999: not read"
      else
        [[ -n ${at[$k]} ]] && print -r -- "remote-tests: $f line $n: $k given again (line ${at[$k]}): this line's $v read"
        at[$k]=$n
        case $k in
          slots) slots=$(( 10#$v )); from_s="set in $f" ;;
          threads) threads=$(( 10#$v )); from_t="set in $f" ;;
          publish_threads) pthreads=$(( 10#$v )) ;;
          publish_wait) pwait=$(( 10#$v * 60 )) ;;
          measures) measures=$(( 10#$v )) ;;
        esac
      fi
    done < $f
  fi
  if [[ -z $threads ]]; then
    local free=$(( cores - pool < 1 ? 1 : cores - pool )) live=${5:-$slots} others=${6:-0} left
    (( live < 1 )) && live=1
    threads=$(( free / (2 * live) )); left=$(( (free - others) / 2 ))
    (( left < threads )) && threads=$left
    (( threads < 1 )) && threads=1
    from_t="derived: $cores cores"; (( pool )) && from_t+=" less $pool the pool's jobs keep busy"
    (( others )) && from_t+=" less $others the other runs' tests take"
    from_t+=" / $live slots taken / 2 threads a test"
  fi
  reply=($slots $threads "slots $from_s; threads $from_t" "$pthreads" $pwait $measures)
}

# Measurement runs (#1575): an agent's runs that time tests or imitate a publish (a whole crate's
# suite, every plan test) are the heaviest the test Mac takes, and nothing paced them: on 20 Nov
# they stacked with each other and with the checks, and one held publish's tests back 307 s. A run
# is one when its command is marked so: `#perf` or `#repro` in it as a word (the marks test-guard
# lets a --release or --workspace run through by), or SCENIC_PUBLISH set under a key that isn't
# publish's (the plan tests' full set, publish's own). It takes a measurement turn before its slot
# (take_turn): `measures=` of the capacity file at once (one by default), each in a check slot of
# its own as any run, so beside the checks within the slots' capacity, never more. Publish first:
# behind publish's run a measurement waits as any run does, its turn too.
is_measure() {  # <key> <command>: 0 when the run is a measurement
  [[ $1 != publish ]] || return 1
  [[ " $2 " == *[[:space:]\;\(\&\|]\#(perf|repro)[^[:alnum:]_-]* || $2 == *SCENIC_PUBLISH=* ]]
}

# A measurement run's turn, before its slot: turn <n> is ~/scenic-check/.slots/m<n>, taken by mkdir
# and naming its run as a slot does (freed with its slots, free_mine; a gone run's freed as a gone
# slot is, free_stale_slot). None free, it waits, 30 min at most, behind publish's run without
# trying one, that wait not counted (as take_slot). Says what it waits for at once (behind
# publish's run, again every 5 min with the time so far). REPLY: the turn; 1 when none came.
take_turn() {  # <base> <measures> <owner>
  local base=$1 n=$2 mine=$3 s waited=0 behind=0 said=
  mkdir -p $base/.slots
  while true; do
    if publish_holds $base; then
      if [[ $said != publish ]] || (( behind % 300 == 0 )); then
        print "remote-tests: a measurement run (#perf, #repro or SCENIC_PUBLISH): the test Mac is publish's run's (slot 0 since $(date -r $(stat -f %m $base/.slots/0) +%H:%M:%S)): waiting for it to end$( (( behind )) && print ", $behind s so far")"
      fi
      said=publish; sleep 5; (( behind += 5 )); continue
    fi
    for s in {1..$n}; do
      if mkdir $base/.slots/m$s 2>/dev/null; then
        print -r -- "$mine" > $base/.slots/m$s/owner
        [[ $(cat $base/.slots/m$s/owner 2>/dev/null) == "$mine" ]] || continue
        REPLY=$s
        (( waited + behind )) && print "remote-tests: got a measurement turn after $(( waited + behind )) s"
        return 0
      fi
      free_stale_slot $base m$s
    done
    [[ $said != turns ]] && print "remote-tests: a measurement run (#perf, #repro or SCENIC_PUBLISH): the test Mac's $n measurement turns are taken ($(owners $base/.slots/m<1->/owner(N))): waiting"
    said=turns
    (( waited >= slot_wait )) && return 1
    sleep 5; (( waited += 5 ))
  done
}

# The pool's jobs on this Mac (#1563): the cores its agent and every process under it (its jobs:
# scenic-build and theirs) keep busy, and every program of the app's (`scenic`, `scenic-build` from
# ~/Library/Application Support/scenic/app/<release>/) with what is under it: a job outlives its
# agent's restart (every publish restarts it), adopted by the new one but no longer its child (its
# wrapper's parent is launchd). From ps's %cpu (a decaying average over about the last
# minute), read only. A run's share is of the cores they leave: they run at utility priority and
# the tests above it (low_builds), so a share past those cores would take theirs. Prints "<whole cores, rounded> <cores, a tenth>
# <processes>". (SCENIC_TESTS_PS names a file of `ps -axo pid=,ppid=,pcpu=,args=` lines read in its
# place: this script's tests'.)
pool_busy() {
  { if [[ -n ${SCENIC_TESTS_PS:-} ]]; then cat $SCENIC_TESTS_PS; else ps -axo pid=,ppid=,pcpu=,args=; fi } | awk '
    { kids[$2] = kids[$2] " " $1; cpu[$1] = $3; a = $0; sub(/^ *[0-9]+ +[0-9]+ +[0-9.]+ +/, "", a)
      if (a ~ /(^|\/)scenic agent( |$)/ || a ~ /\/Application Support\/scenic\/app\/[^\/]+\/scenic(-build)?( |$)/) q[++n] = $1 }
    END { t = 0; c = 0
      for (i = 1; i <= n; i++) { p = q[i]; if (p in seen) continue; seen[p] = 1; t += cpu[p]; c++
        m = split(kids[p], ks, " "); for (j = 1; j <= m; j++) q[++n] = ks[j] }
      printf "%d %.1f %d\n", int(t / 100 + 0.5), t / 100, c }'
}

# Publish's test threads (#1563): its own setting (publish_threads=), else the cores the pool's jobs
# leave, at least half of them (the lead counts at most half a Mac's cores as busy outside the pool,
# agentcore's coord::sched::outside_cores, so a busy pool's jobs keep the rest). REPLY: why.
publish_share() {  # <cores> <pool's busy cores> <publish_threads set, or empty>: REPLY the threads, reply[1] why
  if [[ -n $3 ]]; then REPLY=$3; reply=("publish_threads set in the capacity file"); return; fi
  local half=$(( ($1 + 1) / 2 )) t=$(( $1 - $2 ))
  (( t < half )) && t=$half
  REPLY=$t; reply=("$1 cores less $2 the pool's jobs keep busy, half of them at least")
}

# A run's share of the test Mac, once it has its slot: its test threads exported
# (NEXTEST_TEST_THREADS, RUST_TEST_THREADS; a caller's own, exported in its command, after), a
# check's from the capacity less the pool's jobs (pool_busy); for publish's run, every check slot
# taken (reserve_all, in the background) and SCENIC_TEST_MAC_ALONE naming its wait (wait_alone), its
# tests' threads publish_share's as they start (every core until then). REPLY: the threads;
# reply[1]: where they came from, said on the run's line.
share_out() {  # <base> <slot> <slots> <cores> <owner>
  local base=$1 p=($(pool_busy)) t s o live=1 others=0 c
  # (A check's share, of the check slots taken as it starts, its own too, and within what the other
  # live runs' tests take: each slot's `cores`, written below; one without, a run starting, its whole
  # share of every slot. #1583: sized by every slot, a lone check on a free 14-core Mac had 2 test
  # threads, its tests 170 s against 87 s at 5.)
  if [[ $2 != 0 ]]; then
    for s in $base/.slots/<1->(N/); do
      [[ ${s:t} == $2 ]] && continue
      o=$(cat $s/owner 2>/dev/null)
      [[ -n $o ]] && proc_alive "${o% *}" || continue
      (( live++ ))
      c=$(cat $s/cores 2>/dev/null)
      [[ $c == <-> ]] || c=$(( ($4 - ${p[1]}) / $3 ))
      (( others += c ))
    done
  fi
  capacity $base/capacity $4 $(( $(sysctl -n hw.memsize) / 1073741824 )) ${p[1]} $live $others >/dev/null
  local how=$reply[3] pthreads=$reply[4] pwait=$reply[5]
  if [[ $2 == 0 ]]; then
    ( trap - TERM HUP INT EXIT; reserve_all $base $3 "$5" ) </dev/null >/dev/null 2>&1 &
    typeset -g g_reserver=$!
    local w=$base/.slots/0/alone-wait
    { print -r -- '#!/bin/zsh'; functions loadavg pool_busy publish_share hold_tests wait_alone
      print -r -- "wait_alone ${(q)base} $3 $pwait $4 ${(q)pthreads} ${(q)5} ${(q)agent_home}"; } > $w
    chmod +x $w
    export SCENIC_TEST_MAC_ALONE=$w
    t=$4; how+="; publish's own slot, every check slot taken as it frees (none starts meanwhile), its tests' threads set as they start (publish_wait $(( pwait / 60 )) min)"
  else
    t=$reply[2]; how+="; the pool's jobs keep ${p[2]} cores busy"
  fi
  # (A test's own threads: RAYON_NUM_THREADS, read by rayon's pools and the tests' own threads,
  # pipeline's case_threads; two, so a test's parallel code runs parallel, as the code it tests
  # does, and a check's tests count two threads each in its share: capacity.)
  export NEXTEST_TEST_THREADS=$t RUST_TEST_THREADS=$t RAYON_NUM_THREADS=2
  [[ $2 != 0 ]] && print -r -- $(( 2 * t )) > $base/.slots/$2/cores
  REPLY=$t; reply=("capacity: $how; 2 threads a test")
}

# Builds below tests (#1583): a run's command runs at the default QoS and its rustc at utility
# (`taskpolicy -c utility`, inherited by what rustc starts: the linker), through RUSTC_WRAPPER, this
# program (written when it differs), so where one slot's build meets another's tests, the tests have
# the cores, and a build alone still has every core. QoS decides it, not nice: on a 14-core Mac (21
# Nov, 14 spinners a side for 15 s) nice 0 against nice 20 split the cores evenly at one QoS,
# utility or default, while default against utility went 27 to 1, and utility alone did 0.65 of
# default's work; a lower clamp (background, or DARWIN_BG) left a build alone 2-5 % of utility's.
# The pool's jobs run at utility (agentcore's jobs.rs): they share the cores with a build and give
# them to tests, whose threads, every slot's together, are within the cores the jobs leave
# (capacity). Through this Mac's sccache when it has one (those it compiles in its server, at the
# QoS that server started with, as the first build to need one ran). Not wrapped: the build scripts
# cargo runs (build.rs programs, CMake's GEOS among them), at the command's QoS.
low_builds() {  # <wrapper file>: RUSTC_WRAPPER exported naming it
  # (SCENIC_TESTS_SCCACHE names a stand-in for sccache: this script's tests', which start no server.)
  local sc=${SCENIC_TESTS_SCCACHE:-/opt/homebrew/bin/sccache} w
  if [[ -x $sc ]]; then
    export SCCACHE_DIR=~/Library/Caches/scenic-sccache SCCACHE_CACHE_SIZE=10G
  else sc=; fi
  w="#!/bin/sh"$'\n'"exec /usr/sbin/taskpolicy -c utility ${sc:+$sc }\"\$@\""
  if [[ $(cat $1 2>/dev/null) != "$w" ]]; then
    { print -r -- "$w" > $1.$$ && chmod +x $1.$$ && mv -f $1.$$ $1 } || { rm -f $1.$$; return 1 }
  fi
  export RUSTC_WRAPPER=$1
}

publish_holds() {  # <base>: 0 while publish's run holds slot 0 (its process alive); REPLY its owner line
  REPLY=$(cat $1/.slots/0/owner 2>/dev/null)
  [[ -n $REPLY ]] && proc_alive "${REPLY% *}"
}

# The test Mac to publish alone (#1563): publish's run, in slot 0, takes every check slot as it
# frees (mkdir, as any run takes one), so no run starts beside its tests; a run doesn't even try
# while slot 0 is held (take_slot). Runs under way go on to their end: a run can't be paused safely
# mid-test (a stopped test's clock goes on, and nextest's bound and the tests' watchdogs fire as it
# resumes; nextest has no hold between tests that its timer doesn't count). Holding them all, it
# writes .slots/0/alone. In the background for the run's length; its slots go with slot 0 as the run
# ends (free_mine), or, the run killed outright, as any gone run's (free_stale_slot: they name its
# process).
reserve_all() {  # <base> <slots> <owner>
  local s all
  while true; do
    # (Its run gone, killed outright with nothing to stop this: it stops, and what it took is a
    # gone run's.)
    proc_alive "${3% *}" || return 1
    all=1
    for s in {1..$2}; do
      [[ $(cat $1/.slots/$s/owner 2>/dev/null) == "$3" ]] && continue
      all=0
      if mkdir $1/.slots/$s 2>/dev/null; then print -r -- "$3" > $1/.slots/$s/owner
      else free_stale_slot $1 $s; fi
    done
    (( all )) && { print -r -- $(date +%s) > $1/.slots/0/alone; return 0; }
    sleep 2
  done
}

# Publish's tests start once the test Mac is publish's alone: its command runs this, the program
# SCENIC_TEST_MAC_ALONE names (written into slot 0's folder for the run), between its build and its
# tests, so its build goes on beside the runs it waits for. Says what it waits for (each other run,
# its slot, key and since when) at once and each minute, and how it went; past publish_wait (the
# capacity file's, 30 min by default) its tests go on beside what is left, saying so. Prints the test
# threads its tests take (publish_share, the pool's jobs read as the tests start), and holds those
# cores for them in the agent's folder (hold_tests, #1570): the pool's jobs there make room, their
# threads lowered to the cores left. So a test's own threads are two (its share of the cores held:
# one, two at least).
wait_alone() {  # <base> <slots> <bound s> <cores> <publish_threads set, or empty> <owner> <agent's folder>
  local base=$1 t0=$SECONDS said=-60 s o left
  while [[ ! -e $base/.slots/0/alone ]]; do
    left=
    for s in {1..$2}; do
      o=$(cat $base/.slots/$s/owner 2>/dev/null)
      [[ -n $o && $o != "$6" ]] && left+=" slot $s ${o##* } (since $(date -r $(stat -f %m $base/.slots/$s) +%H:%M:%S));"
    done
    if (( SECONDS - t0 >= $3 )); then
      print -u2 -r -- "remote-tests: publish's tests went on after $(( SECONDS - t0 )) s (publish_wait) beside the test Mac's other runs:${left%;}"; break
    fi
    (( SECONDS - said >= 60 )) && { print -u2 -r -- "remote-tests: publish's tests wait for the test Mac's other runs to end (none starts meanwhile):${left%;}"; said=$SECONDS; }
    sleep 2
  done
  local p=($(pool_busy))
  publish_share $4 ${p[1]} "$5"
  local why=$reply[1] held="no agent here: no hold"
  hold_tests $7 ${6%% *} $REPLY && held="held from the pool's jobs ($7/test-hold.json)"
  print -u2 -r -- "remote-tests: the test Mac is publish's after $(( SECONDS - t0 )) s (load $(loadavg); the pool's jobs keep ${p[2]} cores busy, ${p[3]} processes): $REPLY test threads ($why), $held, 2 a test"
  print "NEXTEST_TEST_THREADS=$REPLY RUST_TEST_THREADS=$REPLY RAYON_NUM_THREADS=2"
}

# Publish's tests' hold of the test Mac (#1570): <cores> kept free of the pool's jobs there while
# process <pid> (publish's run) runs, a file in its agent's folder (agentcore's agent::share::hold),
# which the agent reads each loop and keeps as it keeps the owner's in-use share: its jobs' threads
# lowered to the cores left, live, and the lead counting those cores out. Written whole (a rename);
# none without an agent's folder. Freed as the run ends, by a signal too (free_mine, with its
# slots); a run killed outright leaves a hold whose process is gone, which holds nothing (the agent
# checks the process, started by the time the hold was written, each look).
hold_tests() {  # <agent's folder> <pid> <cores>: 0 written
  [[ -d $1 ]] || return 1
  print -r -- "{\"cores\":$3,\"pid\":$2,\"at\":$(date +%s)}" > $1/test-hold.json.$$ && mv -f $1/test-hold.json.$$ $1/test-hold.json
}

# The keys the slots or turns <owner files> name, for a waiting line: none, none said. (Never awk's
# stdin: with no file, it would read the run's, which a caller may hold open, and hang.)
owners() {  # <owner files...>
  (( $# )) || return 0
  awk '{print $NF}' "$@" </dev/null 2>/dev/null | tr '\n' ' '
}

# A slot: publish's run slot 0, any other the first of 1 to <slots> free; none free, it waits, 30
# min at most, but while publish's run holds slot 0 (publish_holds) a run waits for it without
# trying one, that wait not counted in the 30 min. Says what it waits for at once (behind publish's
# run, again every 5 min with the time so far). REPLY: the slot; 1 when none came.
take_slot() {  # <base> <key> <slots> <owner>
  local base=$1 key=$2 slots=$3 mine=$4 s waited=0 behind=0 said=
  local -a order
  mkdir -p $base/.slots
  while true; do
    if [[ $key == publish ]]; then order=(0)
    elif publish_holds $base; then
      # (Said at once, then every 5 min with the time waited so far.)
      if [[ $said != publish ]] || (( behind % 300 == 0 )); then
        print "remote-tests: the test Mac is publish's run's (slot 0 since $(date -r $(stat -f %m $base/.slots/0) +%H:%M:%S); its tests run alone): waiting for it to end$( (( behind )) && print ", $behind s so far")"
      fi
      said=publish; sleep 5; (( behind += 5 )); continue
    else order=({1..$slots})
    fi
    for s in $order; do
      if mkdir $base/.slots/$s 2>/dev/null; then
        print -r -- "$mine" > $base/.slots/$s/owner
        # (Stalled past the 10 s below and freed under it: not this run's.)
        [[ $(cat $base/.slots/$s/owner 2>/dev/null) == "$mine" ]] || continue
        REPLY=$s
        (( waited + behind )) && print "remote-tests: got a test-Mac slot after $(( waited + behind )) s"
        return 0
      fi
      free_stale_slot $base $s
    done
    if [[ $said != slots ]] && [[ $key == publish ]]; then
      print "remote-tests: the test Mac's publish slot is taken ($(owners $base/.slots/0/owner(N))): waiting"
    elif [[ $said != slots ]]; then
      print "remote-tests: the test Mac's $slots test slots are taken ($(owners $base/.slots/<1->/owner(N))): waiting"
    fi
    said=slots
    (( waited >= slot_wait )) && return 1
    sleep 5; (( waited += 5 ))
  done
}

free_stale_slot() {  # <base> <slot>: frees the slot if its run is gone (0), else 1
  local base=$1 s=$2 held pid
  # A slot whose process is gone, or is another process under the same PID (its start time
  # differs), or never wrote its owner (10 s on), is freed: moved aside, then removed only if
  # it still names what was read (another waiter may have freed and retaken it meanwhile).
  # Not while a process of that run's group is left (a run that led its process group, killed
  # outright: its tests still take the cores).
  held=$(cat $base/.slots/$s/owner 2>/dev/null); pid=${held%% *}
  if [[ -n $held ]]; then
    proc_alive "${held% *}" && return 1
    [[ -n $(pgrep -g $pid 2>/dev/null) ]] && return 1
  elif [[ -z $(find $base/.slots/$s -maxdepth 0 ! -newermt '10 seconds ago' 2>/dev/null) ]]; then return 1
  fi
  # (Slots set aside so, another's, go after 10 min: their runs count no longer.)
  find $base/.slots -maxdepth 1 -name '.aside-*' ! -newermt '10 minutes ago' -exec rm -rf {} + 2>/dev/null
  if mv $base/.slots/$s $base/.slots/.aside-$s-$$ 2>/dev/null; then
    touch $base/.slots/.aside-$s-$$  # (its 10 min counted from now: mv keeps the old mtime)
    if [[ $(cat $base/.slots/.aside-$s-$$/owner 2>/dev/null) == "$held" ]]; then rm -rf $base/.slots/.aside-$s-$$
    fi  # (another's, retaken meanwhile: left aside)
  fi
}

free_mine() {  # <base> <owner> <its slot's folder>: the slots <owner> holds freed, the check slots publish's run took first, a measurement run's turn, its tests' hold too
  local s l= f=$agent_home/test-hold.json
  for s in $1/.slots/(m|)<1->(/N); do
    [[ $s != $3 && $(cat $s/owner 2>/dev/null) == "$2" ]] && rm -rf $s
  done
  [[ $(cat $3/owner 2>/dev/null) == "$2" ]] && rm -rf $3
  # (The hold, while it names <owner>'s process, in hold_tests's form. Here, not in a function of
  # its own: run from an EXIT trap as a TERM's exit ends the shell, zsh runs nothing of the trap
  # past a function's return.)
  [[ -f $f ]] && read -r l < $f
  [[ $l == *"\"pid\":${2%% *},"* ]] && rm -f $f
  return 0
}

refuse() {  # <why>: the run kept from the test Mac runs nothing (exit 3)
  print -r -- "remote-tests: NOT RUN: $1. Tests run on the test Mac ($(test_mac_name)), never on another Mac in its place. Only the PM runs them elsewhere (SCENIC_TESTS_LOCAL=1 in its own command, or its .claude/tests-local for every agent: tools/dev/testing.md)."
  return 3
}

run_local() {  # <source dir> <command>
  ( cd $1 && eval "$(mise env -s zsh 2>/dev/null)" 2>/dev/null
    ulimit -n 8192 2>/dev/null || ulimit -n "$(ulimit -Hn)" 2>/dev/null
    zsh -c "$2" </dev/null 2>&1 )
}

# A run on the test Mac (#1563): a slot taken (take_slot: behind publish's run too), a measurement
# run's turn before it, its share of the cores (share_out), its builds below the tests (low_builds),
# the slot freed as it ends (by a signal too; killed outright, its slot is a gone process's, freed
# by the next run that tries it).
here_on_test_mac() {  # <key> <source dir> <command>
  local base=~/scenic-check cores=$(sysctl -n hw.ncpu) mine="$(proc_id) $1"
  mkdir -p $base
  capacity $base/capacity $cores $(( $(sysctl -n hw.memsize) / 1073741824 ))
  local slots=$reply[1] measures=$reply[6] turn=
  typeset -g g_mine=$mine g_base=$base g_slotdir=/nonexistent g_reserver=
  trap '[[ -n $g_reserver ]] && { kill $g_reserver 2>/dev/null; wait $g_reserver 2>/dev/null; }; free_mine $g_base "$g_mine" $g_slotdir' EXIT
  trap 'exit 143' INT TERM HUP
  if is_measure $1 "$3"; then
    take_turn $base $measures "$mine" || { refuse "no measurement turn on the test Mac within 30 min"; return }
    turn="; a measurement run, turn $REPLY of $measures"
  fi
  take_slot $base $1 $slots "$mine" || { refuse "no test-Mac slot within 30 min"; return }
  typeset -g g_slotdir=$base/.slots/$REPLY g_slot=$REPLY
  local own=${NEXTEST_TEST_THREADS:-} own_each=${RAYON_NUM_THREADS:-}
  share_out $base $g_slot $slots $cores "$mine"
  # (A caller's own threads, exported here already, stand.)
  [[ -n $own ]] && export NEXTEST_TEST_THREADS=$own
  [[ -n $own_each ]] && export RAYON_NUM_THREADS=$own_each
  low_builds $base/.rustc-utility || { refuse "can't write $base/.rustc-utility"; return }
  print "remote-tests: running here (this is the test Mac; load $(loadavg), slot $g_slot of $slots, ${NEXTEST_TEST_THREADS} test threads; ${reply[1]}$turn)"
  run_local $2 "$3"
}

local_main() {  # <key> <source dir> <command>
  local key=$1 src=${2:A} cmd=$3
  [[ $key == [A-Za-z0-9._-]## && $key != .* ]] || { print "remote-tests: bad key $key"; return 2; }
  [[ $key != publish || ${(t)SCENIC_PUBLISH} == *export* ]] || { print "remote-tests: key publish is publish.sh's (its own slot on the test Mac and every core): SCENIC_PUBLISH isn't exported"; return 2; }
  ( cd $src && versions "this Mac ($(this_mac))" )
  if is_test_mac; then here_on_test_mac $key $src "$cmd"; return; fi
  if tests_local; then
    print "remote-tests: running here ($REPLY; load $(loadavg))"
    run_local $src "$cmd"; return
  fi
  refuse "this Mac ($(this_mac)) isn't the test Mac"
}

# (Sourced, by its tests (tools/app/test/remote-tests.zsh): the functions only.)
[[ $ZSH_EVAL_CONTEXT == *:file ]] && return 0
case ${1:-} in
  -h|--help) print "usage: remote-tests.sh <key> <source dir> <command>"; exit 0 ;;
  *)
    (( $# == 3 )) && [[ $1 != -* ]] || { print -u2 "usage: remote-tests.sh <key> <source dir> <command>"; exit 2; }
    # (Run again as a recorded span, once: SCENIC_DEVJOB_IN says it's that run.)
    if [[ -z ${SCENIC_DEVJOB_IN:-} ]]; then
      source ${self:h:h}/dev/devjob.zsh
      dj_wrap tests "tests $1" --parse remote,cargo,tests --attr "command=$3"
      (( ${#reply} )) && { export SCENIC_DEVJOB_IN=remote-tests; exec $reply zsh $self "$@" }
    fi
    local_main "$@"; exit $? ;;
esac
