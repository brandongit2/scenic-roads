#!/bin/zsh
# Tests of tools/app/remote-tests.sh, in a scratch folder with a fake home (its ~/scenic-check and
# agent folder): the capacity (#1539, #1583) and its file; the pool's jobs (#1563); a run in its slot,
# its share and its builds below its tests; runs at once within the slots; publish's run alone
# (#1563) and its tests' hold (#1570); measurement runs' turns (#1575); a gone run's slot freed, a
# live one's kept; and a run off the test Mac refused, or run there when the PM asked. Run by
# tools/dev/check.sh when tools/app changes:
#   zsh tools/app/test/remote-tests.zsh
# Prints PASS or FAIL per test; exits non-zero when one failed.
source ${0:A:h:h}/remote-tests.sh
# (A kept folder, never removed here: tools/dev/ran.zsh, #1131.)
source ${0:A:h:h:h}/dev/ran.zsh
tmp=$(ran_dir remote-tests)
failed=0
# (A fake agent folder for the functions run here: never this Mac's own, #1570's hold.)
agent_home=$tmp/agent
# (No pool here, whatever this Mac's agent runs: the runs' shares the same on any Mac.)
print -r -- "  9 1 30.0 /usr/bin/true" > $tmp/ps0
export SCENIC_TESTS_PS=$tmp/ps0
ok() { print "PASS  $1" }
no() { print "FAIL  $1: $2"; failed=1 }

fh=$tmp/home; fb=$fh/scenic-check; here=${tmp:A}/here
mkdir -p $fb $here
holdme="$(proc_id) test"
# A run as remote-tests.sh makes it on the test Mac (`tm` here), a process of its own in the fake
# home, the command's output and exit status its own. Extra arguments: settings for its environment.
run_here() {  # <key> <command> [<NAME=value>…]
  local k=$1 c=$2; shift 2
  env -u NEXTEST_TEST_THREADS -u RAYON_NUM_THREADS -u SCENIC_TESTS_LOCAL -u SCENIC_CHECK_LOCAL -u SCENIC_PUBLISH \
    HOME=$fh SCENIC_THIS_MAC=tm SCENIC_TEST_MAC=tm SCENIC_TESTS_LOCAL_FILE=$tmp/no-marker SCENIC_DEVJOB=0 "$@" \
    zsh $self $k $here $c
}
wait_for() { local i; for i in {1..300}; do [[ -e $1 ]] && return 0; sleep 0.1; done; return 1 }
hold_two() { mkdir -p $fb/.slots/{2,3}; print -r -- $holdme > $fb/.slots/2/owner; print -r -- $holdme > $fb/.slots/3/owner }

# The capacity (#1539): a slot per 4 cores and per 12 GB, the fewer, at least one; each run's test
# threads its share of the cores, two threads a test, rounded down; the capacity file's slots and threads, either.
cap() { capacity $tmp/capacity $1 $2; print -r -- "$reply[1] $reply[2]" }
rm -f $tmp/capacity
[[ $(cap 14 48) == "3 2" && $(cap 10 16) == "1 5" && $(cap 2 4) == "1 1" && $(cap 16 24) == "2 4" ]] \
  && ok "the capacity, from the cores and the memory" || no "the capacity, from the cores and the memory" "$(cap 14 48), $(cap 10 16), $(cap 2 4), $(cap 16 24)"
# (#1583) Every slot's tests together, two threads a test, within the cores the pool's jobs leave
# (one test thread a run at least), the runs coming one by one, each sized by the slots taken then
# and what the others take; the first, alone, half those cores.
over=
for c in 4 8 10 12 14 16 24 32; do for p in 0 1 3 5 9; do
  (( p < c )) || continue
  taken=0 ones=0
  for k in 1 2 3; do
    capacity $tmp/capacity $c 48 $p $k $taken >/dev/null
    (( k == 1 && reply[2] != ((c - p) / 2 < 1 ? 1 : (c - p) / 2) )) && over+=" $c cores less $p: alone $reply[2];"
    (( reply[2] == 1 )) && (( ones++ ))
    (( taken += 2 * reply[2] ))
  done
  (( taken <= c - p || taken - 2 * ones <= c - p )) || over+=" $c cores less $p: $taken taken;"
done; done
capacity $tmp/capacity 14 48 0 2 4 >/dev/null; a=$reply[2]  # (one other run on 4: min(14 / 4, (14 - 4) / 2))
capacity $tmp/capacity 14 48 0 2 14 >/dev/null; b=$reply[2]  # (the other on all: one)
[[ -z $over && $a == 3 && $b == 1 ]] && ok "the capacity: every slot's tests within the cores the pool's jobs leave" || no "the capacity: every slot's tests within the cores the pool's jobs leave" "$over $a $b"
print 'slots=2' > $tmp/capacity; a=$(cap 14 48)
print -n 'threads=3' > $tmp/capacity; b=$(cap 14 48)
[[ $a == "2 3" && $b == "3 3" ]] && ok "the capacity, as its file sets it, a last line without its newline too" || no "the capacity, as its file sets it, a last line without its newline too" "$a, $b"
print -r -- $'  slots = 2  # two runs\r\n# a comment\n\n threads=4\r' > $tmp/capacity
capacity $tmp/capacity 14 48 > $tmp/warn
[[ "$reply[1] $reply[2]" == "2 4" && ! -s $tmp/warn ]] && ok "the capacity file: spaces, CRs and comments" || no "the capacity file: spaces, CRs and comments" "$reply[1] $reply[2]: $(<$tmp/warn)"
print -r -- $'slots=0\nthreads=x\njobs=2\nslots' > $tmp/capacity
capacity $tmp/capacity 14 48 > $tmp/warn
w=$(<$tmp/warn)
[[ "$reply[1] $reply[2]" == "3 2" && $w == *"line 1: slots=0"* && $w == *"line 2: threads=x"* && $w == *"line 3: jobs=2"*unknown* && $w == *"line 4: slots"* && $(wc -l < $tmp/warn) -eq 4 ]] \
  && ok "the capacity file: each line not read says so, by its value" || no "the capacity file: each line not read says so, by its value" "$reply[1] $reply[2]: $w"
