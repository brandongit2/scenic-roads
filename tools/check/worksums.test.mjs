// node --test tools/check/worksums.test.mjs: the build page's sums (web/buildpage/sums.js): the
// headline's share of the whole build's work, the schedule's lanes worth a row, its past jobs,
// slots and Macs, and the wait while this Mac hasn't read the build's state.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { BUILT_EVERY_MS, builtAgainMs, levelOf, mapTargets, savedView, busyLanes, finishedTiles, inRings, mapTiles, queuedTiles, regionWork, regionsShown, rowsWindow, stageFill, stageSegments, stepTotals, isSlotOf, laneGroups, macSlot, notRead, packRuns, publishedBefore, pastFrom, pastRuns, jobLinks, runNumbers, SCHED_MIN_SPAN, viewPan, viewRange, viewZoom, READ_RETRY_MS, READ_WAIT_MS, runningTiles, slotName, slotNo, startOf, targetsOf, tileBox, tileCovers, tileOf, topRegion, ringsArea, phaseBreakdown, phaseSplit } from '../../web/buildpage/sums.js';

test('map: tiles from targets, their squares', () => {
  assert.deepEqual(tileOf('6/10/15'), { z: 6, x: 10, y: 15 });
  assert.equal(tileOf('catalog'), null);
  assert.equal(tileOf('3/8/0'), null);
  assert.deepEqual(tileBox({ z: 3, x: 1, y: 2 }), [125, 250, 125]);
});

test('map: a job\'s targets from its start or lease event, else its words', () => {
  const evs = [{ kind: 'start', step: 'pack', t: 100, targets: ['6/1/1', '6/1/2'] }, { kind: 'lease', job: '3-7', targets: ['6/2/2'] }];
  assert.deepEqual(targetsOf({ step: 'pack', id: 'pack 6/1/1', started: 103 }, evs), ['6/1/1', '6/1/2']);
  assert.deepEqual(targetsOf({ step: 'pack', id: 'pack 6/1/1', started: 200 }, evs), ['6/1/1']);
  assert.deepEqual(targetsOf({ job: '3-7', what: 'x' }, evs), ['6/2/2']);
  assert.deepEqual(targetsOf({ job: '3-8', what: 'unit 6/3/3 6/3/4' }, evs), ['6/3/3', '6/3/4']);
});

test('map: running tiles filled from live, else from its progress\'s share', () => {
  const live = runningTiles([{ step: 'unit', targets: ['6/1/1', '6/1/2', '6/1/3'], live: { targets: 3, targets_done: 1, target: '6/1/2', target_since: 940 } }], { unit: 120 }, 1000);
  assert.deepEqual([...live].map(([k, v]) => [k, v.frac, v.current]), [['unit 6/1/1', 1, false], ['unit 6/1/2', 0.5, true], ['unit 6/1/3', 0, false]]);
  const capped = runningTiles([{ step: 'unit', targets: ['6/1/2'], live: { targets: 1, target: '6/1/2', target_since: 0 } }], { unit: 10 }, 1000);
  assert.equal(capped.get('unit 6/1/2').frac, 0.95);
  const beat = runningTiles([{ step: 'unit', targets: ['6/1/1', '6/1/2', 'x'], frac: 0.75 }], {}, 0);
  assert.deepEqual([...beat].map(([k, v]) => [k, v.frac]), [['unit 6/1/1', 1], ['unit 6/1/2', 0.5]]);
});

test('map: finished tiles in the window, the last end each', () => {
  const f = finishedTiles([
    { kind: 'end', step: 'pack', t: 50, targets: ['6/1/1'] },
    { kind: 'end', step: 'pack', t: 150, targets: ['6/1/1', 'catalog'] },
    { kind: 'done', step: 'unit', t: 160, ok: false, targets: ['6/2/2'] },
    { kind: 'start', step: 'unit', t: 170, targets: ['6/3/3'] },
  ], 100);
  assert.deepEqual([...f].map(([k, v]) => [k, v.t]), [['pack 6/1/1', 150]]);
});

test('map: every tile the keys record stays finished, whatever the window and events held (#674)', () => {
  // (Live, 26 Oct: terrain-deep's northeastern Ontario tiles ended 7–12 h before; in a 6 h window
  // they were gone, the newer central ones alone drawn.)
  const ends = [
    { kind: 'end', step: 'terrain-deep', t: 1000, worker: 'mini #3', targets: ['10/257/342', '10/257/343'] },
    { kind: 'done', step: 'terrain-deep', t: 9000, worker: 'm6', targets: ['10/264/360'] },
  ];
  const built = { 'terrain-deep': ['10/257/342', '10/257/343', '10/264/360', '10/100/100'] };
  assert.deepEqual([...finishedTiles(ends, 5000).keys()], ['terrain-deep 10/264/360'], 'the window alone');
  const f = finishedTiles(ends, 5000, built);
  assert.deepEqual([...f.keys()].sort(), ['terrain-deep 10/100/100', 'terrain-deep 10/257/342', 'terrain-deep 10/257/343', 'terrain-deep 10/264/360']);
  assert.deepEqual(f.get('terrain-deep 10/257/342'), { t: 1000, step: 'terrain-deep', worker: 'mini #3' }, 'its end held: its time, before the window too');
  assert.deepEqual(f.get('terrain-deep 10/100/100'), { t: null, step: 'terrain-deep', worker: null }, 'none held');
  // (The page's events gone, a new numbering: the recorded tiles stay.)
  assert.equal(finishedTiles([], 5000, built).size, 4);
  // (Finished, not merged into the keys yet: from its end.)
  assert.ok(finishedTiles([{ kind: 'done', step: 'terrain-deep', t: 9500, targets: ['10/1/1'] }], 5000, built).has('terrain-deep 10/1/1'));
  // (Published by the latest catalogue's word alone (#866, #1602), whenever each finished.)
  const both = (v) => new Map([...v.finished, ...v.published]);
  const told = finishedTiles(ends, 5000, built, {}, { published: { 'terrain-deep': [0, 3] }, readAt: 9900 });
  const fin = both(mapTiles(new Map(), new Map(), told, {}));
  assert.deepEqual([...fin].map(([k, v]) => [k.split(' ')[1], v.state]).sort(), [['10/100/100', 'published'], ['10/257/342', 'published'], ['10/257/343', 'completed'], ['10/264/360', 'completed']]);
  assert.equal(mapTiles(new Map(), new Map(), f, {}, {}).finished.get('terrain-deep 10/100/100').state, 'completed', 'no catalogue read: none published');
  assert.equal(mapTiles(new Map(), new Map(), f, { member: 'm6' }, {}).finished.size, 1, 'a member: the tiles its ends name');
});

