#!/bin/zsh
# Publish the app (docs/building.md §2, App publishing): build the server and the web app, run the
# tests (the server's routes among them, on a fixture map: crates/server/tests/serves.rs, run against
# the release server too), then put it live on the lead over HTTP (tools/app/lib.zsh's lead_install:
# its archive and manifest uploaded, checked there and taken only over the live release this
# publish checked against), which keeps it with the release before and serves it. Every Mac's agent
# fetches it from the lead within five minutes (coordwire::releases, jobrt::appupdate) and restarts
# into it by its update drain; the Mac mini's map server, the only one, restarts into it once the
# map has been idle a minute.
#
#   tools/app/publish.sh              build, test, publish
#   tools/app/publish.sh --rollback   put the release before back live on the lead, unless it's
#                                     before the live one's rollback floor
#                                     (tools/app/rollback-floor)
#
# The test Mac publishes (its suite runs there: tools/app/test-mac.zsh), at home or away, as long as
# it reaches the lead, and two publishes may run at once:
# each builds and tests in its own tree beside the other; the lead takes each only over the live
# release it was checked against (under its releases' lock), so the second, refused, checks again
# and goes in after the first. A publish is only ever of a clean tree whose commit is on origin's
# main (no -dirty versions), and installs only over a live version its commit contains
# (fast-forward).
# Each publish is recorded for the dev job dashboard (tools/dev/devjob.zsh): the run and its steps,
# the tests, compiles and clippy under theirs.
set -euo pipefail
# (Its arguments checked before anything: `--help` publishes nothing.)
usage="usage: tools/app/publish.sh [--rollback]"
rollback=
case $#:${1:-} in
  0:) ;;
  1:--rollback) rollback=asked ;;
  1:-h|1:--help) print -r -- $usage; exit 0 ;;
  *) print -ru2 -- "publish.sh: unexpected arguments: $*"$'\n'"$usage"; exit 2 ;;
esac
# A publish runs the scripts of the commit it publishes, never this checkout's (22 Nov: a checkout 51
# commits behind staged a release with its own lib.zsh, which copied a file the commit had renamed,
# and shipped it without it): it fetches origin's main, takes that commit's tools/ and scripts/ into
# a folder of its own, and runs that publish.sh in its place, in this checkout (SCENIC_PUBLISH_*:
# the commit, this checkout, that folder). So this checkout's own edits, its branch and how far
# behind it is play no part, and it can change while the publish runs. A rollback runs as it is:
# it builds nothing, and must work without origin.
if [[ -z ${SCENIC_PUBLISH_HEAD:-} && -z $rollback ]]; then
  cd ${0:A:h}/../..
  git fetch -q origin main || { echo "publish: can't fetch origin's main"; exit 1; }
  head=$(git rev-parse origin/main)
  scripts=$(mktemp -d)
  git archive $head tools scripts | tar -x -C $scripts || { echo "publish: can't take $head's scripts"; rm -rf $scripts; exit 1; }
  SCENIC_PUBLISH_HEAD=$head SCENIC_PUBLISH_CHECKOUT=$PWD SCENIC_PUBLISH_SCRIPTS=$scripts exec zsh $scripts/tools/app/publish.sh "$@"