print -r -- $'slots=1000\nthreads=0005' > $tmp/capacity
capacity $tmp/capacity 14 48 > $tmp/warn
w=$(<$tmp/warn)
[[ "$reply[1] $reply[2]" == "3 2" && $w == *"slots=1000 isn't a whole number from 1 to 999"* && $w == *"threads=0005 isn't"* ]] \
  && ok "the capacity file: a value of more than 3 digits not read" || no "the capacity file: a value of more than 3 digits not read" "$reply[1] $reply[2]: $w"
print -r -- $'slots=2\nthreads=4\nslots=1' > $tmp/capacity
capacity $tmp/capacity 14 48 > $tmp/warn
w=$(<$tmp/warn)
[[ "$reply[1] $reply[2]" == "1 4" && $w == *"line 3: slots given again (line 1): this line's 1 read"* && $(wc -l < $tmp/warn) -eq 1 ]] \
  && ok "the capacity file: a key given twice says so, the last read" || no "the capacity file: a key given twice says so, the last read" "$reply[1] $reply[2]: $w"
rm -f $tmp/capacity; mkdir $tmp/capacity
capacity $tmp/capacity 14 48 > $tmp/warn; w=$(<$tmp/warn); rmdir $tmp/capacity
print 'slots=2' > $tmp/capacity; chmod 000 $tmp/capacity
capacity $tmp/capacity 14 48 > $tmp/warn; w2=$(<$tmp/warn); chmod 644 $tmp/capacity
[[ "$reply[1] $reply[2]" == "3 2" && $w == *"is a folder or can't be read"* && $w2 == *"is a folder or can't be read"* ]] \
  && ok "the capacity file a folder, or unreadable: said, the capacity derived" || no "the capacity file a folder, or unreadable: said, the capacity derived" "$reply[1] $reply[2]: $w / $w2"
rm -f $tmp/warn
print 'threads=3' > $tmp/capacity; capacity $tmp/capacity 14 48
[[ $reply[3] == "slots derived: 14 cores / 4, 48 GB / 12; threads set in $tmp/capacity" ]] && ok "the capacity: the slots' and the threads' sources, each" || no "the capacity: the slots' and the threads' sources, each" "$reply[3]"
print 'slots=2' > $tmp/capacity; capacity $tmp/capacity 14 48
[[ $reply[3] == "slots set in $tmp/capacity; threads derived: 14 cores / 2 slots taken / 2 threads a test" ]] && ok "the capacity: threads derived from the slots set" || no "the capacity: threads derived from the slots set" "$reply[3]"

# The pool's jobs (#1563): the CPU of the agent's process and every process under it, nothing else;
# taken off a check's share, and off publish's tests' threads, half the cores left them at least.
print -r -- "    1     0   0.0 /sbin/launchd
  610     1   1.0 scenic-launcher agent
  611   610  55.0 /Users/x/Library/Application Support/scenic/app/current/scenic agent
  700   611   0.0 /bin/sh -c s=\$1; shift
  701   700 310.0 /Users/x/Library/Application Support/scenic/app/v1/scenic-build unit --root /n
  702   701  40.0 /Users/x/Library/Application Support/scenic/app/v1/scenic-build tool scenic-metrics
  800     1 900.0 rustc --crate-name scenic agentx
  801     1 200.0 awk /(^|\\/)scenic agent( |\$)/" > $tmp/ps
[[ $(SCENIC_TESTS_PS=$tmp/ps pool_busy) == "4 4.0 4" ]] && ok "the pool's jobs: its agent's tree alone" || no "the pool's jobs: its agent's tree alone" "$(SCENIC_TESTS_PS=$tmp/ps pool_busy)"
# A job its agent's restart left (adopted by the new agent, its wrapper's parent launchd): counted,
# with what is under it; the map server and others of the app's folder not.
cp $tmp/ps $tmp/ps-orphan
print -r -- "91014     1   0.0 /bin/sh -c s=\$1; shift; \"\$@\"
91018 91014 199.0 /Users/x/Library/Application Support/scenic/app/v0/scenic-build depth --root /n
91019 91018  50.0 /usr/bin/python3 -I x.py
92000     1 120.0 /Users/x/Library/Application Support/scenic/app/v1/server --port 0" >> $tmp/ps-orphan
[[ $(SCENIC_TESTS_PS=$tmp/ps-orphan pool_busy) == "7 6.5 6" ]] && ok "the pool's jobs: one left by an agent's restart too" || no "the pool's jobs: one left by an agent's restart too" "$(SCENIC_TESTS_PS=$tmp/ps-orphan pool_busy)"
[[ $(SCENIC_TESTS_PS=$tmp/ps0 pool_busy) == "0 0.0 0" ]] && ok "the pool's jobs: no agent, none" || no "the pool's jobs: no agent, none" "$(SCENIC_TESTS_PS=$tmp/ps0 pool_busy)"
rm -f $tmp/capacity; capacity $tmp/capacity 14 48 5
[[ "$reply[1] $reply[2]" == "3 1" && $reply[3] == *"threads derived: 14 cores less 5 the pool's jobs keep busy / 3 slots taken / 2 threads a test" ]] \
  && ok "the capacity: a check's share of what the pool leaves" || no "the capacity: a check's share of what the pool leaves" "$reply"