test('map: a tile is published by the catalogue alone, whatever the history holds (#1602)', () => {
  // (Live, 30 Nov: the page's history began after the last catalogue, 3219 of 22 Nov; every pack,
  // lo and root tile ended in it read "completed, not yet on the map", the map caught up.)
  const readAt = 2000;
  const ends = [
    { kind: 'end', step: 'pack', t: 1500, worker: 'm4', targets: ['6/1/1', '6/1/2'] },
    { kind: 'end', step: 'lo', t: 1500, worker: 'm4', targets: ['3/0/0'] },
    { kind: 'end', step: 'terrain-root', t: 1500, worker: 'm4', targets: ['terrain-root'] },
    { kind: 'end', step: 'pack', t: readAt + 10, worker: 'm4', targets: ['6/1/3'] },
  ];
  const built = { pack: ['6/1/1', '6/1/2', '6/1/3'], lo: ['3/0/0'], 'terrain-root': ['0/0/0'] };
  const published = { pack: [0, 2], lo: [0], 'terrain-root': [0] };
  const states = (f) => Object.fromEntries([...both(mapTiles(new Map(), new Map(), f, {}))].map(([k, v]) => [k, v.state]));
  const both = (v) => new Map([...v.finished, ...v.published]);
  assert.deepEqual(states(finishedTiles(ends, 0, built, {}, { published, readAt })), {
    'pack 6/1/1': 'published', // a named step's, the catalogue has it
    'pack 6/1/2': 'completed', // the catalogue hasn't it as built
    'pack 6/1/3': 'completed', // built again after the keys were read: the catalogue's word is of the build before
    'lo 3/0/0': 'published',
    'terrain-root 0/0/0': 'published', // a root step's, its root tile
  });
  // (Ended by the records' save: the catalogue's word holds.)
  assert.equal(states(finishedTiles(ends, 0, built, {}, { published, readAt: readAt + 10 }))['pack 6/1/3'], 'published');
  // (Review: ended before the keys were read but after the records read were saved, its hand-off
  // not in them: by the save's time (/api/built's `saved`), not the read's (`at`).)
  const answer = { at: readAt + 60, saved: readAt };
  assert.equal(states(finishedTiles(ends, 0, built, {}, { published, readAt: answer.saved }))['pack 6/1/3'], 'completed');
});

test('map: /api/built asked again in 3 s, doubling to the minute, until it names a map update (#1602 review)', () => {
  const waits = [];
  for (let w = 0, i = 0; i < 8; i++) waits.push((w = builtAgainMs(w)));
  assert.deepEqual(waits, [3000, 6000, 12000, 24000, 48000, 60000, 60000, 60000]);
  assert.equal(BUILT_EVERY_MS, 60000);
});

test('map: a step that publishes nothing has no finished tiles; its queued and running ones stay (#1602)', () => {
  const noMap = ['bldprep', 'peaks'];
  const ends = [
    { kind: 'end', step: 'bldprep', t: 100, worker: 'm4', targets: ['6/1/1'] },
    { kind: 'end', step: 'peaks', t: 100, worker: 'm4', targets: ['6/2/2'] },
    { kind: 'end', step: 'pack', t: 100, worker: 'm4', targets: ['6/1/1'] },
  ];
  const built = { bldprep: ['6/1/1', '6/3/3'], peaks: ['6/2/2'], pack: ['6/1/1'] };
  const done = finishedTiles(ends, 0, built, {}, { published: { pack: [0] }, readAt: 200, noMap });
  assert.deepEqual([...done.keys()], ['pack 6/1/1'], 'neither recorded nor ended: no finished tile of theirs');
  assert.equal(finishedTiles(ends, 0, built, {}, { published: { pack: [0] }, readAt: 200 }).size, 4, 'told nothing: drawn');
  const running = new Map([['bldprep 6/4/4', { step: 'bldprep', frac: 0.5, current: true, run: { mac: 'm4' } }]]);
  const queued = new Map([['bldprep 6/1/1', { step: 'bldprep', at: 300, mac: 'm4' }], ['peaks 6/5/5', { step: 'peaks', at: 300, mac: 'm4' }]]);
  const m = mapTiles(running, queued, done, {});
  assert.deepEqual([...m.running].map(([k, v]) => `${k}:${v.state}`), ['bldprep 6/4/4:progress']);
  assert.deepEqual([...m.queued].map(([k, v]) => `${k}:${!!v.built}`), ['bldprep 6/1/1:false', 'peaks 6/5/5:false'], 'queued, never on the map before');
  assert.deepEqual([...m.published.keys()], ['pack 6/1/1']);
  assert.equal(m.finished.size, 0);
});

test('map: a tile built with nothing for the map is its own state, hidden until shown (#839)', () => {
  // (Live, 29 Oct: 10/266/334 ran, found no fine data, recorded done, no pack: it had shown as
  // published with no catalogue.)
  const ends = [{ kind: 'end', step: 'terrain-deep', t: 1000, worker: 'mini #3', targets: ['10/266/334'] }];
  const built = { 'terrain-deep': ['10/266/334', '10/266/335', '10/266/336'] };
  const f = finishedTiles(ends, 5000, built, { 'terrain-deep': [0, 2] }, { published: { 'terrain-deep': [1] } });
  assert.deepEqual(f.get('terrain-deep 10/266/334'), { t: 1000, step: 'terrain-deep', worker: 'mini #3', none: true, pub: false }, 'its end held, still none');
  assert.equal(f.get('terrain-deep 10/266/336').none, true);
  assert.equal(f.get('terrain-deep 10/266/335').none, undefined);
  const hidden = mapTiles(new Map(), new Map(), f, {});
  assert.deepEqual([...hidden.finished.keys()], [], 'empty: hidden by default');
  assert.deepEqual([...hidden.published.keys()], ['terrain-deep 10/266/335'], 'the one with a pack: published');
  const shown = mapTiles(new Map(), new Map(), f, { tiles: { empty: true } });
  assert.deepEqual([...shown.finished].map(([k, v]) => [k.split(' ')[1], v.state]).sort(), [['10/266/334', 'empty'], ['10/266/336', 'empty']], 'before the catalogue check');
  assert.equal(mapTiles(new Map(), new Map(), f, { tiles: { empty: true } }, { solo: ['slope-deep'] }).finished.size, 0, 'another step soloed');
});