fi
# (Read, then out of the environment: the tests and builds it runs see none of them.)
pub_head=${SCENIC_PUBLISH_HEAD:-} scripts=${SCENIC_PUBLISH_SCRIPTS:-${0:A:h:h:h}}
cd ${SCENIC_PUBLISH_CHECKOUT:-${0:A:h}/../..}
unset SCENIC_PUBLISH_HEAD SCENIC_PUBLISH_CHECKOUT SCENIC_PUBLISH_SCRIPTS
source $scripts/tools/app/lib.zsh
source $scripts/tools/dev/devjob.zsh
# Its tools found without a login shell's profile (over ssh, `ssh m1 '…/publish.sh'`, the PATH is the
# system's): brew's mise and rustup's cargo; the rest come from mise.toml through `mise env` below.
path=(/opt/homebrew/bin ~/.cargo/bin $path)
sb=$(mktemp -d)
cleanup=("rm -rf $sb")
if [[ -n $pub_head ]]; then cleanup+=("rm -rf $scripts"); fi
# Its last line says how it ended: "published <version>" (exit 0), or, on any other exit, "publish:
# FAILED, nothing published (exit N)" with N non-zero, whatever stopped it. (A wrapper's own exit
# status, e.g. `publish.sh > log; grep … log`, is the wrapper's last command's: read this line or
# publish.sh's own status.)
# (Or, when the push failed and the lead's releases couldn't be read after it, "publish: FAILED,
# unknown whether <version> went live …": `scenic releases` says.)
# (tools/app/lib.zsh's at_end: zsh runs no EXIT trap when errexit stops it inside a function.)
published= unknown=
on_exit() {
  local rc=$? c
  for c in $cleanup; do eval $c; done
  if [[ -z $published && ${rollback:-} != done ]]; then
    (( rc == 0 )) && rc=1
    if [[ -n $unknown ]]; then
      echo "publish: FAILED, unknown whether $version went live on the lead (\`scenic releases\` says; exit $rc)"
    else echo "publish: FAILED, nothing published (exit $rc)"; fi
    c=$djstep_name; step "" 1; dj_end $djrun fail exit $rc ${c:+failed_in} ${c:+$c}
  else
    step ""; dj_end $djrun ok ${published:+version} ${published:+$published}
  fi
  return $rc
}
# The run's steps, each a span of it (the one under way ended as the next begins; `step ""` ends it).
djstep= djstep_name=
step() {  # step <name> [<the exit status of the one ending: 0 ok, else fail>]
  [[ -n $djstep ]] && { (( ${2:-0} )) && dj_end $djstep fail || dj_end $djstep ok }
  djstep= djstep_name=$1
  [[ -n $1 ]] || { export SCENIC_DEVJOB_PARENT=$djrun; return 0 }
  SCENIC_DEVJOB_PARENT=$djrun dj_start step $1; djstep=$REPLY
  export SCENIC_DEVJOB_PARENT=${djstep:-$djrun}
}
dj_start publish ${${rollback:+rollback}:-publish}; djrun=$REPLY
export SCENIC_DEVJOB_PARENT=$djrun
at_end on_exit
# The lead's releases read and rolled back through this Mac's installed app (`scenic releases`).
cli="$HOME/Library/Application Support/scenic/app/current/scenic"
[[ -x $cli ]] || { echo "no installed app on this Mac ($cli): tools/app/install.sh first"; exit 1; }
if [[ $rollback == asked ]]; then
  lead_rollback $cli $sb/lead || exit 1
  rollback=done
  exit 0
fi
# Its suite runs on the test Mac, in this Mac's snapshot (tools/app/remote-tests.sh): on another
# Mac, without the PM's word for tests there (test-mac.zsh's tests_local), its tests would be
# refused after the build, so it stops here.
source $scripts/tools/app/test-mac.zsh
is_test_mac || tests_local || { echo "publish runs on the test Mac ($(test_mac_name)), where its suite runs; this is $(this_mac)"; exit 1; }
# What's published is always the tip of origin's main, fetched as the publish began (its scripts
# run now, above), so every version names a commit either Mac can check out; this checkout (its
# branch, its edits) plays no part. (Built from a snapshot of that commit, below.)
step fetch
head=$(git rev-parse --short $pub_head)
dj_attr $djrun head $head
# The lead's live release, read now (through this Mac's installed app): refused now, before
# building, when it couldn't go in (checked again at the install, by the lead too, where a rollback
# since now refuses it); and the lead unreachable stops the publish here, before the build.
step "the lead"
lead_live $cli $sb/lead || { echo "can't read the lead's releases (the lead's coordinator unreachable?)"; exit 1; }
lead_began=$(live_version $sb/lead/current.json || true)
fast_forward $sb/lead/current.json $head || exit 1
# The old name of the lead's role (the pattern below) nowhere in the code, docs or UI (the owner's
# rule, 14 Oct 2026): the role is the lead's, a measure taken on a Mac names it (the M1, the mini).
# History (the task board's list of where tasks ran) is exempt.
if git grep -qniI -E 'build[ -]mac' $head -- . ':(exclude)tools/devtools/schema.mjs'; then
  echo "the old name of the lead's role is back (the role is \"the lead\"; a measure names its Mac, the M1 or the mini):"
  git grep -niI -E 'build[ -]mac' $head -- . ':(exclude)tools/devtools/schema.mjs' | head -20
  exit 1