capacity $tmp/capacity 14 48 20
[[ $reply[2] == 1 ]] && ok "the capacity: a test thread at least" || no "the capacity: a test thread at least" "$reply[2]"
a=$(publish_share 14 4 ""; print $REPLY); b=$(publish_share 14 11 ""; print $REPLY); c=$(publish_share 14 11 6; print $REPLY $reply[1])
[[ $a == 10 && $b == 7 && $c == "6 publish_threads set in the capacity file" ]] && ok "publish's threads: what the pool leaves, half at least, or as set" || no "publish's threads: what the pool leaves, half at least, or as set" "$a, $b, $c"
print -r -- $'publish_threads=9\npublish_wait=2' > $tmp/capacity; capacity $tmp/capacity 14 48
[[ $reply[4] == 9 && $reply[5] == 120 && $reply[6] == 1 ]] && ok "the capacity file: publish's threads and wait" || no "the capacity file: publish's threads and wait" "$reply"
print -r -- 'measures=2' > $tmp/capacity; capacity $tmp/capacity 14 48
[[ $reply[6] == 2 ]] && ok "the capacity file: the measurement runs at once" || no "the capacity file: the measurement runs at once" "$reply"
rm -f $tmp/capacity

# Which Mac is the test Mac: the M1 by its LocalHostName, unless SCENIC_TEST_MAC says another.
( unset SCENIC_TEST_MAC; SCENIC_THIS_MAC=MacBook-Pro-de-Brandon; is_test_mac ) && ! ( unset SCENIC_TEST_MAC; SCENIC_THIS_MAC=Mac-mini-de-Brandon; is_test_mac ) \
  && ok "the test Mac: the M1 by default" || no "the test Mac: the M1 by default" "$(unset SCENIC_TEST_MAC; test_mac_name)"

# A run in its slot, in its own tree, its exit status the command's; the slot freed as it ends.
# (publish_wait 1 min: a publish run waiting for slots never freed ends its wait within the test.)
print $'slots=3\npublish_wait=1' > $fb/capacity; hold_two
out=$(run_here e1 "cat $fb/.slots/1/owner; print -r -- \$PWD; exit 7"); rc=$?
[[ $rc == 7 && $out == *"running here (this is the test Mac;"*"slot 1 of 3"* && $out == *" e1"$'\n'$here* && ! -e $fb/.slots/1 ]] \
  && ok "a run in its slot, in its tree, its exit status the command's, its slot freed" || no "a run in its slot, in its tree, its exit status the command's, its slot freed" "$rc: $out; $(ls $fb/.slots)"

# Its builds below its tests (#1583): rustc through the wrapper, clamped to utility, then sccache,
# as cargo runs it. (sccache a stand-in printing what it was given: a real one would start the
# shared server, for this folder's cache, and outlive it.)
print -r -- '#!/bin/sh'$'\n''echo "sccache: $*"' > $tmp/sccache; chmod +x $tmp/sccache
out=$(run_here e0 "print -r -- \$RUSTC_WRAPPER > $tmp/wrap; \$RUSTC_WRAPPER rustc -vV > $tmp/vv 2>&1" SCENIC_TESTS_SCCACHE=$tmp/sccache); rc=$?
w=$(<$tmp/wrap)
[[ $w == $fb/.rustc-utility && -x $w && $(<$w) == "#!/bin/sh"$'\n'"exec /usr/sbin/taskpolicy -c utility $tmp/sccache \"\$@\"" && $(<$tmp/vv) == "sccache: rustc -vV" && $rc == 0 ]] \
  && ok "a run's rustc through its utility wrapper" || no "a run's rustc through its utility wrapper" "$w: $(cat $w $tmp/vv 2>&1): $out"

# Three at once with one slot free: one at a time.
rm -f $tmp/overlap $tmp/ran; pids=()
for k in c1 c2 c3; do
  run_here $k "mkdir $tmp/inuse 2>/dev/null || print -r -- \$\$ >> $tmp/overlap; print -r -- \$\$ >> $tmp/ran; sleep 1; rmdir $tmp/inuse" >/dev/null & pids+=($!)
done
wait $pids
[[ ! -e $tmp/overlap && $(wc -l < $tmp/ran) -eq 3 && -z $(ls $fb/.slots | grep -vx '[23]') ]] \
  && ok "runs at once: never more than the slots free" || no "runs at once: never more than the slots free" "$(cat $tmp/overlap $tmp/ran 2>&1); $(ls $fb/.slots)"

# Publish's run: its own slot, 0, with every core as its test threads; a check's, its share.
out=$(unset SCENIC_PUBLISH; local_main publish $tmp "touch $tmp/pubran" 2>&1); rc=$?
[[ $rc == 2 && ! -e $tmp/pubran && $out == *"SCENIC_PUBLISH isn't exported"* ]] && ok "key publish without SCENIC_PUBLISH: refused" || no "key publish without SCENIC_PUBLISH: refused" "$rc: $out"
rm -rf $fb/.slots/{2,3}
out=$(run_here publish "print -r -- \$NEXTEST_TEST_THREADS > $tmp/pub" SCENIC_PUBLISH=1)
[[ $(<$tmp/pub) == $(sysctl -n hw.ncpu) && $out == *"slot 0 of 3, $(sysctl -n hw.ncpu) test threads"* ]] \
  && ok "publish's run: its own slot, every core as it builds" || no "publish's run: its own slot, every core as it builds" "$(<$tmp/pub): $out"