test('map: published only while the latest catalogue names its output; a drop leaves the map (#866)', () => {
  // (Live, 29-30 Oct: Alaska's deep drops ran at ~22:35, catalogue 756 dropped their packs; their
  // records are none keys, out of /api/built, but their job ends had drawn them as published.)
  const readAt = 100000;
  const ends = [
    { kind: 'end', step: 'terrain-deep', t: 80000, worker: 'mini #1', targets: ['10/10/337'] }, // a drop's
    { kind: 'end', step: 'terrain-deep', t: readAt - 60, worker: 'mini #1', targets: ['10/9/9'] }, // not yet in the keys read
    { kind: 'end', step: 'terrain-hi', t: 80000, worker: 'mini #1', targets: ['6/1/1'] },
    { kind: 'end', step: 'pack', t: 80000, worker: 'mini #1', targets: ['6/1/1'] },
  ];
  const built = { 'terrain-deep': ['10/266/335', '10/266/336'], 'terrain-hi': ['6/1/1'] };
  const published = { 'terrain-deep': [0], 'terrain-hi': [] };
  const dropped = { 'terrain-deep': ['10/10/337'] };
  const f = finishedTiles(ends, 0, built, {}, { published, dropped, readAt });
  assert.equal(f.has('terrain-deep 10/10/337'), false, 'the drop: no tile');
  assert.equal(f.has('terrain-deep 10/9/9'), true, 'ended after the keys were read: kept');
  assert.equal(f.get('terrain-hi 6/1/1').pub, false, 'its end taken, the catalogue still says');
  const m = mapTiles(new Map(), new Map(), f, {});
  assert.deepEqual([...m.published.keys()].sort(), ['terrain-deep 10/266/335']);
  assert.equal(m.finished.get('terrain-deep 10/266/336').state, 'completed', 'not named by the latest: not published');
  assert.equal(m.finished.get('terrain-hi 6/1/1').state, 'completed');
  assert.equal(m.finished.get('terrain-deep 10/9/9').state, 'completed', 'not in the keys read: not told published');
  assert.equal(m.finished.get('pack 6/1/1').state, 'completed', 'not recorded: not told published');
  // (No keys read yet: the drop's end can't be told from a build's.)
  const old = finishedTiles(ends, 0, built);
  assert.ok(old.has('terrain-deep 10/10/337'));
});

test('map: the queue from the forecast, the earliest where two Macs name a tile (#685)', () => {
  const a = { at: 1000, macs: { m6: { unit: [['6/1/1', 60], ['norway', 5]], pack: [['3/0/0', 10]] }, mini: { unit: [['6/1/1', 30], ['6/1/2', 90]] } } };
  const q = queuedTiles(a);
  assert.deepEqual([...q.keys()].sort(), ['pack 3/0/0', 'unit 6/1/1', 'unit 6/1/2']);
  assert.deepEqual(q.get('unit 6/1/1'), { step: 'unit', at: 1030, mac: 'mini' });
  assert.equal(queuedTiles(null).size, 0);
});

test('map: the view keeps tiles by state, member, tile level and solo (#615, #627, #685)', () => {
  const running = new Map([['unit 6/1/1', { step: 'unit', frac: 0, run: { mac: 'A' } }], ['unit 6/1/2', { step: 'unit', frac: 0.4, current: true, run: { mac: 'A' } }], ['slope 6/1/3', { step: 'slope', frac: 1, run: { mac: 'B #2' } }]]);
  const queued = new Map([['unit 6/3/3', { step: 'unit', at: 5, mac: 'B' }], ['unit 6/2/2', { step: 'unit', at: 9, mac: 'A' }], ['unit 6/1/1', { step: 'unit', at: 1, mac: 'A' }]]);
  const done = new Map([['pack 3/0/0', { t: 100, step: 'pack', worker: 'B', pub: true }], ['unit 6/2/2', { t: 300, step: 'unit', worker: 'A', pub: false }], ['unit 6/1/2', { t: 50, step: 'unit', worker: 'A', pub: true }], ['unit 6/4/4', { t: 150, step: 'unit', worker: 'A', pub: true }]]);
  const keys = (v) => Object.fromEntries(Object.entries(v).map(([k, m]) => [k, [...m.keys()].sort()]));
  const states = (v) => [...v.running, ...v.queued, ...v.finished, ...v.published].map(([k, x]) => `${k}:${x.state}`).sort();
  // (Running first, then the queue (built before, to be built again: its finished tile not drawn), then finished.)
  assert.deepEqual(states(mapTiles(running, queued, done, {})), ['pack 3/0/0:published', 'slope 6/1/3:completed', 'unit 6/1/1:queued', 'unit 6/1/2:progress', 'unit 6/2/2:queued', 'unit 6/3/3:queued', 'unit 6/4/4:published']);
  // (Published tiles always apart, drawn only for a solo (#833); queued off.)
  assert.deepEqual(keys(mapTiles(running, queued, done, { tiles: { queued: false } })), { running: ['slope 6/1/3', 'unit 6/1/2'], queued: [], finished: [], published: ['pack 3/0/0', 'unit 6/4/4'] });
  // (A queued tile built before, whenever, published or not: `built` (#833, the page then asks the catalogues when it was last published); one never built, not.)
  assert.deepEqual([...mapTiles(running, queued, done, {}).queued].map(([k, v]) => `${k}:${!!v.built}`).sort(), ['unit 6/2/2:true', 'unit 6/3/3:false']);
  // (Published before (#833 review, #994): by the step's own outputs when a catalogue kept
  // published them, record or not; by any step's at its tile (a step whose files aren't told by
  // name) only when built too. Asked by its step.)
  const at = (t, step) => (step === 'terrain-deep' && t.x === 259 ? { t: 7, n: 734, own: true } : step === 'unit' && t.z === 6 ? { t: 6, n: 600, own: true } : step === 'pack' ? { t: 5, n: 514 } : null);
  assert.deepEqual(publishedBefore('terrain-deep 10/259/349', { step: 'terrain-deep' }, at), { t: 7, n: 734, own: true });
  assert.equal(publishedBefore('terrain-deep 10/271/349', { step: 'terrain-deep', built: true }, at), null);
  assert.equal(publishedBefore('slope-deep 10/259/349', { step: 'slope-deep', built: true }, at), null);
  assert.deepEqual(publishedBefore('unit 6/3/3', { step: 'unit' }, at), { t: 6, n: 600, own: true });
  assert.deepEqual(publishedBefore('pack 6/2/2', { step: 'pack', built: true }, at), { t: 5, n: 514 });
  assert.equal(publishedBefore('pack 6/3/3', { step: 'pack' }, at), null);
  assert.equal(publishedBefore('worldwide', { step: 'unit', built: true }, at), null);
  // (No catalogue yet: nothing published, every finish completed.)
  const untold = new Map([...done].map(([k, { pub, ...d }]) => [k, d]));
  assert.deepEqual(states(mapTiles(new Map(), new Map(), untold, {})), ['pack 3/0/0:completed', 'unit 6/1/2:completed', 'unit 6/2/2:completed', 'unit 6/4/4:completed']);
  const macOf = (w) => w.split(' #')[0];
  assert.deepEqual(keys(mapTiles(running, queued, done, { member: 'B' }, { macOf })), { running: ['slope 6/1/3'], queued: ['unit 6/3/3'], finished: [], published: ['pack 3/0/0'] });
  // (A solo: its steps alone, its published tiles apart whatever the states shown.)
  const solo = mapTiles(running, queued, done, { tiles: { published: false } }, { solo: ['unit'] });
  assert.deepEqual(keys(solo), { running: ['unit 6/1/1', 'unit 6/1/2'], queued: ['unit 6/2/2', 'unit 6/3/3'], finished: [], published: ['unit 6/4/4'] });
  assert.deepEqual(keys(mapTiles(running, queued, done, {}, { solo: ['pack'] })), { running: [], queued: [], finished: [], published: ['pack 3/0/0'] });
  // (Tile levels, by the packs' zooms: hi off hides every z6 tile, lo off every z3.)
  assert.deepEqual(keys(mapTiles(running, queued, done, { offLevels: ['hi'] })), { running: [], queued: [], finished: [], published: ['pack 3/0/0'] });
  assert.deepEqual(['0/0/0', '3/1/1', '6/1/1', '10/1/1', 'terrain-deep 10/5/5', '8/1/1'].map(levelOf), ['root', 'lo', 'hi', 'deep', 'deep', 'z8']);
  // (A root step's worldwide target is the root tile; others' as they are.)
  // (A view saved before #858: its levels off read under their new name, which wins once written.)
  assert.deepEqual(savedView({ offAreas: ['lo'], member: 'm6' }), { offLevels: ['lo'], member: 'm6' });
  assert.deepEqual(savedView({ offAreas: ['lo'], offLevels: ['hi'] }), { offLevels: ['hi'] });
  assert.deepEqual(savedView(null), {});
  assert.deepEqual([mapTargets('terrain-root', ['terrain-root']), mapTargets('slope-root', []), mapTargets('unit', ['6/1/1'])], [['0/0/0'], ['0/0/0'], ['6/1/1']]);
  assert.deepEqual([...finishedTiles([{ kind: 'end', t: 5, step: 'slope-root', targets: ['slope-root'] }], 0).keys()], ['slope-root 0/0/0']);
  assert.equal(tileCovers({ z: 1, x: 1, y: 0 }), '0.0°–85.1° N, 0.0°–180.0° E');
});