fi
# Built from a snapshot of that commit: a checkout of its own kept
# for publishing (~/Library/Caches/scenic-publish/tree), so commits and edits here meanwhile change
# nothing published. Kept between publishes as a build cache: its target/ and web/node_modules
# (reinstalled when web's lockfile changed) carry over, so only what changed is rebuilt.
# Each publish running at once has its own: the first free of tree and tree-2, held (tree.busy) until
# it ends; with both held a publish waits for one to free (claim_tree), making no third. tree-2,
# built only beside another publish, is removed by a publish that finds it unused for 3 days; both have their target/ pruned (prune_target, below).
repo=$PWD
# The fonts each version serves, from this checkout's data/fonts (not in git: scripts/fonts.sh makes
# them), every glyph range there before anything is built.
bash $scripts/scripts/fonts.sh --check $repo/data/fonts || exit 1
cache=~/Library/Caches/scenic-publish
mkdir -p $cache
step snapshot
claim_tree $cache
spare=$cache/tree-2
# (Moved aside while held, then removed after: its lock is held a moment, not for the removal, so a
# publish starting meanwhile still finds it free.)
if [[ $snap != $spare && -e $spare && -z $(found $cache/tree-2.used -newermt '3 days ago') ]] && hold $spare.busy; then
  mv $spare $cache/tree-2.old-$$ && rm -f $cache/tree-2.used; unhold $spare.busy
  rm -rf $cache/tree-2.old-$$; git worktree prune
  echo "removed the spare publish tree (unused for 3 days)"
fi
touch $cache/${snap:t}.used
if [[ ! -e $snap/.git ]]; then
  # (A tree whose creation stopped part way is made again.)
  rm -rf $snap
  git worktree prune
  git worktree add -q --detach $snap $head
fi
git -C $snap checkout -q --detach --force $head
git -C $snap clean -qfdx -e /target -e /web/node_modules
cd $snap
mise trust -q 2>/dev/null || true
step tools
# Rust (rust-toolchain.toml's), and Node, pnpm and cargo-nextest at mise.toml's versions, installed
# here when this Mac lacks one (a version pinned since this Mac last published).
mise install -q || { echo "mise install failed"; exit 1; }
eval "$(mise env -s zsh)"
cargo nextest --version >/dev/null 2>&1 || { echo "publish: cargo nextest is missing (mise.toml pins it; mise install should have put it on the PATH)"; exit 1; }
tools/dev/web-deps.sh --online || exit 1
# The certificate the listening programs are signed with (below), tried now on a scratch file so a
# keychain that won't let codesign use its key (locked, or no GUI to answer its prompt) stops the
# publish before the build rather than after.
# Without it nothing is published: an ad-hoc signature would lose every Mac's firewall allow.
sign_id="Scenic Code Signing"
# A Mac that publishes over ssh (the mini) keeps the key in its own keychain, unlocked here with
# the password beside it: an ssh session can't reach the login keychain the desktop unlocked.
signing_kc=~/Library/Keychains/scenic-signing.keychain-db
signing_pw=~/.config/scenic/signing-keychain-pass
if [[ -f $signing_kc && -r $signing_pw ]]; then
  security unlock-keychain -p "$(<$signing_pw)" $signing_kc || { echo "publish: can't unlock $signing_kc"; exit 1; }