out=$(run_here c1 "print -r -- \$NEXTEST_TEST_THREADS \$RAYON_NUM_THREADS > $tmp/chk")
n=$(( $(sysctl -n hw.ncpu) / 2 )); (( n < 1 )) && n=1  # (alone: every slot free)
[[ $(<$tmp/chk) == "$n 2" && $out == *" of 3, $n test threads"*"2 threads a test"* ]] && ok "a check's run alone: the cores over the slots taken, its own, two threads a test" || no "a check's run: its share of the cores" "$(<$tmp/chk): $out"
# Beside another live run whose tests take 4 cores (its slot's `cores`): the cores over the two
# slots taken, within what that run leaves; its own cores said in its slot.
mkdir -p $fb/.slots/2; print -r -- $holdme > $fb/.slots/2/owner; print 4 > $fb/.slots/2/cores
out=$(run_here c1 "print -r -- \$NEXTEST_TEST_THREADS \$(cat $fb/.slots/1/cores) > $tmp/chk")
nc=$(sysctl -n hw.ncpu); n=$(( nc / 4 )); l=$(( (nc - 4) / 2 )); (( l < n )) && n=$l; (( n < 1 )) && n=1
[[ $(<$tmp/chk) == "$n $(( 2 * n ))" && $out == *"less 4 the other runs' tests take / 2 slots taken"* ]] \
  && ok "a check's run beside another: sized by the slots taken, within what the other's tests leave" || no "a check's run beside another: sized by the slots taken" "$(<$tmp/chk): $out"
rm -rf $fb/.slots/2

# While publish's run holds slot 0, every other run waits at start, in no slot (a run outside
# check.sh's too: any key); publish's tests wait for the runs under way, each check slot taken as it
# frees; then every slot is publish's, and all are freed as it ends.
rm -rf $fb/.slots; mkdir -p $fb/.slots/2; print -r -- $holdme > $fb/.slots/2/owner  # (a run under way, in slot 2)
rm -f $tmp/{pubgo,pubtests,pubend,chkran,pubthreads,slotsheld}
run_here publish "touch $tmp/pubgo; t=\$(\$SCENIC_TEST_MAC_ALONE); print \$t > $tmp/pubthreads; ls $fb/.slots > $tmp/slotsheld; date +%s > $tmp/pubtests; until [[ -e $tmp/pubend ]]; do sleep 0.2; done" SCENIC_PUBLISH=1 > $tmp/pubout 2>&1 &
pp=$!
wait_for $tmp/pubgo
run_here t1560-base "date +%s > $tmp/chkran; ls $fb/.slots >> $tmp/chkran" > $tmp/chkout 2>&1 &
cp=$!
sleep 3
[[ ! -e $tmp/pubtests && ! -e $tmp/chkran && $(<$tmp/chkout) == *"is publish's run's (slot 0 since"* && -d $fb/.slots/1 && -d $fb/.slots/3 ]] \
  && ok "behind publish: another run waits at start, publish's tests wait for the run under way" || no "behind publish: another run waits at start, publish's tests wait for the run under way" "$(cat $tmp/chkout $tmp/pubout)"
rm -rf $fb/.slots/2  # (the run under way ends)
wait_for $tmp/pubtests
[[ -e $tmp/pubtests && ! -e $tmp/chkran && $(<$tmp/slotsheld) == $'0\n1\n2\n3' && $(<$tmp/pubthreads) == "NEXTEST_TEST_THREADS=$(sysctl -n hw.ncpu) RUST_TEST_THREADS=$(sysctl -n hw.ncpu) RAYON_NUM_THREADS=2" \
   && $(<$fb/.slots/2/owner) == $(<$fb/.slots/0/owner) ]] \
  && ok "publish's tests: once every slot is its own" || no "publish's tests: once every slot is its own" "$(cat $tmp/slotsheld $tmp/pubthreads $tmp/pubout)"
[[ $(<$tmp/pubout) == *"wait for the test Mac's other runs to end"*"slot 2 test (since"*"the test Mac is publish's after"* ]] \
  && ok "publish's wait said: what for, and how it went" || no "publish's wait said: what for, and how it went" "$(<$tmp/pubout)"
touch $tmp/pubend; wait $pp; wait $cp; crc=$?
[[ -e $tmp/chkran && $(<$tmp/chkout) == *"got a test-Mac slot after"* && $crc == 0 && ! -e $fb/.slots/0 ]] \
  && ok "the run behind publish goes once it ends, its slots all freed" || no "the run behind publish goes once it ends, its slots all freed" "$crc: $(cat $tmp/chkout; ls $fb/.slots)"
[[ -z $(ls $fb/.slots) ]] && ok "nothing held after" || no "nothing held after" "$(ls $fb/.slots)"

# (Alone, nothing behind it to free a gone run's slots: its own end frees them all.)
out=$(run_here publish "\$SCENIC_TEST_MAC_ALONE >/dev/null; ls $fb/.slots > $tmp/slotsheld" SCENIC_PUBLISH=1)
[[ $(<$tmp/slotsheld) == $'0\n1\n2\n3' && -z $(ls $fb/.slots) ]] && ok "publish's run ended: every slot it held freed" || no "publish's run ended: every slot it held freed" "$(<$tmp/slotsheld); $(ls $fb/.slots): $out"
# (#1570) Its tests' hold, in the agent's folder while its tests run, names its run's process and
# its tests' threads, and goes as the run ends; by a TERM too.
ah="$fh/Library/Application Support/scenic/agent"; mkdir -p $ah; rm -f $tmp/{held,pubowner,pubgo,sl}
out=$(run_here publish "t=\$(\$SCENIC_TEST_MAC_ALONE); print \${\${t#*=}%% *} > $tmp/pubthreads; cat \"$ah/test-hold.json\" > $tmp/held; cat $fb/.slots/0/owner > $tmp/pubowner" SCENIC_PUBLISH=1)
o=$(<$tmp/pubowner)
[[ $(plutil -extract pid raw -o - $tmp/held 2>/dev/null) == ${o%% *} && $(plutil -extract cores raw -o - $tmp/held 2>/dev/null) == $(<$tmp/pubthreads) && ! -e $ah/test-hold.json ]] \
  && ok "publish's tests' hold: its run's, its threads, freed at its end" || no "publish's tests' hold: its run's, its threads, freed at its end" "$(cat $tmp/held $tmp/pubthreads 2>&1); $(ls $ah): $out"