test('map: two steps on one tile are two entries, running and finished (#615)', () => {
  const runs = [{ step: 'marks', targets: ['3/1/2'], frac: 0.5 }, { step: 'bldg', targets: ['3/1/2'], frac: 0 }];
  assert.deepEqual([...runningTiles(runs, {}, 0).keys()].sort(), ['bldg 3/1/2', 'marks 3/1/2']);
  const ends = [{ kind: 'end', t: 10, step: 'marks', targets: ['3/1/2'] }, { kind: 'done', t: 20, step: 'bldg', targets: ['3/1/2'] }];
  const f = finishedTiles(ends, 0);
  assert.deepEqual([...f].map(([k, v]) => [k, v.step]).sort(), [['bldg 3/1/2', 'bldg'], ['marks 3/1/2', 'marks']]);
  assert.deepEqual(tileOf('marks 3/1/2'), { z: 3, x: 1, y: 2 });
});

test('map: a point in rings, nonzero', () => {
  const sq = [0, 0, 10, 0, 10, 10, 0, 10, 0, 0];
  assert.equal(inRings([sq], 5, 5), true);
  assert.equal(inRings([sq], 15, 5), false);
  // A hole (wound the other way) is outside; the ring round it is not.
  const hole = [4, 4, 4, 6, 6, 6, 6, 4, 4, 4];
  assert.equal(inRings([sq, hole], 5, 5), false);
  assert.equal(inRings([sq, hole], 2, 5), true);
  // Two outer rings overlapping (wound alike): inside where they overlap too.
  const over = [5, 0, 15, 0, 15, 10, 5, 10, 5, 0];
  assert.equal(inRings([sq, over], 7, 5), true);
});

test('map: the one region a point picks (#831): holes not hit, the innermost of nested ones', () => {
  const sq = (x, y, d, cw = false) => (cw ? [x, y, x, y + d, x + d, y + d, x + d, y, x, y] : [x, y, x + d, y, x + d, y + d, x, y + d, x, y]);
  const at = (regions, x, y) => topRegion(regions.filter((r) => inRings(r.rings, x, y)).map((r) => ({ id: r.id, area: ringsArea(r.rings) })));
  const island = { id: 'newfoundland', rings: [sq(40, 40, 20)] };
  // Waters with the island as a hole (wound the other way): the island alone is hit there.
  const holed = { id: 'canada-waters', rings: [sq(0, 0, 100), sq(40, 40, 20, true)] };
  assert.equal(inRings(holed.rings, 50, 50), false);
  assert.equal(at([holed, island], 50, 50), 'newfoundland');
  assert.equal(at([holed, island], 10, 10), 'canada-waters');
  // Waters drawn under it, no hole: the smaller wins, in either order.
  const plain = { id: 'canada-waters', rings: [sq(0, 0, 100)] };
  assert.equal(at([plain, island], 50, 50), 'newfoundland');
  assert.equal(at([island, plain], 50, 50), 'newfoundland');
  // An enclave (Lesotho in South Africa, holed), the Vatican in Italy.
  const za = { id: 'za', rings: [sq(0, 0, 100), sq(30, 30, 10, true)] }, ls = { id: 'ls', rings: [sq(30, 30, 10)] };
  assert.equal(at([za, ls], 35, 35), 'ls');
  const it = { id: 'it', rings: [sq(0, 0, 100)] }, va = { id: 'va', rings: [sq(50, 50, 0.1)] };
  assert.equal(at([it, va], 50.05, 50.05), 'va');
  assert.equal(at([it, va], 20, 20), 'it');
  assert.equal(at([za, ls], 200, 200), null);
  // A hole takes its area off (negative); two outer rings add.
  assert.equal(ringsArea([sq(0, 0, 10), sq(20, 0, 10)]), 200);
  assert.equal(ringsArea([sq(0, 0, 10), sq(2, 2, 4, true)]), 84);
  assert.equal(ringsArea([sq(2, 2, 4, true)]), 0);
});