fi
security find-identity -p codesigning 2>/dev/null | grep -q "\"$sign_id\"" || { echo "publish: no \"$sign_id\" identity in this Mac's keychain (docs/building.md, App publishing)"; exit 1; }
probe=$sb/probe; cp /usr/bin/true $probe
codesign -s "$sign_id" --force $probe </dev/null || { echo "publish: codesign can't use the \"$sign_id\" key: unlock the login keychain and let codesign use the key (docs/building.md, App publishing)"; exit 1; }
# The guards first (tools/app/guards.sh, docs/inputs.md §7): the inputs folders read only through their
# accessor, no data source named in the app's code, and the Python steps loaded from the app's dem/
# in a stand-in NAS root whose inputs folders can't be read (and checked by pyflakes).
step guards
zsh tools/app/guards.sh || exit 1
step "release build"
dj_wrap cargo "cargo build --release" --parse cargo
$reply cargo build --release -p server -p pipeline 2>&1 | tail -2
# Room for the files the tests open at once: a session over SSH starts with 256, which the tests
# run in parallel go past (8 Oct: 15 failed so on the M4, all passing at 8192). They run under
# cargo-nextest (mise.toml), each test its own process: pipeline's whole suite took 13.8 min against
# cargo test's 20.3 (M1, 18 Oct, #269). Their whole output is kept
# (~/Library/Logs/scenic/publish-tests-<time>.log); shown: the summaries, and each failed test's own output.
ulimit -n 8192 2>/dev/null || ulimit -n "$(ulimit -Hn)" 2>/dev/null || true
mkdir -p ~/Library/Logs/scenic
tests_log=~/Library/Logs/scenic/publish-tests-$(date +%Y%m%d-%H%M%S)-$$.log
tests_ok=0
# (Tests that pass over what a Mac lacks fail instead when they're run for a publish: uv for the
# translations' checker.)
export SCENIC_PUBLISH=1
# The release server on a fixture map (crates/server/tests/serves.rs: every route the app starts with
# and a tile of each kind, the program on a free port, no NAS), run against target/release/server,
# the program signed and copied below: the suite runs it against the test profile's, so a fault only
# an optimized build shows stops the publish here, before the suite (the test itself takes under
# a second; its build is the test profile's of the server and the crates it uses). The test's own binary run directly,
# with CARGO_BIN_EXE_server naming the release program: cargo and nextest set that variable as they
# run a test, to the program they built beside it. Built as the suite builds it (the workspace's
# features, the test profile): the suite's build reuses it, and a test
# build changes nothing in target/release. (Its output the log's first part, the suite's after it.)
step "release server"
serves=$(cargo test --workspace --test serves --no-run --message-format=json-render-diagnostics 2>>$tests_log \
  | python3 -c 'import json, sys
for l in sys.stdin:
    m = json.loads(l)
    if m.get("reason") == "compiler-artifact" and m["target"]["name"] == "serves" and m.get("executable"): print(m["executable"])') || true
[[ -x $serves ]] || { tail -40 $tests_log; echo "the server's fixture-map test didn't build; whole output: $tests_log"; exit 1; }
CARGO_BIN_EXE_server=$PWD/target/release/server $serves >> $tests_log 2>&1 \
  || { tail -40 $tests_log; echo "the release server failed on the fixture map; whole output: $tests_log"; exit 1; }
# The tests build without debug info (task #660; Cargo.toml's [profile.test] since #918): on macOS
# each build's line tables stay in its object files beside the binaries (split-debuginfo
# "unpacked"), 80 GB of the 122 GB this tree's target/debug had grown to in 3.5 days on the mini
# (25 Oct). A failed test still says its file and line (the panic's location needs none).
# (The whole workspace's tests, #848: every crate's libraries, binaries and integration tests, by
# nextest's own discovery (#662: a list of four had missed no_instant_back, cli, grant_rules and
# whole_kill as they were added): every cache read
# through the accessor, the records written only through Out (docs/pool.md §7.3), every Wikimedia
# request through the budgets' proxy (§7.7), the Python steps' timer, no Instant dated back...)
# Both run on the test Mac, this Mac (tools/app/remote-tests.sh, #442: in this snapshot, in publish's own slot, its build
# below the test Mac's tests, #1583). Its exit status is the suite's.
# Built first, then its tests once the test Mac is publish's alone (#1563: SCENIC_TEST_MAC_ALONE,
# remote-tests.sh's wait for the other runs there to end, which prints the test threads the pool's
# jobs leave), so the build goes on beside the runs it waits for and the tests have the cores.
suite='export SCENIC_PUBLISH=1; cargo nextest --version >/dev/null 2>&1 || { mise install -q; eval "$(mise env -s zsh)"; }; rc=0
cargo nextest run --hide-progress-bar --workspace --no-run || exit $?
if [[ -n ${SCENIC_TEST_MAC_ALONE:-} ]]; then t=$($SCENIC_TEST_MAC_ALONE) && export ${=t}; fi
cargo nextest run --no-fail-fast --hide-progress-bar --workspace || rc=$?
exit $rc'
# One publish's suite and clippy at a time on this Mac (two at once overload the test Mac, #684): the
# second waits for the first's (tests.busy).
step "wait for the other publish's tests"
until hold $cache/tests.busy; do
  [[ -n ${said_wait:-} ]] || { echo "waiting for the other publish's tests ($lock_held)"; said_wait=1; }
  sleep 10
done
cleanup+=("unhold $cache/tests.busy")
step "Rust tests"
dj_attr $djrun tests_log $tests_log
zsh tools/app/remote-tests.sh publish $snap $suite >> $tests_log 2>&1 || tests_ok=$?
# The test budget (#1553, tools/dev/test-budget.py): once one is due (tools/dev/test-budget.json's
# every_h, from the last measure the dev jobs app holds), the slowest tests of the last publishes'
# suites run alone in publish's slot on the test Mac (the build just made: nothing compiles), any
# over the budget flagged on the dev jobs page. After a suite that passed; it never fails the publish.
if (( tests_ok == 0 )); then
  step "test budget"
  python3 tools/dev/test-budget.py run $snap >> $tests_log 2>&1 || true
fi
# Then every test outside the Rust workspace (tools/app/other-tests.zsh, #848: web/test and
# tools/check/*.test.mjs by glob, the dev tools app's, the dev jobs' recorder's, the status app's
# Swift self-test, shell.zsh and test-guard.zsh; their parts at once, ~1 min, most of it swiftc),
# here, after the Rust suite rather
# than beside it: the suite runs on this same Mac. Their whole output follows the
# suite's in the log; a failing part fails the publish.
other_ok=0
step "other tests" $(( tests_ok ? 1 : 0 ))
zsh tools/app/other-tests.zsh >> $tests_log 2>&1 || other_ok=$?
# (And every child, listener and taken connection by store::spawn: clippy's disallowed-methods,
# clippy.toml, docs/pool.md §7.5. A hit fails the publish.)
step clippy $(( other_ok ? 1 : 0 ))
dj_wrap cargo "cargo clippy" --parse cargo
$reply cargo clippy -q --workspace --all-targets -- -A clippy::all -D clippy::disallowed_methods >> $tests_log 2>&1 || { tests_ok=$?; grep -A6 'disallowed' $tests_log; }
unhold $cache/tests.busy
grep -E '^ *Summary |^remote-tests: NOT RUN: ' $tests_log || true
grep -E '^other tests: ' $tests_log || true
grep -E '^test budget: ' $tests_log || true
(( other_ok == 0 )) || { (( tests_ok != 0 )) || tests_ok=$other_ok; }
if (( tests_ok != 0 )); then
  sed -n '/^ *FAIL \[/,/^ *\(PASS\|SLOW\|FAIL\|Summary\) /p' $tests_log | grep -v '^progress: ' || true
  echo "tests failed; their whole output: $tests_log"
  exit $tests_ok
fi
# The build folder kept small (task #660): cargo never deletes what it built, so each change of the
# dependencies or a profile left every workspace crate's old build behind (the mini's target/ grew
# by ~35 GB a day, to 127 GB). What these builds use is read at each publish, so only an entry a
# later publish needs again is built again (tools/app/lib.zsh's prune_target).
step prune
prune_target
step "web build"
# Built into its own folder: web/dist may be what a development server is serving. (The type check
# writes and checks our MapLibre's declarations, then the app's; the build compiles its source with
# the app: web/maplibre/FORK.md.)
(cd web && pnpm run typecheck && pnpm exec vite build --outDir dist-publish --emptyOutDir >/dev/null) || { echo "web build failed"; exit 1; }
version=$(date -u +%Y%m%d-%H%M)-$head
step "sign and bundle"
# The programs that listen (the map server; the agent, whose coordinator and broker members reach)
# signed with the owner's certificate when this Mac has it, under fixed identifiers, so a Mac's
# firewall allow outlives an update (an ad-hoc signature is the build's own hash, so its allow went
# with it). Signed here, before they're copied into the app's folder.
codesign -s "$sign_id" -i local.scenic.server --force target/release/server
codesign -s "$sign_id" -i local.scenic.agent --force target/release/scenic
# Scenic.app (tools/status: the menu bar item and the build service), built
# and signed on this Mac, then copied without extended attributes. Each Mac's copy in
# /Applications replaces itself with it.
zsh tools/status/bundle.sh $sb $version "$sign_id" >/dev/null
step stage
# The app's folder put together here ($sb/app): the server, and the agent with the programs its
# jobs run (each Mac runs them from there): the pipeline's binaries, and the Python steps (dem/, run
# with uv) with their lock file. (The step programs a job or task runs are scenic-build's tools:
# `scenic-build tool <name>`, #917.) Every copy leaves the extended attributes behind (cp -X, and
# the archive below holds none).
app=$sb/app
mkdir -p $app/web $app/fonts $app/dem $sb/send
cp -X target/release/$^app_programs $app/
git ls-files dem | while read f; do cp -X "$f" "$app/$f"; done
cp -RX "$sb/Scenic.app" "$app/"  # (Scenic.app, signed above)
rsync -a web/dist-publish/ $app/web/
# The fonts: this checkout's data/fonts (checked whole before the build, below `repo=`).
rsync -a $repo/data/fonts/ $app/fonts/
# The services the Mac mini runs beside the app, the dev tools and Caddy (lib.zsh's services_stage):
# its agent installs them as it starts on this version (tools/app/services.zsh).
services_stage $PWD $app/services || { echo "publish: the services didn't stage"; exit 1; }
# The version's archive (<version>.tgz, as the lead keeps it) and its manifest (every file's
# SHA-256 and the archive's): the lead checks what it receives against it.
app_pack $app $sb/send/app.tgz
app_manifest $app $version $sb/send/app.tgz > $sb/send/manifest.json
dj_attr $djrun upload_bytes $(stat -f %z $sb/send/app.tgz)
# Live on the lead (lib.zsh's lead_install, through this snapshot's own `scenic releases`): the lead's
# releases read, the order checked, the release uploaded and put live from the version read (the
# lead checks the archive and every file against the manifest); read and pushed again when another
# publish or a rollback went in meanwhile.
step lead
lead_install $PWD/target/release/scenic $sb/send/app.tgz $sb/send/manifest.json $head "$lead_began" $sb/lead || {
  (( $? != 2 )) || unknown=1; exit 1; }
published=$version
echo "published $version"