run_here publish "\$SCENIC_TEST_MAC_ALONE >/dev/null; sleep 30 & print \$! > $tmp/sl; touch $tmp/pubgo; wait" SCENIC_PUBLISH=1 >/dev/null 2>&1 &
pp=$!
wait_for $tmp/pubgo; held=$([[ -e $ah/test-hold.json ]] && print yes)
o=$(<$fb/.slots/0/owner); kill -TERM ${o%% *}; wait $pp 2>/dev/null
for i in {1..50}; do [[ -e $ah/test-hold.json || -n $(ls $fb/.slots) ]] || break; sleep 0.1; done
[[ $held == yes && ! -e $ah/test-hold.json && -z $(ls $fb/.slots) ]] && ok "publish's tests' hold freed on a TERM" || no "publish's tests' hold freed on a TERM" "${held:-not held}; $(ls $ah) $(ls $fb/.slots)"
[[ -s $tmp/sl ]] && kill $(<$tmp/sl) 2>/dev/null
rm -rf $fh/Library
# Publish's run killed outright mid-wait: its slots are a gone run's, taken by the next run.
mkdir -p $fb/.slots/3; print -r -- $holdme > $fb/.slots/3/owner; rm -f $tmp/pubgo $tmp/pubcmd
run_here publish "print -r -- \$\$ > $tmp/pubcmd; touch $tmp/pubgo; exec \$SCENIC_TEST_MAC_ALONE" SCENIC_PUBLISH=1 >/dev/null 2>&1 &
pp=$!
wait_for $tmp/pubgo; for i in {1..1200}; do [[ -s $fb/.slots/1/owner && $(<$fb/.slots/1/owner) == $(<$fb/.slots/2/owner) ]] 2>/dev/null && break; sleep 0.1; done  # (both check slots taken: polled, 2 min at most)
pm=$(o=$(<$fb/.slots/0/owner); print ${o%% *})
kill -KILL $pm; wait $pp 2>/dev/null; rm -rf $fb/.slots/3
[[ -s $tmp/pubcmd ]] && kill $(<$tmp/pubcmd) 2>/dev/null  # (its command, left running: the test's to end)
out=$(run_here t1560-base "true"); rc=$?
[[ $rc == 0 && $out == *"slot "[1-3]" of 3"* && -z $(ls $fb/.slots | grep -x "[12]") ]] && ! publish_holds $fb && ok "publish killed outright: its slots freed for the next run" || no "publish killed outright: its slots freed for the next run" "$rc: $out; $(ls $fb/.slots)"
rm -rf $fb/.slots

# The reservation stops once its run is gone (killed outright, no trap).
mkdir -p $fb/.slots/2; print -r -- $holdme > $fb/.slots/2/owner
true & dead=$!; wait $dead
( reserve_all $fb 2 "$dead Fri Nov 20 20:00:00 2026 publish" ) & rp=$!
for i in {1..50}; do kill -0 $rp 2>/dev/null || break; sleep 0.1; done
if kill -0 $rp 2>/dev/null; then kill $rp; no "the reservation stops once its run is gone" "still running"
else ok "the reservation stops once its run is gone"; fi
rm -rf $fb/.slots