test('lanes: only those with a bar in the window, in their order', () => {
  const lanes = {
    'm6': [{ from: 100, until: 200 }],
    'm6 #2': [],
    'm6 #3': [{ from: 10, until: 50 }], // ended before the window
    'm1': [{ from: 900, until: 1200 }], // starts in it
    'm1 #2': [{ from: 5000, until: 6000 }], // after it
  };
  assert.deepEqual(busyLanes(['m6', 'm6 #2', 'm6 #3', 'm1', 'm1 #2', 'gone'], lanes, 60, 1000), ['m6', 'm1']);
});

test('not read yet: a quiet state and a retry every 2 s, an error after a minute', () => {
  const a = notRead(false, 1000, 3000);
  assert.equal(a.error, null);
  assert.equal(a.retryMs, READ_RETRY_MS);
  assert.equal(a.state, "reading the build's state…");
  assert.match(notRead(true, 0, READ_WAIT_MS - 1).state, /stale/);
  const z = notRead(true, 0, READ_WAIT_MS);
  assert.equal(z.retryMs, null);
  assert.equal(z.state, null);
  assert.match(z.error, /hasn't read the build's state in 60 s/);
  // (Counted from the first 503 in a row: still an error, no quick retry, minutes on.)
  const later = notRead(false, 0, 5 * READ_WAIT_MS);
  assert.equal(later.retryMs, null);
  assert.match(later.error, /in 300 s/);
});

test("slots: a worker's slot of a host, and a job's lane by its slot index", () => {
  assert.equal(slotNo('m6', 'm6'), 1);
  assert.equal(slotNo('m6 #3', 'm6'), 3);
  assert.equal(slotNo('m6 #1', 'm6'), null); // (#1 is the bare name)
  assert.equal(slotNo('m4x', 'm6'), null);
  assert.equal(slotNo('m6 #2x', 'm6'), null);
  assert.ok(isSlotOf('m6 #2', 'm6') && !isSlotOf('m1', 'm6'));
  assert.equal(slotName('m6', 0), 'm6');
  assert.equal(slotName('m6', 2), 'm6 #3');
});

test("past jobs: each job's end since `from`, by start, once each", () => {
  const ev = [
    { kind: 'end', seq: 5, t: 500, secs: 100, step: 'unit', worker: 'm6 #2', targets: ['a', 'b'], ok: true },
    { kind: 'start', seq: 6, t: 510, step: 'unit', worker: 'm6' },
    { kind: 'end', seq: 7, t: 300, secs: 250, step: 'depth', worker: 'm1', targets: ['c'], ok: false },
    { kind: 'end', seq: 5, t: 500, secs: 100, step: 'unit', worker: 'm6 #2', targets: ['a', 'b'] }, // the same again
    { kind: 'end', seq: 8, t: 90, secs: 10, step: 'unit', worker: 'm6' }, // before `from`
    { kind: 'end', seq: 9, t: 600, step: 'unit', worker: 'm6' }, // no time
  ];
  const r = pastRuns(ev, 100);
  assert.deepEqual(r.map((x) => [x.lane, x.step, x.from, x.until, x.n, x.ok]), [['m1', 'depth', 50, 300, 1, false], ['m6 #2', 'unit', 400, 500, 2, true]]);
});

test("past jobs: a worker's leased jobs too (done, fail), each on its Mac's first lane free", () => {
  const ev = [
    { kind: 'done', seq: 1, t: 200, secs: 100, step: 'pois', worker: 'm6', targets: ['a'], ok: true },
    { kind: 'fail', seq: 2, t: 250, secs: 100, step: 'unit', worker: 'm6', targets: ['b'], ok: false },
    { kind: 'done', seq: 3, t: 400, secs: 150, step: 'pois', worker: 'm6', targets: ['c'], ok: true },
    { kind: 'lapse', seq: 4, t: 400, step: 'pois', worker: 'm6', targets: ['d'] }, // no time: not a run
  ];
  const r = pastRuns(ev, 0, ['m6']);
  assert.deepEqual(r.map((x) => [x.lane, x.from, x.ok]), [['m6', 100, true], ['m6 #2', 150, false], ['m6', 250, true]]);
});

test('past jobs: what each waited on, as its start or lease names it (none before #791)', () => {
  const ev = [
    { kind: 'lease', seq: 11, t: 90, job: '3-4', step: 'terrain-hi', worker: 'm1', targets: ['6/1/1'] },
    { kind: 'done', seq: 12, t: 100, secs: 10, job: '3-4', step: 'terrain-hi', worker: 'm1', targets: ['6/1/1'] },
    { kind: 'start', seq: 13, t: 110, step: 'unit', worker: 'm6', targets: ['6/1/1'], after: [12] },
    { kind: 'start', seq: 14, t: 111, step: 'depth', worker: 'm6 #2' },
    { kind: 'end', seq: 15, t: 200, secs: 90, step: 'unit', worker: 'm6', targets: ['6/1/1'] },
    { kind: 'end', seq: 16, t: 210, secs: 99, step: 'depth', worker: 'm6 #2', targets: ['6/1/1'] },
  ];
  // (Given out of order: the page's past ends before its live events.)
  const r = pastRuns([...ev].reverse(), 0, ['m1', 'm6']);
  assert.deepEqual(r.map((x) => [x.seq, x.after]), [[12, []], [15, [12]], [16, []]]);
  // An end whose start isn't held names none, not an earlier start's of its slot and step.
  const again = [...ev, { kind: 'end', seq: 17, t: 300, secs: 50, step: 'unit', worker: 'm6', targets: ['6/1/2'] }];
  assert.deepEqual(pastRuns(again, 0, ['m1', 'm6']).find((x) => x.seq === 17).after, []);
  // A running job's: the lead's own by its start (its slot's first), a member's by its lease.
  assert.deepEqual(startOf({ step: 'unit', id: 'unit 6/1/1', started: 112 }, ev)?.after, [12]);
  const two = [...ev, { kind: 'start', seq: 18, t: 112, step: 'unit', worker: 'm6 #2', targets: ['6/2/2'] }];
  assert.deepEqual(startOf({ step: 'unit', id: 'unit 6/1/1', started: 112, worker: 'm6' }, two)?.after, [12]);
  assert.equal(startOf({ job: '3-4' }, ev)?.seq, 11);
  assert.equal(startOf({ step: 'terrain-hi', id: 'x', started: 95 }, ev), null);
});

test("a Mac's lanes one group whatever names it went by", () => {
  const hosts = ['Mac-mini-de-Brandon', 'MacBook-Pro-de-Brandon'];
  assert.deepEqual(macSlot('Mac-mini #3', hosts), { host: 'Mac-mini-de-Brandon', slot: 3 });
  assert.deepEqual(macSlot('Mac-mini-de-Brandon', hosts), { host: 'Mac-mini-de-Brandon', slot: 1 });
  assert.deepEqual(macSlot('MacBook-Pro-de-Brandon (second job)', hosts), { host: 'MacBook-Pro-de-Brandon', slot: 2 });
  assert.deepEqual(macSlot('iMac-de-Brandon #2', hosts), { host: 'iMac-de-Brandon', slot: 2 }); // gone
  const ev = [
    { kind: 'end', seq: 1, t: 100, secs: 10, step: 'unit', worker: 'Mac-mini #2' },
    { kind: 'end', seq: 2, t: 200, secs: 10, step: 'unit', worker: 'Mac-mini-de-Brandon #2' },
  ];
  const names = [...new Set(pastRuns(ev, 0, hosts).map((x) => x.lane))];
  assert.deepEqual(laneGroups(names, hosts), [{ host: 'Mac-mini-de-Brandon', lanes: ['Mac-mini-de-Brandon #2'] }]);
});

test('past jobs: runs of one step closer than a pixel packed into one segment', () => {
  const run = (step, from, until, n = 1, ok = true) => ({ step, from, until, n, ok });
  const p = packRuns([run('unit', 0, 10), run('unit', 11, 20, 2), run('unit', 40, 50), run('depth', 50, 60, 1, false), run('depth', 60, 70)], 2);
  assert.deepEqual(p.map((x) => [x.step, x.from, x.until, x.n, x.ok, x.parts.length]), [['unit', 0, 20, 3, true, 2], ['unit', 40, 50, 1, true, 1], ['depth', 50, 70, 2, false, 2]]);
});

test("lanes grouped by Mac: the hosts in order, their slots by number, a gone Mac's after", () => {
  const g = laneGroups(['m1 #2', 'm6 #3', 'm6', 'old #2', 'm1', 'old'], ['m6', 'm1']);
  assert.deepEqual(g, [{ host: 'm6', lanes: ['m6', 'm6 #3'] }, { host: 'm1', lanes: ['m1', 'm1 #2'] }, { host: 'old', lanes: ['old', 'old #2'] }]);
  // (A host's name that's another's start isn't its.)
  assert.deepEqual(laneGroups(['m4x', 'm6'], ['m6']), [{ host: 'm6', lanes: ['m6'] }, { host: 'm4x', lanes: ['m4x'] }]);
});

test('past history: asked back a chunk at a time until it reaches the time', () => {
  assert.equal(pastFrom({ seq: 18000, t: 1000 }, 500), 12999);
  assert.equal(pastFrom({ seq: 300, t: 1000 }, 500), 0);
  assert.equal(pastFrom({ seq: 300, t: 400 }, 500), null);
  assert.equal(pastFrom({ seq: 1, t: 1000 }, 500), null);
  assert.equal(pastFrom(null, 500), null);
});

test('regions: work left by step in the table\'s order, timed, by stage', () => {
  const w = regionWork({ unit: 2, pack: 3, zz: 1, slope: 0 }, { unit: 100, pack: 2 }, ['pack', 'unit']);
  assert.deepEqual(w, [{ step: 'pack', k: 3, s: 6 }, { step: 'unit', k: 2, s: 200 }, { step: 'zz', k: 1, s: 0 }]);
  const stage = { pack: 'tiles', unit: 'roads', zz: 'roads' };
  assert.deepEqual(stageSegments(w, (s) => stage[s], ['roads', 'tiles']), [{ stage: 'roads', k: 3, s: 200 }, { stage: 'tiles', k: 3, s: 6 }]);
  assert.deepEqual(regionWork(null, {}, []), []);
});

test('regions: targets built of all by stage', () => {
  const stage = { terrain: 'terrain', 'terrain-lo': 'terrain', unit: 'roads' };
  assert.deepEqual(stageFill({ terrain: [3, 10], 'terrain-lo': [1, 2], unit: [0, 4] }, (s) => stage[s]), { terrain: [4, 12], roads: [0, 4] });
  assert.deepEqual(stageFill(undefined, (s) => stage[s]), {});
});

test('regions: totals by step over regions', () => {
  assert.deepEqual(stepTotals([{ left: { pack: 2, unit: 1 } }, { left: { pack: 5, slope: 0 } }, {}]), { pack: 7, unit: 1 });
});

test('regions: found by folder, ordered to the map, by name, by time left', () => {
  const regs = [
    { id: 'b', name: 'Bravo', crumbs: ['Norway', 'Bravo'], rank: 1, map_at: 50, work: [{ step: 'pack', k: 1, s: 10 }] },
    { id: 'a', name: 'Alpha', crumbs: ['Canada', 'Alpha'], rank: 0, map_at: 90, work: [{ step: 'unit', k: 1, s: 500 }] },
    { id: 'c', name: 'Charlie', on_map: true, rank: 2, work: [] },
    { id: 'd', name: 'Delta', rank: 3, work: [{ step: 'pack', k: 2, s: 10 }] },
  ];
  const ids = (l) => l.map((r) => r.id);
  assert.deepEqual(ids(regionsShown([...regs], 'map', '')), ['b', 'a', 'd', 'c']);
  assert.deepEqual(ids(regionsShown([...regs], 'name', '')), ['a', 'b', 'c', 'd']);
  assert.deepEqual(ids(regionsShown([...regs], 'left', '')), ['a', 'd', 'b', 'c']);
  assert.deepEqual(ids(regionsShown([...regs], 'map', 'NORW')), ['b']);
  assert.deepEqual(ids(regionsShown([...regs], 'map', 'char')), ['c']);
});

test('regions: a virtual list\'s window', () => {
  assert.deepEqual(rowsWindow(0, 100, 20, 1000, 2), [0, 7]);
  assert.deepEqual(rowsWindow(400, 100, 20, 1000, 2), [18, 27]);
  assert.deepEqual(rowsWindow(400, 100, 20, 22, 2), [18, 22]);
  assert.deepEqual(rowsWindow(0, 100, 20, 0), [0, 0]);
});