# Publish's wait is bounded (publish_wait): past it, its tests go on, saying what is left.
mkdir -p $fb/.slots/{0,1}; print -r -- $holdme > $fb/.slots/1/owner
out=$(wait_alone $fb 1 1 14 "" "me" "" 2>&1)
[[ $out == *"went on after"*"slot 1 test"* && $out == *"no agent here: no hold"* && ${out##*$'\n'} == "NEXTEST_TEST_THREADS=14 RUST_TEST_THREADS=14 RAYON_NUM_THREADS=2" ]] && ok "publish's wait bounded, said" || no "publish's wait bounded, said" "$out"
rm -rf $fb/.slots
# (#1570) Its tests' threads held from the pool's jobs in the agent's folder: its run's process, the cores.
mkdir -p $fb/.slots/0 $tmp/agent-w; rm -f $tmp/agent-w/test-hold.json; touch $fb/.slots/0/alone
out=$(wait_alone $fb 1 1 14 "" "$$ Fri Nov 20 20:00:00 2026 publish" $tmp/agent-w 2>&1)
[[ $(plutil -extract pid raw -o - $tmp/agent-w/test-hold.json 2>/dev/null) == $$ && $(plutil -extract cores raw -o - $tmp/agent-w/test-hold.json 2>/dev/null) == 14 \
   && $out == *"14 test threads"*"held from the pool's jobs ($tmp/agent-w/test-hold.json)"* ]] \
  && ok "publish's tests' threads held from the pool's jobs" || no "publish's tests' threads held from the pool's jobs" "$out; $(cat $tmp/agent-w/test-hold.json 2>&1)"
(agent_home=$tmp/agent-w; free_mine $fb "1 x publish" $fb/.slots/0)
[[ -e $tmp/agent-w/test-hold.json ]] && ok "another run's hold left as it is" || no "another run's hold left as it is" "removed"
(agent_home=$tmp/agent-w; free_mine $fb "$$ x publish" $fb/.slots/0)
[[ ! -e $tmp/agent-w/test-hold.json ]] && ok "a run's own hold freed" || no "a run's own hold freed" "left"
rm -rf $fb/.slots $tmp/agent-w

# here_on_test_mac itself: a slot taken, behind publish's run too, freed as it ends.
hold_two
nc=$(sysctl -n hw.ncpu); n=$(( nc / 6 )); l=$(( (nc - 2 * (nc / 3)) / 2 )); (( l < n )) && n=$l; (( n < 1 )) && n=1  # (three slots taken, the other two with no cores said: a slot's share each)
out=$(HOME=$fh here_on_test_mac h1 $here "cat $fb/.slots/1/owner; print \$NEXTEST_TEST_THREADS" 2>&1)
[[ $out == *"running here (this is the test Mac;"*"slot 1 of 3, $n test threads"* && $out == *" h1"$'\n'$n && ! -e $fb/.slots/1 ]] \
  && ok "a run on the test Mac: counted in a slot, its share, freed" || no "a run on the test Mac: counted in a slot, its share, freed" "$out; $(ls $fb/.slots)"
rm -f $tmp/up $tmp/sl
# (#1570: its tests' hold too, by the trap as a TERM ends it: the run's process is this shell's.)
mkdir -p $agent_home; print -r -- "{\"cores\":3,\"pid\":$$,\"at\":1}" > $agent_home/test-hold.json
( HOME=$fh here_on_test_mac h2 $here "touch $tmp/up; sleep 30 & print \$! > $tmp/sl; wait" >/dev/null 2>&1 ) &
hp=$!
wait_for $tmp/up && [[ -d $fb/.slots/1 ]]; held=$?
kill -TERM $hp; wait $hp 2>/dev/null
for i in {1..50}; do [[ -e $fb/.slots/1 ]] || break; sleep 0.1; done
(( held == 0 )) && [[ ! -e $fb/.slots/1 && ! -e $agent_home/test-hold.json ]] && ok "a run on the test Mac stopped: its slot freed, its hold too" || no "a run on the test Mac stopped: its slot freed, its hold too" "$held; $(ls $fb/.slots $agent_home)"
[[ -s $tmp/sl ]] && kill $(<$tmp/sl) 2>/dev/null
# (On the test Mac with the PM's marker there too: in a slot all the same.)
print away > $tmp/marker
out=$(SCENIC_THIS_MAC=tm SCENIC_TEST_MAC=tm SCENIC_TESTS_LOCAL_FILE=$tmp/marker HOME=$fh local_main h4 $here "cat $fb/.slots/1/owner" 2>&1)
[[ $out == *"slot 1 of 3"*" h4"* ]] && ok "on the test Mac, the PM's marker there too: its run in a slot" || no "on the test Mac, the PM's marker there too: its run in a slot" "$out"
# Behind publish's run, it waits too.
rm -rf $fb/.slots/1; mkdir -p $fb/.slots/0; print -r -- "$holdme" > $fb/.slots/0/owner; rm -f $tmp/hran
( HOME=$fh here_on_test_mac h3 $here "touch $tmp/hran" > $tmp/hout 2>&1 ) &
hp=$!
sleep 2
[[ ! -e $tmp/hran && $(<$tmp/hout) == *"is publish's run's"* ]] && ok "a run on the test Mac waits behind publish's" || no "a run on the test Mac waits behind publish's" "$(<$tmp/hout)"
rm -rf $fb/.slots/0; wait $hp
[[ -e $tmp/hran ]] && ok "and goes once publish's run ends" || no "and goes once publish's run ends" "$(<$tmp/hout)"
rm -rf $fb/.slots

# Off the test Mac: nothing run, exit 3, saying why; run there, in no slot, only when the PM asked
# (its marker, or SCENIC_TESTS_LOCAL in its own command).
off() {  # <marker file> <command> [<NAME=value>…]
  local m=$1 c=$2; shift 2
  env -u SCENIC_TESTS_LOCAL -u SCENIC_CHECK_LOCAL HOME=$fh SCENIC_THIS_MAC=other SCENIC_TEST_MAC=tm SCENIC_TESTS_LOCAL_FILE=$m SCENIC_DEVJOB=0 "$@" \
    zsh $self k $here $c
}
rm -f $tmp/ranoff
out=$(off $tmp/no-marker "touch $tmp/ranoff"); rc=$?
[[ $rc == 3 && ! -e $tmp/ranoff && $out == *"NOT RUN: this Mac (other) isn't the test Mac. Tests run on the test Mac (tm)"* ]] \
  && ok "off the test Mac: refused, nothing run" || no "off the test Mac: refused, nothing run" "$rc: $out"
out=$(off $tmp/marker "ls $fb/.slots 2>/dev/null | wc -l | tr -d ' '; exit 4"); rc=$?
[[ $rc == 4 && $out == *"running here (the PM's $tmp/marker; load"* && ${out##*$'\n'} == 0 ]] \
  && ok "off the test Mac, the PM's marker there: run, in no slot" || no "off the test Mac, the PM's marker there: run, in no slot" "$rc: $out"
out=$(off $tmp/no-marker "print ran" SCENIC_TESTS_LOCAL=1); rc=$?
[[ $rc == 0 && $out == *"running here (SCENIC_TESTS_LOCAL set;"*$'\n'ran ]] \
  && ok "off the test Mac, SCENIC_TESTS_LOCAL set: run" || no "off the test Mac, SCENIC_TESTS_LOCAL set: run" "$rc: $out"

# Measurement runs (#1575): marked #perf or #repro in their command, or setting SCENIC_PUBLISH under
# another key; one at a time (a turn, before its slot), beside the checks in the slots' capacity.
mk() { is_measure $1 "$2" && print m || print n }
[[ $(mk k 'cargo test --release -p x #perf')$(mk k 'cargo nextest run --workspace #repro')$(mk k 'export SCENIC_PUBLISH=1; cargo nextest run -p pipeline')$(mk k 'a;#perf') == mmmm \
   && $(mk k 'cargo test -p x')$(mk k 'cargo test -p x #performance')$(mk k 'echo a#perf')$(mk publish 'export SCENIC_PUBLISH=1; cargo nextest run') == nnnn ]] \
  && ok "a measurement run: by its marks" || no "a measurement run: by its marks" "$(mk k 'cargo test --release -p x #perf')…"
# (Waits on what a run says or writes, polled under the watchdog, 2 min: never a fixed head start,
# testing.md #1157. A run held up past it, a broken admission's, is stopped, not waited on for 30 min.)
said_in() { local i; for i in {1..1200}; do [[ -e $1 && $(<$1) == *$2* ]] && return 0; sleep 0.1; done; return 1 }  # <file> <text>
bounded_run() {  # <key> <command> <file it writes> <output file> [<NAME=value>…]: the run, stopped if <file> isn't written within 2 min
  local k=$1 c=$2 f=$3 o=$4; shift 4
  run_here $k $c "$@" > $o 2>&1 &
  local p=$!
  said_in $f '' || kill -TERM $p 2>/dev/null
  wait $p 2>/dev/null
}
rm -f $tmp/{m1go,m1end,m2ran,c6ran}
run_here m1 "touch $tmp/m1go; until [[ -e $tmp/m1end ]]; do sleep 0.2; done #perf" > $tmp/m1out 2>&1 &
m1p=$!
said_in $tmp/m1go ''
run_here m2 "#perf
date +%s > $tmp/m2ran" > $tmp/m2out 2>&1 &
m2p=$!
said_in $tmp/m2out "measurement turns are taken"
[[ ! -e $tmp/m2ran && $(<$tmp/m2out) == *"measurement turns are taken"*m1* ]] \
  && ok "a second measurement run waits while one runs" || no "a second measurement run waits while one runs" "$(<$tmp/m2out)"
[[ $(ls $fb/.slots | tr '\n' ' ') == [1-3]\ m1\  ]] && ok "a measurement run waiting for its turn holds no slot" || no "a measurement run waiting for its turn holds no slot" "$(ls $fb/.slots)"
bounded_run c6 "date +%s > $tmp/c6ran" $tmp/c6ran $tmp/c6out; rc=$?; out=$(<$tmp/c6out)
[[ -e $tmp/c6ran && ! -e $tmp/m2ran && $rc == 0 && $out != *measurement* ]] \
  && ok "a check goes beside a measurement run" || no "a check goes beside a measurement run" "$rc: $out"
touch $tmp/m1end; wait $m1p $m2p
[[ -e $tmp/m2ran && $(<$tmp/m2out) == *"got a measurement turn after"*"a measurement run, turn 1 of 1)"* && $(<$tmp/m1out) == *"a measurement run, turn 1 of 1)"* && -z $(ls $fb/.slots) ]] \
  && ok "the next measurement run goes once the first ends, its turn and slot freed" || no "the next measurement run goes once the first ends, its turn and slot freed" "$(<$tmp/m2out); $(ls $fb/.slots)"
# Behind publish's run, a measurement run takes neither its turn nor a slot.
mkdir -p $fb/.slots/0; print -r -- "$holdme" > $fb/.slots/0/owner; rm -f $tmp/m2ran
run_here m2 "date +%s > $tmp/m2ran #perf" > $tmp/m2out 2>&1 &
m2p=$!
said_in $tmp/m2out "is publish's run's (slot 0 since"
[[ ! -e $tmp/m2ran && $(ls $fb/.slots) == 0 && $(<$tmp/m2out) == *"a measurement run"*"is publish's run's (slot 0 since"* ]] \
  && ok "behind publish's run, a measurement run takes no turn" || no "behind publish's run, a measurement run takes no turn" "$(ls $fb/.slots): $(<$tmp/m2out)"
rm -rf $fb/.slots/0; wait $m2p
[[ -e $tmp/m2ran && $(<$tmp/m2out) == *"got a measurement turn after"* ]] && ok "a measurement run goes once publish's run ends" || no "a measurement run goes once publish's run ends" "$(<$tmp/m2out)"
# A gone run's turn is freed: its process gone, or its PID another process's (its start time differs).
true & dead=$!; wait $dead
sleep 300 & live=$!
for o in "$dead Fri Nov 20 20:00:00 2026 gone" "$live Fri Nov 20 20:00:00 2026 reused"; do
  rm -rf $fb/.slots; mkdir -p $fb/.slots/m1; print -r -- "$o" > $fb/.slots/m1/owner; rm -f $tmp/m2ran
  bounded_run m2 "date +%s > $tmp/m2ran #perf" $tmp/m2ran $tmp/m2out; out=$(<$tmp/m2out)
  [[ -e $tmp/m2ran && $out == *"a measurement run, turn 1 of 1)"* && -z $(ls $fb/.slots) ]] \
    && ok "a gone run's turn freed (${o##* })" || no "a gone run's turn freed (${o##* })" "$out; $(ls $fb/.slots)"
done
kill $live 2>/dev/null; wait $live 2>/dev/null
# No slot within its wait: its turn freed too.
hold_two; mkdir -p $fb/.slots/1; print -r -- "$holdme" > $fb/.slots/1/owner; rm -f $tmp/m2ran
out=$(run_here m2 "date +%s > $tmp/m2ran #perf" SCENIC_TESTS_SLOT_WAIT=5); rc=$?
[[ ! -e $tmp/m2ran && $rc == 3 && $out == *"NOT RUN: no test-Mac slot within 30 min"* && ! -e $fb/.slots/m1 ]] \
  && ok "no slot for a measurement run: its turn freed" || no "no slot for a measurement run: its turn freed" "$rc: $out; $(ls $fb/.slots)"
rm -rf $fb/.slots
# measures= of the capacity file: that many at once.
print $'slots=3\npublish_wait=1\nmeasures=2' > $fb/capacity; rm -f $tmp/{m1go,m1end,m2ran}
run_here m1 "touch $tmp/m1go; until [[ -e $tmp/m1end ]]; do sleep 0.2; done #perf" > $tmp/m1out 2>&1 &
m1p=$!
said_in $tmp/m1go ''
bounded_run m2 "date +%s > $tmp/m2ran #perf" $tmp/m2ran $tmp/m2out; out=$(<$tmp/m2out)
touch $tmp/m1end; wait $m1p
[[ -e $tmp/m2ran && $out == *"a measurement run, turn 2 of 2)"* && $out != *"turns are taken"* ]] \
  && ok "the capacity file's measures=: that many at once" || no "the capacity file's measures=: that many at once" "$out"
print $'slots=3\npublish_wait=1' > $fb/capacity; rm -rf $fb/.slots
# here_on_test_mac's measurement run: its turn too, freed as it ends.
mkdir -p $fb/.slots/m1; print -r -- "$holdme" > $fb/.slots/m1/owner; rm -f $tmp/hran
( HOME=$fh here_on_test_mac h5 $here "touch $tmp/hran #perf" > $tmp/hout 2>&1 ) &
hp=$!
said_in $tmp/hout "measurement turns are taken"
[[ ! -e $tmp/hran && $(<$tmp/hout) == *"measurement turns are taken"* ]] && ok "a measurement run on the test Mac waits for its turn" || no "a measurement run on the test Mac waits for its turn" "$(<$tmp/hout)"
rm -rf $fb/.slots/m1; wait $hp
[[ -e $tmp/hran && $(<$tmp/hout) == *"a measurement run, turn 1 of 1)"* && -z $(ls $fb/.slots) ]] && ok "and goes once it is free, its turn freed" || no "and goes once it is free, its turn freed" "$(<$tmp/hout); $(ls $fb/.slots)"
rm -rf $fb/.slots
# Its waiting line with no owner to name (a turn just taken, its owner not yet written), its stdin
# open (a caller's, never closed): said, and the run goes once that turn is freed (10 s on, no owner).
# (Its stdin a fifo whose one writer is this shell: closed after, a run hung reading it ends then.)
mkdir -p $fb/.slots/m1; rm -f $tmp/hran $tmp/stdin; mkfifo $tmp/stdin
( HOME=$fh here_on_test_mac h6 $here "touch $tmp/hran #perf" < $tmp/stdin > $tmp/hout 2>&1 ) &
hp=$!
exec {sfd}>$tmp/stdin
said_in $tmp/hran ''
[[ -e $tmp/hran && $(<$tmp/hout) == *"measurement turns are taken ()"* ]] && ok "a measurement run's wait with no owner to name, its stdin open: it goes" || no "a measurement run's wait with no owner to name, its stdin open: it goes" "$(<$tmp/hout)"
exec {sfd}>&-
[[ -e $tmp/hran ]] || { rm -rf $fb/.slots/m1; kill -TERM $hp 2>/dev/null }  # (the run held up, a broken one's: ended, not waited on)
wait $hp; rm -rf $fb/.slots $tmp/stdin

# A gone run's slot is freed; a live one's kept, its owner written under another LANG and TZ (#1555)
# or in the form before #1555 (ps's start time in the writer's own locale and zone).
true & dead=$!; wait $dead
mkdir -p $fb/.slots/6; print -r -- "$dead Fri Nov 20 20:00:00 2026 test" > $fb/.slots/6/owner
free_stale_slot $fb 6
[[ ! -e $fb/.slots/6 ]] && ok "a gone run's slot freed" || no "a gone run's slot freed" "$(ls $fb/.slots)"
mkdir -p $fb/.slots/6
print -r -- "$(env -u LC_ALL LANG=fr_FR.UTF-8 TZ=Asia/Tokyo zsh -c 'source $1; proc_id $2' zsh $lib $$) test" > $fb/.slots/6/owner
LC_ALL=en_US.UTF-8 TZ=America/Vancouver free_stale_slot $fb 6
[[ -e $fb/.slots/6/owner ]] \
  && ok "a slot whose owner was written under LANG=fr_FR and another TZ: still alive, kept" || no "a slot whose owner was written under LANG=fr_FR and another TZ: still alive, kept" "$(cat $fb/.slots/6/owner 2>&1) vs $(proc_id)"
rm -rf $fb/.slots/6; mkdir -p $fb/.slots/6
print -r -- "$$ $(ps -o lstart= -p $$) test" > $fb/.slots/6/owner
free_stale_slot $fb 6
[[ -e $fb/.slots/6/owner ]] \
  && ok "a slot whose owner id is in the form before #1555: still alive, kept" || no "a slot whose owner id is in the form before #1555: still alive, kept" "$(cat $fb/.slots/6/owner 2>&1) vs $(proc_id)"
rm -rf $fb/.slots

exit $failed