test('settings: an answer lacking a setting shows "not set" for it alone, the others as said', async () => {
  const { macRows, poolRows } = await import('../../web/buildpage/settings.js');
  const live = { mac: 'm1', in_use: { cores: 2, of: 10, set: false, default: 2 }, memory: { mb: 10240, default_mb: 2048, total_mb: 16384, set: true, by: 'x' }, room: { bytes: null, free: null, disk: null }, sweep_margin: { bytes: 10 * 2 ** 30, default: 10 * 2 ** 30, set: false }, nas_held: { n: 32, default: 32, max: 1000, set: false }, regions_pieces: { bytes: 1e10, default: 1e10, held: 2 ** 30, set: false } };
  assert.deepEqual(macRows(live).map((r) => r.now), ['2 of 10 cores', '10.0 GB', 'off', '10.0 GB', '32 calls', '1.0 GB of 9.3 GB']);
  assert.ok(macRows(live).every((r) => r.input));
  const rows = macRows({ mac: 'm1', memory: live.memory });
  assert.deepEqual(rows.map((r) => [r.key, r.now, !!r.input]), [['in_use', 'not set', false], ['memory', '10.0 GB', true], ['room', 'not set', false], ['sweep_margin', 'not set', false], ['nas_held', 'not set', false], ['regions_pieces', 'not set', false]]);
  assert.deepEqual(macRows({}).map((r) => r.now), ['not set', 'not set', 'not set', 'not set', 'not set', 'not set']);
  // (Task #1566: the regions check's pieces, set: what the folder holds, the cap, who set it.)
  const pieces = macRows({ regions_pieces: { bytes: 4 * 2 ** 30, default: 1e10, held: 0, set: true, by: 'the build page', at: 1 } })[5];
  assert.deepEqual([pieces.now, pieces.input.min], ['0.0 GB of 4.0 GB', 1]);
  assert.match(pieces.note, /set by the build page/);
  assert.match(macRows(live)[5].note, /the default, 9\.3 GB/);
  // (Task #1141: the NAS calls held, set: who set it, and its bounds.)
  const held = macRows({ nas_held: { n: 8, default: 32, max: 1000, set: true, by: 'the build page', at: 1 } })[4];
  assert.deepEqual([held.now, held.input.min, held.input.max], ['8 calls', 1, 1000]);
  assert.match(held.note, /set by the build page/);
  // (The margin without the room's answer: shown and settable, no upper bound.)
  const m = macRows({ sweep_margin: { bytes: 4 * 2 ** 30, default: 10 * 2 ** 30, set: true, by: 'x' } })[3];
  assert.deepEqual([m.now, m.input.max], ['4.0 GB', null]);
  const pool = poolRows({ nas_room: { bytes: 3 * 2 ** 30, free: null }, batch: { minutes: 15, default: 15, set: false, had: true }, overdue: { factor: 4.5, default: 3, set: true, by: 'x', had: true }, hold_catalog: { on: true, set: true, by: 'x', had: true }, near_slope: { on: false, set: false, had: true } });
  assert.deepEqual(pool.map((r) => [r.key, r.now, !!r.input]), [['nas_room', '3.0 GB', true], ['batch_minutes', '15 min', true], ['overdue_factor', '4.5×', true], ['hold_catalog', 'on', true], ['near_slope', 'off', true]]);
  // (Task #1119: publishing's switches, on or off, no field.)
  assert.ok(pool[3].input.toggle && /set by x/.test(pool[3].note) && /off until set/.test(pool[4].note));
  assert.deepEqual(poolRows({ nas_room: { bytes: null } }).map((r) => r.now), ['off', 'not set', 'not set', 'not set', 'not set']);
  // (Task #927 review: a Mac away from the NAS still sets the batch length, which its agent asks of the lead.)
  const away = poolRows({ mac: 'm1', nas_room: null, batch: { minutes: 20, default: 15, set: true, by: 'the build page', had: true }, overdue: { factor: 3, default: 3, set: false, had: false } });
  assert.deepEqual(away.map((r) => [r.key, r.now, !!r.input]), [['nas_room', 'not here', false], ['batch_minutes', '20 min', true], ['overdue_factor', '3×', true], ['hold_catalog', 'not set', false], ['near_slope', 'not set', false]]);
  assert.match(away[1].note, /set by the build page/);
  // (Task #1417 review: the NAS pacing's bounds, each settable within its range, its default until set.)
  const pace = poolRows({ nas_room: null, nas_pace: [
    { name: 'nas-slow', key: 'nas_slow', what: 'the knee', unit: '×', value: 2.5, default: 3, least: 1.5, most: 10, set: true, by: 'x', had: true },
    { name: 'nas-step', key: 'nas_step', what: 'the step', unit: '‰', value: 50, default: 50, least: 10, most: 500, set: false, had: true }] }).slice(5);
  assert.deepEqual(pace.map((r) => [r.key, r.now, r.input.min, r.input.max]), [['nas_slow', '2.5 ×', 1.5, 10], ['nas_step', '50 ‰', 10, 500]]);
  assert.ok(/set by x/.test(pace[0].note) && /the default, 50 ‰/.test(pace[1].note));
});

test("schedule's view: 12 h each side of now at first, held in the domain, zoomed about the pointer (#787)", () => {
  const now = 1000000, lo = now - 7 * 86400, hi = now + 2 * 86400;
  const v = { c: 0, span: 86400 };
  assert.deepEqual(viewRange(v, now, lo, hi), { t0: now - 43200, t1: now + 43200, span: 86400 });
  // Zoomed in twice about a quarter of the way: the time there stays there.
  const z = viewZoom(v, 2, 0.25, now, lo, hi), r = viewRange(z, now, lo, hi);
  assert.equal(r.span, 43200);
  assert.equal(r.t0 + 0.25 * r.span, now - 43200 + 0.25 * 86400);
  // Never narrower than the least span, never wider than the domain.
  assert.equal(viewRange(viewZoom(v, 1e9, 0.5, now, lo, hi), now, lo, hi).span, SCHED_MIN_SPAN);
  assert.equal(viewRange(viewZoom(v, 1e-9, 0.5, now, lo, hi), now, lo, hi).span, hi - lo);
  // Panned past either end: held at it.
  assert.equal(viewRange(viewPan(v, -30 * 86400, now, lo, hi), now, lo, hi).t0, lo);
  assert.equal(viewRange(viewPan(v, 30 * 86400, now, lo, hi), now, lo, hi).t1, hi);
  // The view moves with now: the same view a minute later is a minute later.
  assert.equal(viewRange(v, now + 60, lo + 60, hi).t0, now + 60 - 43200);
  // A timeline of its own least span (the dev job dashboard's, a second): zoomed and panned by it.
  assert.equal(viewRange(viewZoom(v, 1e9, 0.5, now, lo, hi, 1), now, lo, hi, 1).span, 1);
  const s = viewPan(viewZoom(v, 1e9, 0.5, now, lo, hi, 1), 0.5, now, lo, hi, 1);
  assert.deepEqual(viewRange(s, now, lo, hi, 1), { t0: now, t1: now + 1, span: 1 });
});

test("forecast runs: numbered by lane name in byte order, linked both ways (#787)", () => {
  const lanes = { m6: [{}, {}], "Mac-mini": [{}], "m6 #2": [{}] };
  assert.deepEqual(runNumbers(lanes), { first: { "Mac-mini": 0, m6: 1, "m6 #2": 3 }, total: 4 });
  const l = jobLinks([[0, 2], [1, 2], [2, 3]]);
  assert.deepEqual(l.on.get(2), [0, 1]);
  assert.deepEqual(l.then.get(2), [3]);
  assert.equal(l.on.get(0), undefined);
});

test("a step's time breakdown over the footer's range (#844)", () => {
  // (crate::timings::PhaseTimes: runs summed by the first range edge their end is within.)
  const pt = { at: 0, edges: [60, 300, 600, 1800, 3600, 7200, 21600, 86400, 259200, 604800], steps: {
    depth: { phases: [["composing", "compute"], ["reading the depth sources' windows", "nas-read"]],
      b: [[0, 1, 0, 100, 40, [[0, 30, 30, 0, 0], [1, 60, 6, 3.5, 0]]], [6, 2, 1, 200, 50, [[0, 150, 140, 0, 0]]], [8, 5, 0, 900, 0, [[1, 900, 0, 10, 0]]]] },
  } };
  assert.equal(phaseBreakdown(pt, "slope", 21600), null, "a step with no runs");
  // The last minute: the first edge's alone.
  const m = phaseBreakdown(pt, "depth", 60);
  assert.deepEqual([m.runs, m.failed, m.wall, m.untimed], [1, 0, 100, 10]);
  assert.deepEqual(m.parts.map((p) => [p.name, p.wall, p.nas]), [["reading the depth sources' windows", 60, 3.5], ["composing", 30, 0]]);
  // Six hours: the edges up to it; largest first.
  const six = phaseBreakdown(pt, "depth", 21600);
  assert.deepEqual([six.runs, six.failed, six.wall, six.cpu], [3, 1, 300, 90]);
  assert.deepEqual(six.parts.map((p) => [p.name, p.wall, p.cpu]), [["composing", 180, 170], ["reading the depth sources' windows", 60, 6]]);
  // A week: everything; a range between edges takes the edges below it.
  assert.equal(phaseBreakdown(pt, "depth", 604800).runs, 8);
  assert.equal(phaseBreakdown(pt, "depth", 50000).runs, 3);
  assert.equal(phaseBreakdown(pt, "depth", 30), null, "under the first edge: none");
  // Task #1116: of a phase's CPU, what may be other phases' (`u`: [edge, phase, s]), by range.
  const u = { ...pt, steps: { depth: { ...pt.steps.depth, u: [[0, 0, 12], [6, 0, 30], [8, 1, 4]] } } };
  assert.deepEqual(phaseBreakdown(u, "depth", 21600).parts.map((p) => [p.name, p.unsure]), [["composing", 42], ["reading the depth sources' windows", 0]]);
});

test("a phase split into its measured waits and computing (#870)", () => {
  // (`w`: [edge, phase, measured wall, NAS, network, disk, other work]; a part of an older run unmeasured.)
  const pt = { at: 0, edges: [60, 300, 600, 1800, 3600, 7200, 21600, 86400, 259200, 604800], steps: {
    "terrain-deep": { phases: [["making its tiles, its finest zooms sampled, the coarser from them", ""],["reading records", "nas-read"]],
      b: [[0, 2, 0, 200, 300, [[0, 150, 290, 40, 0], [1, 20, 1, 1, 0]]], [6, 1, 0, 100, 10, [[0, 50, 9, 0, 0]]]],
      w: [[0, 0, 100, 41, 2, 7, 0], [6, 0, 50, 10, 0, 0, 5]] },
  } };
  const b = phaseBreakdown(pt, "terrain-deep", 60);
  const deep = b.parts[0];
  assert.deepEqual([deep.measured, deep.waits], [100, { nas: 41, net: 2, disk: 7, other: 0 }]);
  const seg = (p) => phaseSplit(p).map((x) => [x.key, Math.round(x.s * 10) / 10]);
  // Its measured 100 s: 41 NAS, 2 network, 7 disk, 50 computing; the 50 s of older runs unmeasured.
  assert.deepEqual(seg(deep), [["nas", 41], ["net", 2], ["disk", 7], ["cpu", 50], ["old", 50]]);
  const sum = phaseSplit(deep).reduce((t, x) => t + x.s, 0);
  assert.ok(Math.abs(sum - deep.wall) < 1e-9, "the segments add up to the phase's wall time");
  // An older run's phase, nothing measured: one segment, no class said.
  const rec = phaseSplit(b.parts[1]);
  assert.deepEqual(rec.map((x) => [x.key, x.label]), [["old", "not measured (older runs)"]]);
  // Over six hours: both edges' waits.
  const six = phaseBreakdown(pt, "terrain-deep", 21600).parts[0];
  assert.deepEqual(seg(six), [["nas", 51], ["net", 2], ["disk", 7], ["other", 5], ["cpu", 85], ["old", 50]]);
  // What ran alongside (#891, `o`: [edge, phase, [[pair, s], …]]): a strip under the part it ran
  // inside, the first of its pair; held within that part; not in the sum.
  pt.steps["terrain-deep"].o = [[0, 0, [[6, 30], [0, 1.5], [9, 3]]]];
  const o = phaseBreakdown(pt, "terrain-deep", 60).parts[0];
  const split = phaseSplit(o);
  const nasSeg = split.find((x) => x.key === "nas");
  assert.deepEqual(nasSeg.with.map((y) => [y.key, y.s, y.label]), [["cpu", 30, "computing ran alongside"], ["net", 1.5, "network requests ran alongside"]]);
  assert.deepEqual(split.filter((x) => x.key !== "nas").map((x) => x.with.length), [0, 0, 0, 0], "other work's pair: no part of other work to sit under");
  assert.ok(Math.abs(split.reduce((t, x) => t + x.s, 0) - o.wall) < 1e-9, "the strips not in the sum");
  assert.equal(phaseSplit({ wall: 10, measured: 10, waits: { nas: 2, net: 0, disk: 0, other: 0 }, both: [0, 0, 0, 0, 0, 0, 9, 0, 0, 0] })[0].with[0].s, 2, "held within its part");
  // Waits rounded past the measured wall: held within it, no computing.
  assert.deepEqual(phaseSplit({ wall: 10, measured: 10, waits: { nas: 8, net: 4, disk: 0, other: 0 } }).map((x) => x.key), ["nas", "net"]);
});
