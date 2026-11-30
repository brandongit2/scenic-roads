//! Coverage (docs/regions.md): the union of the regions' outlines. A feature is built if it touches
//! the coverage (for a way: any vertex inside, as Geofabrik does).
//!
//! Each outline becomes a [`Shape`]: its rings (flat, [`Rings`]), a buffer (1 km for `osm:` outlines,
//! so piers and coastal roads on a boundary that follows the coastline are in), and a cell grid over
//! its bounding box. Every cell knows whether its centre is inside and which edges cross it (or pass
//! within the buffer), so a point test reads one cell: the centre's state, flipped by each of the
//! cell's edges crossing the segment from the centre to the point, then the buffer's distance to the
//! cell's edges; a cell listing more than `TREE_PAST` edges (a long coast's) is read through the edge
//! tree instead, only the edges near the segment or the point. Building a grid costs one pass over the
//! edges plus a scanline per row. A box test (which edges meet a box: `Shape::meets_rect`,
//! `covers_rect`, `inside_box`, `contains_box`, `fingerprint`) reads the shape's edge tree (`EdgeTree`:
//! boxes of runs of edges along the rings), only where its boxes meet the box.
//! What a whole coverage's tiles are is kept by its version ([`Kept`]). A coverage read from its
//! kept file ([`from_kept`]) holds its shapes' arrays in place, the file mapped (`Slab`).
//!
//! A catalogue records the coverage it was built for, simplified for drawing ([`DrawnRegion`]), so
//! the map draws it from the catalogue rather than from the recipes.

#[cfg(any(test, feature = "testkit"))]
use crate::outlines::Outlines;
#[cfg(any(test, feature = "testkit"))]
use crate::recipes::Recipe;
use anyhow::{bail, Context, Result};
use det::Det;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(any(test, feature = "testkit"))]
use std::path::Path;

/// A point test reads its cell's edges from the cell's list up to this many, else from the edge tree
/// (`Shape::inside`, `near_edge`): on a long coast a cell lists thousands, of which the tree reads
/// the few near the point (task #1457: the coverage's answers to rail's points and rail-feeds'
/// countries were minutes of the first plan after each start). Either reads the same edges' answers.
const TREE_PAST: usize = 64;

/// Metres per E7 unit of latitude (and of longitude at the equator).
const M_PER_E7: f64 = roadcore::geo::M_PER_DEG * 1e-7;

/// One outline of the coverage, indexed for point tests.
#[derive(Clone)]
pub struct Shape {
    /// The region and outline entry it came from ("borders: osm:1877178").
    pub source: String,
    /// Shared by its clones, as `grid` and `memo` are: a region's coverage holds the whole
    /// coverage's shapes, so the outlines (GBs for the world's) aren't held twice (#619).
    pub rings: std::sync::Arc<Rings>,
    pub buffer_m: f64,
    /// Bounding box grown by the buffer (E7).
    pub bbox: [i32; 4],
    /// The ISO 3166-1 code of the country or territory it's of ("" when unknown: an outline that
    /// isn't the pass's), as `Outlines::country_code` has it: what the 3D buildings' fill fits by.
    pub country: String,
    /// The water of a region of land and water (#468): held like any shape (`contains`, `touches`,
    /// `shape_at`, `fingerprint`: a bridge, a pier, a ferry's ways at sea stay the region's), but
    /// no target (`Coverage::meets_rect`, `meets_box`): only the depth's (`meets_rect_depth`).
    pub water: bool,
    grid: std::sync::Arc<Grid>,
    /// Its edges by place (`EdgeTree`): what `edges_meeting` reads.
    tree: std::sync::Arc<EdgeTree>,
    /// Its rings' digest (`Shape::rings_digest`), worked out once.
    rings_digest: std::sync::Arc<std::sync::OnceLock<String>>,
    /// Its rings' digest with where each ring ends (`Shape::rings_print`), worked out once.
    rings_print: std::sync::Arc<std::sync::OnceLock<[u8; 32]>>,
    /// What's been worked out of it (`Memo`), shared by its clones (a region's coverage holds the
    /// whole coverage's shapes): its geometry is fixed once made.
    memo: std::sync::Arc<std::sync::Mutex<Memo>>,
}

/// A shape's answers kept, each a function of its geometry (fixed once made) and the question: its
/// fingerprints by box (`Shape::fingerprint`), and whether a way's points (`Shape::touches_way`, by
/// the points' digest) meet it. The plan asks the same of every unit on every loop (the coverage
/// kept between loops while its recipes and outlines don't change): worked out once, a plan took
/// seconds rather than minutes (2026-10-15). What every shape's memo holds together is capped
/// (`MEMO_CAP`): past it, every memo starts again (`Budget`).
struct Memo {
    fingerprints: std::collections::HashMap<[i32; 4], Option<String>>,
    ways: std::collections::HashMap<[u8; 32], bool>,
    /// The budget it counts toward (`MEMOS`), the generation its answers are of, and the bytes they
    /// count.
    budget: &'static Budget,
    gen: u64,
    bytes: usize,
}

impl Default for Memo {
    fn default() -> Memo {
        Memo {
            fingerprints: Default::default(),
            ways: Default::default(),
            budget: &MEMOS,
            gen: MEMOS.gen.load(std::sync::atomic::Ordering::SeqCst),
            bytes: 0,
        }
    }
}

/// The bytes all shapes' memos hold at most, together: past it, every memo is emptied (each as it
/// next answers). Measured on the build's coverage (2026-10-15: 122 shapes, a plan, the checklist
/// and the regions' progress, worked out twice): 13 MB (`memo_bytes`, the bench in
/// pipeline::agent::build's tests); this leaves room for a coverage about five times as big before
/// the memos start again, and is little to a Mac.
pub const MEMO_CAP: usize = 64 << 20;

/// What memos hold together, against a cap: the bytes counted, and the generation (begun again
/// past the cap: every memo of an earlier one is stale).
struct Budget {
    cap: usize,
    bytes: std::sync::atomic::AtomicUsize,
    gen: std::sync::atomic::AtomicU64,
}

static MEMOS: Budget =
    Budget { cap: MEMO_CAP, bytes: std::sync::atomic::AtomicUsize::new(0), gen: std::sync::atomic::AtomicU64::new(0) };

/// The bytes the shapes' memos hold now (of the current generation), about.
pub fn memo_bytes() -> usize {
    MEMOS.bytes.load(std::sync::atomic::Ordering::Relaxed)
}

impl Memo {
    /// Ready for an answer of about `bytes`: emptied when of an earlier generation; counted, and past
    /// the cap a new generation begun (every memo emptied as it next answers, this one at once).
    fn take(&mut self, bytes: usize) {
        use std::sync::atomic::Ordering::SeqCst;
        let b = self.budget;
        if !self.current() {
            (self.fingerprints, self.ways, self.bytes, self.gen) =
                (Default::default(), Default::default(), 0, b.gen.load(SeqCst));
        }
        if b.bytes.fetch_add(bytes, SeqCst) + bytes > b.cap {
            b.gen.fetch_add(1, SeqCst);
            b.bytes.store(0, SeqCst);
            (self.fingerprints, self.ways, self.bytes, self.gen) =
                (Default::default(), Default::default(), 0, b.gen.load(SeqCst));
            b.bytes.fetch_add(bytes, SeqCst);
        }
        self.bytes += bytes;
    }

    /// Whether its answers are of the current generation (an earlier one's are stale: none).
    fn current(&self) -> bool {
        self.gen == self.budget.gen.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for Memo {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::SeqCst;
        if self.current() {
            let b = &self.budget.bytes;
            b.fetch_sub(self.bytes.min(b.load(SeqCst)), SeqCst);
        }
    }
}

/// An array a shape holds (its rings', grid's and edge tree's): its own, as `Shape::new` makes it,
/// or a view of the coverage's file mapped (`from_kept`, task #1109: the file cache's pages, not the
/// process's memory; the world's coverage was 1.74 GB of the lead's footprint read into its own).
/// Either way the same values, so every answer read from it is the same.
struct Slab<T: bytemuck::Pod> {
    /// Its first value and how many (`Deref`): of `own`'s heap block, or of the mapped file.
    ptr: std::ptr::NonNull<T>,
    len: usize,
    own: Owner<T>,
}

/// What keeps a `Slab`'s values where they are.
enum Owner<T> {
    Own(Vec<T>),
    Mapped(std::sync::Arc<store::cachefile::Mapped>),
}

// SAFETY: a Slab's values are plain data (Pod), never written once made, and what it points into
// (its own Vec, or a mapping held by the Arc) lives as long as it does: shared across threads as a
// `Vec<T>` or `&[T]` would be.
unsafe impl<T: bytemuck::Pod> Send for Slab<T> {}
unsafe impl<T: bytemuck::Pod> Sync for Slab<T> {}

impl<T: bytemuck::Pod> Slab<T> {
    /// `len` values at byte `at` of `map`; None when they aren't all in it or aren't aligned for `T`.
    fn mapped(map: &std::sync::Arc<store::cachefile::Mapped>, at: usize, len: usize) -> Option<Slab<T>> {
        let b = map.bytes().get(at..at.checked_add(len.checked_mul(std::mem::size_of::<T>())?)?)?;
        let v: &[T] = bytemuck::try_cast_slice(b).ok()?;
        Some(Slab { ptr: std::ptr::NonNull::from(v).cast(), len, own: Owner::Mapped(map.clone()) })
    }

    /// The bytes it holds of the process's own memory (none when mapped).
    #[cfg(test)]
    fn own_bytes(&self) -> u64 {
        match &self.own {
            Owner::Own(v) => (v.capacity() * std::mem::size_of::<T>()) as u64,
            Owner::Mapped(_) => 0,
        }
    }

    /// Its values changed by `f` (its own, not mapped): a test's broken shape.
    #[cfg(test)]
    fn edit(&mut self, f: impl FnOnce(&mut Vec<T>)) {
        let Owner::Own(v) = &mut self.own else { panic!("a mapped slab is read only") };
        f(v);
        (self.ptr, self.len) = (std::ptr::NonNull::from(v.as_slice()).cast(), v.len());
    }
}

impl<T: bytemuck::Pod> From<Vec<T>> for Slab<T> {
    fn from(v: Vec<T>) -> Slab<T> {
        // (A Vec's heap block stays where it is when the Vec moves; an empty one's pointer is
        // dangling but aligned, right for no values.)
        let (ptr, len) = (std::ptr::NonNull::from(v.as_slice()).cast(), v.len());
        Slab { ptr, len, own: Owner::Own(v) }
    }
}

impl<T: bytemuck::Pod> std::ops::Deref for Slab<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        // SAFETY: `ptr` points at `len` values of `own` (`From<Vec>`) or of the mapping it holds
        // (`mapped`, checked in bounds and aligned), neither changed nor freed while it lives.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl<T: bytemuck::Pod> Clone for Slab<T> {
    fn clone(&self) -> Slab<T> {
        match &self.own {
            Owner::Own(v) => Slab::from(v.clone()),
            Owner::Mapped(m) => Slab { ptr: self.ptr, len: self.len, own: Owner::Mapped(m.clone()) },
        }
    }
}

impl<T: bytemuck::Pod> Default for Slab<T> {
    fn default() -> Slab<T> {
        Slab::from(Vec::new())
    }
}

impl<T: bytemuck::Pod + PartialEq> PartialEq for Slab<T> {
    fn eq(&self, o: &Slab<T>) -> bool {
        **self == **o
    }
}

impl<T: bytemuck::Pod + std::fmt::Debug> std::fmt::Debug for Slab<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

/// A shape's rings, flat (task #935: a Vec a ring was 2 M heap blocks for the world's outlines):
/// every ring's points one after another, each ring closed (its first point again after its last),
/// ring `r` at `points[starts[r]..starts[r + 1]]`, its closing point the last of those (a ring of no
/// points holds none). An edge is a point and the next (`Rings::edge`), named by where the first is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rings {
    points: Slab<[i32; 2]>,
    starts: Slab<u32>,
}

impl Rings {
    pub fn new(rings: &[Vec<[i32; 2]>]) -> Rings {
        let mut points = Vec::with_capacity(rings.iter().map(|r| r.len() + usize::from(!r.is_empty())).sum());
        let mut starts = Vec::with_capacity(rings.len() + 1);
        starts.push(0);
        for r in rings {
            points.extend_from_slice(r);
            points.extend(r.first().copied());
            starts.push(u32::try_from(points.len()).expect("a shape of over 4 billion points"));
        }
        Rings { points: points.into(), starts: starts.into() }
    }

    /// How many rings.
    pub fn len(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Ring `r`'s points (not closed again).
    pub fn ring(&self, r: usize) -> &[[i32; 2]] {
        let e = self.edges(r);
        &self.points[e.start as usize..e.end as usize]
    }

    /// The rings' points, ring after ring.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &[[i32; 2]]> + DoubleEndedIterator + Clone + '_ {
        (0..self.len()).map(|r| self.ring(r))
    }

    /// The rings as a Vec a ring.
    pub fn to_vec(&self) -> Vec<Vec<[i32; 2]>> {
        self.iter().map(<[_]>::to_vec).collect()
    }

    /// Ring `r`'s edges (`edge`), in order along it.
    fn edges(&self, r: usize) -> std::ops::Range<u32> {
        let (s, e) = (self.starts[r], self.starts[r + 1]);
        s..e.saturating_sub(1).max(s)
    }

    /// Edge `g`: its point and the next along its ring.
    fn edge(&self, g: u32) -> ([i32; 2], [i32; 2]) {
        (self.points[g as usize], self.points[g as usize + 1])
    }
}

/// A bit a cell: whether cell `c`'s is set.
fn bit(bits: &[u64], c: usize) -> bool {
    bits[c / 64] >> (c % 64) & 1 == 1
}

#[derive(Clone, PartialEq)]
struct Grid {
    x0: f64,
    y0: f64,
    /// Cell size (E7 units).
    cw: f64,
    ch: f64,
    nx: usize,
    ny: usize,
    /// A bit a cell (`bit`): the centre inside?
    centre: Slab<u64>,
    /// A bit a cell: whether any edge crosses it or passes within the buffer of it (a listed cell);
    /// `rank[w]`, the listed cells before word `w`.
    listed: Slab<u64>,
    rank: Slab<u32>,
    /// The edges (`Rings::edge`) crossing each listed cell or within the buffer of it, the listed
    /// cells' lists one after another in cell order, the `k`th listed cell's at
    /// `edges[starts[k]..starts[k + 1]]` (`Grid::edges`). (Starts of listed cells alone, task #935:
    /// one a cell was 1 GB of the world's coverage, 96% of its cells listing nothing.)
    starts: Slab<u32>,
    edges: Slab<u32>,
}

impl Shape {
    pub fn new(source: String, rings: Vec<Vec<[i32; 2]>>, buffer_m: f64) -> Shape {
        let rings = Rings::new(&rings);
        let mut bb = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for p in rings.points.iter() {
            bb = [bb[0].min(p[0]), bb[1].min(p[1]), bb[2].max(p[0]), bb[3].max(p[1])];
        }
        // The buffer in E7 units: latitude at the box's widest point.
        let lat = (bb[1].unsigned_abs().max(bb[3].unsigned_abs()) as f64 * 1e-7).min(85.0);
        let bx = (buffer_m / (M_PER_E7 * lat.to_radians().dcos())).ceil() as i32;
        let by = (buffer_m / M_PER_E7).ceil() as i32;
        let bbox =
            [bb[0].saturating_sub(bx), bb[1].saturating_sub(by), bb[2].saturating_add(bx), bb[3].saturating_add(by)];
        let grid = Grid::build(&rings, bbox, bx.max(by) as f64);
        let tree = EdgeTree::build(&rings);
        Shape {
            source,
            rings: std::sync::Arc::new(rings),
            buffer_m,
            bbox,
            country: String::new(),
            water: false,
            grid: std::sync::Arc::new(grid),
            tree: std::sync::Arc::new(tree),
            rings_digest: Default::default(),
            rings_print: Default::default(),
            memo: Default::default(),
        }
    }

    /// A digest of its rings (`store::naming::hash16` of their points, ring after ring), worked out
    /// once: `Coverage::version`'s part of it (`rings_print`), every loop (task #894: hashing every
    /// point of the world's outlines each time was seconds).
    pub fn rings_digest(&self) -> &str {
        self.rings_digest.get_or_init(|| {
            let mut h = blake3::Hasher::new();
            for r in self.rings.iter() {
                h.update(bytemuck::cast_slice(r));
            }
            store::naming::hex16(&h.finalize())
        })
    }

    /// Its rings' digest (`rings_digest`) and where each ring ends (the digest is of the points
    /// alone, ring after ring), worked out once: `Coverage::version`'s part of it, which every
    /// `Coverage::kept` asks (task #898: hashing every ring's length each time was most of the
    /// checklist's deep targets).
    fn rings_print(&self) -> &[u8; 32] {
        self.rings_print.get_or_init(|| {
            let mut h = blake3::Hasher::new();
            h.update(self.rings_digest().as_bytes());
            h.update(&(self.rings.len() as u64).to_le_bytes());
            for r in self.rings.iter() {
                h.update(&(r.len() as u64).to_le_bytes());
            }
            *h.finalize().as_bytes()
        })
    }

    /// What a shape read from the coverage's file holds of its process's own memory (`from_kept`):
    /// its source and country, the structs holding its arrays (the arrays themselves mapped) with
    /// their shared counts, and its rings' digest once worked out; its memo is the memos' cap's.
    fn held_bytes(&self) -> u64 {
        use std::mem::size_of;
        (size_of::<Shape>()
            + size_of::<Rings>()
            + size_of::<Grid>()
            + size_of::<EdgeTree>()
            + self.tree.levels.len() * size_of::<Slab<[i32; 4]>>()
            + size_of::<std::sync::OnceLock<String>>()
            + 16
            + size_of::<std::sync::OnceLock<[u8; 32]>>()
            + size_of::<std::sync::Mutex<Memo>>()
            // (An Arc's two counts, each of the shape's six.)
            + 6 * 16
            + self.source.len()
            + self.country.len()) as u64
    }

    /// The grid cell of `p`, which must be inside the box.
    fn cell(&self, p: [i32; 2]) -> usize {
        let g = &self.grid;
        let cx = (((p[0] as f64 - g.x0) / g.cw) as usize).min(g.nx - 1);
        let cy = (((p[1] as f64 - g.y0) / g.ch) as usize).min(g.ny - 1);
        cy * g.nx + cx
    }

    /// Whether `p` (E7) is inside the rings (even–odd), the buffer aside: its cell's centre's state,
    /// flipped by each edge crossing the segment from the centre to `p`. Those edges are read from
    /// the cell's list when it's short, else from the edge tree, only where its boxes meet the
    /// segment's box (`TREE_PAST`): the same edges cross either way.
    pub fn inside(&self, p: [i32; 2]) -> bool {
        if p[0] < self.bbox[0] || p[0] > self.bbox[2] || p[1] < self.bbox[1] || p[1] > self.bbox[3] {
            return false;
        }
        let g = &self.grid;
        let c = self.cell(p);
        let centre = g.centre_of(c);
        let pp = [p[0] as i64, p[1] as i64];
        let mut ins = bit(&g.centre, c);
        let mut flip = |e: u32| {
            let (a, b) = self.rings.edge(e);
            if segments_cross(centre, pp, [a[0] as i64, a[1] as i64], [b[0] as i64, b[1] as i64]) {
                ins = !ins;
            }
        };
        let listed = g.edges(c);
        if listed.len() <= TREE_PAST {
            listed.iter().for_each(|&e| flip(e));
        } else {
            let rg = [centre[0].min(pp[0]), centre[1].min(pp[1]), centre[0].max(pp[0]), centre[1].max(pp[1])];
            self.tree.runs_meeting(rg, &mut |first, n| {
                for e in first..first + n {
                    let (a, b) = self.rings.edge(e);
                    if (a[0].max(b[0]) as i64) >= rg[0]
                        && (a[0].min(b[0]) as i64) <= rg[2]
                        && (a[1].max(b[1]) as i64) >= rg[1]
                        && (a[1].min(b[1]) as i64) <= rg[3]
                    {
                        flip(e);
                    }
                }
                false
            });
        }
        ins
    }

    /// Whether `p` (E7) is inside, or within the buffer of the boundary.
    pub fn contains(&self, p: [i32; 2]) -> bool {
        self.inside(p) || self.near_edge(p)
    }

    /// Whether any of a way's points (`points`, lying in the box `b`, w, s, e, n E7) is in the shape
    /// (`contains`), the points known by their digest `key` (the same points, the same digest): kept
    /// (`Memo`).
    pub fn touches_way<I: Iterator<Item = [i32; 2]>>(
        &self,
        key: &[u8; 32],
        b: [i32; 4],
        points: impl FnOnce() -> I,
    ) -> bool {
        if b[0] > self.bbox[2] || b[2] < self.bbox[0] || b[1] > self.bbox[3] || b[3] < self.bbox[1] {
            return false;
        }
        {
            let m = self.memo.lock().unwrap();
            if let Some(&t) = m.ways.get(key).filter(|_| m.current()) {
                return t;
            }
        }
        let t = points().any(|p| self.contains(p));
        let mut m = self.memo.lock().unwrap();
        m.take(32 + 1 + 16);
        m.ways.insert(*key, t);
        t
    }

    /// Whether `p` (E7) is within the buffer of the boundary.
    fn near_edge(&self, p: [i32; 2]) -> bool {
        if self.buffer_m <= 0.0
            || p[0] < self.bbox[0]
            || p[0] > self.bbox[2]
            || p[1] < self.bbox[1]
            || p[1] > self.bbox[3]
        {
            return false;
        }
        let (g, c) = (&self.grid, self.cell(p));
        let kx = M_PER_E7 * (p[1] as f64 * 1e-7).to_radians().dcos();
        let lim = self.buffer_m * self.buffer_m;
        let near = |e: u32| {
            let (a, b) = self.rings.edge(e);
            dist2_m(p, a, b, kx) <= lim
        };
        let listed = g.edges(c);
        if listed.len() <= TREE_PAST {
            return listed.iter().any(|&e| near(e));
        }
        // (An edge within the buffer has a point within the buffer along each axis: in the box of
        // `p` grown by it, at `p`'s latitude, a unit over for rounding.)
        let (bx, by) = ((self.buffer_m / kx).ceil() as i64 + 1, (self.buffer_m / M_PER_E7).ceil() as i64 + 1);
        let rg = [p[0] as i64 - bx, p[1] as i64 - by, p[0] as i64 + bx, p[1] as i64 + by];
        self.tree.runs_meeting(rg, &mut |first, n| (first..first + n).any(near))
    }

    /// Whether the box w, s, e, n (E7, edges included) meets the shape or its buffer (the buffer
    /// as a box around the box: up to √2 × the buffer at its corners). Exact otherwise: an edge
    /// meeting the box, else the box wholly inside or wholly outside, which one point tells.
    pub fn meets_rect(&self, r: [i32; 4]) -> bool {
        if r[0] > self.bbox[2] || r[2] < self.bbox[0] || r[1] > self.bbox[3] || r[3] < self.bbox[1] {
            return false;
        }
        if self.edges_meeting(self.grown(r), &mut |_, _, _| true) {
            return true;
        }
        // No edge meets it: the box is all inside or all outside.
        self.contains([((r[0] as i64 + r[2] as i64) / 2) as i32, ((r[1] as i64 + r[3] as i64) / 2) as i32])
    }

    /// Whether the box w, s, e, n (E7, edges included) meets the rings themselves (the buffer
    /// aside): an edge meets it, else its centre is inside.
    pub fn meets_rect_inside(&self, r: [i32; 4]) -> bool {
        if r[0] > self.bbox[2] || r[2] < self.bbox[0] || r[1] > self.bbox[3] || r[3] < self.bbox[1] {
            return false;
        }
        self.edges_meeting([r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64], &mut |_, _, _| true)
            || self.inside([((r[0] as i64 + r[2] as i64) / 2) as i32, ((r[1] as i64 + r[3] as i64) / 2) as i32])
    }

    /// Whether the points of the box w, s, e, n (E7, edges included) are inside the rings (the
    /// buffer aside, `inside`), when it's one answer for them all: no edge meets the box. None
    /// when one does.
    pub fn inside_box(&self, r: [i32; 4]) -> Option<bool> {
        if r[0] > self.bbox[2] || r[2] < self.bbox[0] || r[1] > self.bbox[3] || r[3] < self.bbox[1] {
            return Some(false);
        }
        let rg = [r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64];
        (!self.edges_meeting(rg, &mut |_, _, _| true)).then(|| self.inside([r[0], r[1]]))
    }

    /// Whether the points of the box w, s, e, n (E7, edges included) are in the shape
    /// (`contains`), when it's one answer for them all: no edge comes within the buffer of the box
    /// (the box grown by it, `grown`), so none of its points is near one and all are inside or
    /// all outside. None when one does.
    pub fn contains_box(&self, r: [i32; 4]) -> Option<bool> {
        if r[0] > self.bbox[2] || r[2] < self.bbox[0] || r[1] > self.bbox[3] || r[3] < self.bbox[1] {
            return Some(false);
        }
        (!self.edges_meeting(self.grown(r), &mut |_, _, _| true)).then(|| self.inside([r[0], r[1]]))
    }

    /// Whether every point of the box w, s, e, n (E7) is inside the rings (the buffer aside): no
    /// edge comes within the buffer of it, and its centre is inside.
    pub fn covers_rect(&self, r: [i32; 4]) -> bool {
        if r[0] < self.bbox[0] || r[2] > self.bbox[2] || r[1] < self.bbox[1] || r[3] > self.bbox[3] {
            return false;
        }
        !self.edges_meeting(self.grown(r), &mut |_, _, _| true)
            && self.inside([((r[0] as i64 + r[2] as i64) / 2) as i32, ((r[1] as i64 + r[3] as i64) / 2) as i32])
    }

    /// The box w, s, e, n (E7) grown by the buffer, at its latitude furthest from the equator.
    fn grown(&self, r: [i32; 4]) -> [i64; 4] {
        let lat = (r[1].unsigned_abs().max(r[3].unsigned_abs()) as f64 * 1e-7).min(85.0);
        let (bx, by) = if self.buffer_m > 0.0 {
            (
                (self.buffer_m / (M_PER_E7 * lat.to_radians().dcos())).ceil() as i64,
                (self.buffer_m / M_PER_E7).ceil() as i64,
            )
        } else {
            (0, 0)
        };
        [r[0] as i64 - bx, r[1] as i64 - by, r[2] as i64 + bx, r[3] as i64 + by]
    }

    /// The ring edges meeting the box `rg` (w, s, e, n, E7, edges included), sorted, each once per
    /// place in the rings (`edges_meeting`) as its lesser end then its other (direction doesn't
    /// matter to which points are inside); an edge the rings hold twice stays twice, since under
    /// even–odd the two cancel.
    ///
    /// Added to `edges`, unsorted: a caller asking of many boxes keeps one list for them all
    /// (`with_edges`), never a new one grown for each (task #1335: the first plan's fingerprints of
    /// the slope tiles asked the allocator for 13 GB of such lists, in every block size).
    pub fn edges_in(&self, rg: [i64; 4], edges: &mut Vec<[i32; 4]>) {
        self.edges_meeting(rg, &mut |_, a, b| {
            edges.push(if (a[0], a[1]) <= (b[0], b[1]) { [a[0], a[1], b[0], b[1]] } else { [b[0], b[1], a[0], a[1]] });
            false
        });
    }

    /// Calls `f` with each ring edge meeting the box `rg`, with its place (`Rings::edge`), once each
    /// (by the edge tree, `EdgeTree`), until it returns true; whether one did.
    fn edges_meeting(&self, rg: [i64; 4], f: &mut dyn FnMut(u32, [i32; 2], [i32; 2]) -> bool) -> bool {
        self.tree.meeting(&self.rings, rg, f)
    }

    /// The shape as it is inside the box w, s, e, n (E7): whether a reference point of the box (its
    /// south-west corner, or the first point up its diagonal on no edge) is inside the rings, and
    /// every ring edge meeting the box grown by the buffer, each as often as the rings hold it. That
    /// decides which points of the box the shape contains: a point's inside-ness is the reference
    /// point's, flipped by the edges crossing the line between them (inside the box), and its buffer
    /// reads the edges within the buffer of it. None when the shape has nothing in the box.
    fn fingerprint(&self, r: [i32; 4]) -> Option<String> {
        // (A box its box misses has none: told at once, not kept. Every shape was asked of every
        // z6 tile near the coverage, most far from it, each answer kept: the memos' cap was
        // reached and begun again every loop, task #894.)
        if !self.grown_meets_box(r) {
            return None;
        }
        {
            let m = self.memo.lock().unwrap();
            if let Some(f) = m.fingerprints.get(&r).filter(|_| m.current()) {
                return f.clone();
            }
        }
        let f = self.fingerprint_made(r);
        let mut m = self.memo.lock().unwrap();
        m.take(16 + 24 + f.as_ref().map_or(0, String::capacity) + 16);
        m.fingerprints.insert(r, f.clone());
        f
    }

    /// Whether the box w, s, e, n (E7) grown by the buffer meets its box.
    fn grown_meets_box(&self, r: [i32; 4]) -> bool {
        let rg = self.grown(r);
        !(rg[0] > self.bbox[2] as i64
            || rg[2] < self.bbox[0] as i64
            || rg[1] > self.bbox[3] as i64
            || rg[3] < self.bbox[1] as i64)
    }

    /// `fingerprint`, worked out (for a box `grown_meets_box`).
    fn fingerprint_made(&self, r: [i32; 4]) -> Option<String> {
        with_edges(|edges| {
            self.edges_in(self.grown(r), edges);
            edges.sort_unstable();
            self.fingerprint_of_edges(r, edges)
        })
    }

    /// `fingerprint_made` of the box w, s, e, n (E7) from `edges`, those meeting its grown box,
    /// sorted.
    fn fingerprint_of_edges(&self, r: [i32; 4], edges: &[[i32; 4]]) -> Option<String> {
        // A reference point on no edge, so its inside-ness doesn't depend on how the grid's cells
        // fall (on an edge, either answer would be right, and the cell decides).
        let on_edge = |p: [i32; 2]| {
            edges.iter().any(|e| {
                let (a, b, p) = ([e[0] as i64, e[1] as i64], [e[2] as i64, e[3] as i64], [p[0] as i64, p[1] as i64]);
                (b[0] - a[0]) as i128 * (p[1] - a[1]) as i128 == (b[1] - a[1]) as i128 * (p[0] - a[0]) as i128
                    && p[0] >= a[0].min(b[0])
                    && p[0] <= a[0].max(b[0])
                    && p[1] >= a[1].min(b[1])
                    && p[1] <= a[1].max(b[1])
            })
        };
        let mut reference = [r[0], r[1]];
        while on_edge(reference) && reference[0] < r[2] && reference[1] < r[3] {
            reference = [reference[0] + 1, reference[1] + 1];
        }
        let inside = self.inside(reference);
        if edges.is_empty() && !inside {
            return None;
        }
        Some(format!("{}:{}:{}", self.buffer_m, inside as u8, store::naming::hash16(bytemuck::cast_slice(edges))))
    }
}

/// `f` given this thread's list for edges (`Shape::edges_in`), empty, and the list kept for the
/// thread's next call, with room for the most edges a call held, `EDGES_KEPT` at most.
pub fn with_edges<T>(f: impl FnOnce(&mut Vec<[i32; 4]>) -> T) -> T {
    thread_local! {
        static EDGES: std::cell::RefCell<Vec<[i32; 4]>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    // (Taken out, not borrowed while `f` runs: `f` may call it again.)
    let mut v = EDGES.with(|e| std::mem::take(&mut *e.borrow_mut()));
    v.clear();
    let out = f(&mut v);
    v.clear();
    v.shrink_to(EDGES_KEPT);
    EDGES.with(|e| {
        let mut kept = e.borrow_mut();
        if v.capacity() > kept.capacity() {
            *kept = v;
        }
    });
    out
}

/// The most edges a thread's list keeps room for between calls (`with_edges`): 16 MB, kept for the
/// thread's life (up to that much a thread that asked for so many edges). A list larger is of the
/// allocator's large blocks, which go back to the system when freed.
const EDGES_KEPT: usize = 1 << 20;

/// Whether segment a–b meets the box w, s, e, n (edges included).
fn segment_meets_box(a: [i64; 2], b: [i64; 2], r: [i64; 4]) -> bool {
    let inside = |p: [i64; 2]| p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3];
    if inside(a) || inside(b) {
        return true;
    }
    if a[0].max(b[0]) < r[0] || a[0].min(b[0]) > r[2] || a[1].max(b[1]) < r[1] || a[1].min(b[1]) > r[3] {
        return false;
    }
    // Both ends outside, boxes overlapping: it meets the box when the box's corners aren't all on
    // one side of its line.
    let side = |p: [i64; 2]| {
        ((b[0] - a[0]) as i128 * (p[1] - a[1]) as i128 - (b[1] - a[1]) as i128 * (p[0] - a[0]) as i128).signum()
    };
    let s: Vec<i128> = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]].iter().map(|&p| side(p)).collect();
    !(s.iter().all(|&v| v > 0) || s.iter().all(|&v| v < 0))
}

/// Squared distance (m²) from `p` to the segment a–b, on a local projection (`kx`: metres per E7
/// unit of longitude here).
fn dist2_m(p: [i32; 2], a: [i32; 2], b: [i32; 2], kx: f64) -> f64 {
    let (px, py) = (p[0] as f64 * kx, p[1] as f64 * M_PER_E7);
    let (ax, ay) = (a[0] as f64 * kx, a[1] as f64 * M_PER_E7);
    let (bx, by) = (b[0] as f64 * kx, b[1] as f64 * M_PER_E7);
    let (dx, dy) = (bx - ax, by - ay);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 { 0.0 } else { (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0) };
    (px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)
}

/// Whether the segment p1–p2 (from a grid cell's centre to a point) crosses the edge q1–q2, for the
/// even–odd test. An end of the edge lying on the segment's line counts as being on its left, a
/// fixed side whatever the segment's direction: a ring passing through a vertex on the line is
/// counted once, and one touching it not at all. (A point exactly on an edge is on the boundary,
/// where either answer is right.)
fn segments_cross(p1: [i64; 2], p2: [i64; 2], q1: [i64; 2], q2: [i64; 2]) -> bool {
    let o = |a: [i64; 2], b: [i64; 2], c: [i64; 2]| {
        ((b[0] - a[0]) as i128 * (c[1] - a[1]) as i128 - (b[1] - a[1]) as i128 * (c[0] - a[0]) as i128).signum()
    };
    let side = |q: [i64; 2]| if o(p1, p2, q) < 0 { -1 } else { 1 };
    if side(q1) == side(q2) {
        return false;
    }
    let (d1, d2) = (o(q1, q2, p1), o(q1, q2, p2));
    d1 != 0 && d2 != 0 && d1 != d2
}

impl Grid {
    fn build(rings: &Rings, bbox: [i32; 4], buf_e7: f64) -> Grid {
        // About 1,024 cells along the longer side, never smaller than twice the buffer.
        let (w, h) = ((bbox[2] as f64 - bbox[0] as f64).max(1.0), (bbox[3] as f64 - bbox[1] as f64).max(1.0));
        let cell = (w.max(h) / 1024.0).max(2.0 * buf_e7).max(100.0);
        let (nx, ny) = (((w / cell).ceil() as usize).clamp(1, 4096), ((h / cell).ceil() as usize).clamp(1, 4096));
        let (cw, ch) = (w / nx as f64, h / ny as f64);
        let (x0, y0) = (bbox[0] as f64, bbox[1] as f64);
        let cells = nx * ny;
        let all_edges = || (0..rings.len()).flat_map(|r| rings.edges(r));
        // Every cell each edge's box (grown by the buffer) touches: a superset, fine for the
        // crossing test and needed for the buffer. Counted, then listed in place.
        let each = |f: &mut dyn FnMut(usize, u32)| {
            for e in all_edges() {
                let (a, b) = rings.edge(e);
                if a == b {
                    continue;
                }
                let cx0 = ((((a[0].min(b[0]) as f64 - buf_e7) - x0) / cw).floor().max(0.0) as usize).min(nx - 1);
                let cx1 = ((((a[0].max(b[0]) as f64 + buf_e7) - x0) / cw).floor().max(0.0) as usize).min(nx - 1);
                let cy0 = ((((a[1].min(b[1]) as f64 - buf_e7) - y0) / ch).floor().max(0.0) as usize).min(ny - 1);
                let cy1 = ((((a[1].max(b[1]) as f64 + buf_e7) - y0) / ch).floor().max(0.0) as usize).min(ny - 1);
                for cy in cy0..=cy1 {
                    for cx in cx0..=cx1 {
                        f(cy * nx + cx, e);
                    }
                }
            }
        };
        // (A start a cell while it's made, the listed cells' kept.)
        let mut at: Vec<u32> = vec![0; cells + 1];
        each(&mut |c, _| at[c + 1] += 1);
        for c in 0..cells {
            // (Past u32's 4 billion entries the starts would wrap: refused, not read wrong.)
            at[c + 1] = at[c + 1].checked_add(at[c]).expect("a shape's grid over 4 billion edge entries");
        }
        let mut listed = vec![0u64; cells.div_ceil(64)];
        let mut starts = Vec::new();
        for c in 0..cells {
            if at[c + 1] > at[c] {
                listed[c / 64] |= 1 << (c % 64);
                starts.push(at[c]);
            }
        }
        starts.push(at[cells]);
        let mut edges: Vec<u32> = vec![0; at[cells] as usize];
        each(&mut |c, e| {
            edges[at[c] as usize] = e;
            at[c] += 1;
        });
        drop(at);
        let rank = rank_of(&listed).into();
        let mut g = Grid {
            x0,
            y0,
            cw,
            ch,
            nx,
            ny,
            centre: Vec::new().into(),
            listed: listed.into(),
            rank,
            starts: starts.into(),
            edges: edges.into(),
        };
        g.centre = g.centres_inside(rings).into();
        g
    }

    /// Each cell's bit (`centre`): whether its centre (`centre_of`, the point `Shape::inside` starts
    /// from) is inside `rings`, by the crossings of its row's centre line left of it, counted
    /// exactly (task #1462: counted at the unrounded centre, an edge passing between the two
    /// inverted every answer in the cell).
    fn centres_inside(&self, rings: &Rings) -> Vec<u64> {
        let (nx, ny) = (self.nx, self.ny);
        let mut centre = vec![0u64; (nx * ny).div_ceil(64)];
        let mut xs: Vec<i64> = Vec::new();
        for cy in 0..ny {
            let y = self.centre_of(cy * nx)[1];
            xs.clear();
            for e in (0..rings.len()).flat_map(|r| rings.edges(r)) {
                let (a, b) = rings.edge(e);
                let (ay, by) = (a[1] as i64, b[1] as i64);
                if (ay > y) != (by > y) {
                    // The crossing's x, floored: left of an integer x exactly when its floor is.
                    let (mut num, mut den) =
                        ((y - ay) as i128 * (b[0] as i64 - a[0] as i64) as i128, (by - ay) as i128);
                    if den < 0 {
                        (num, den) = (-num, -den);
                    }
                    xs.push(a[0] as i64 + num.div_euclid(den) as i64);
                }
            }
            xs.sort_unstable();
            let mut k = 0;
            for cx in 0..nx {
                let x = self.centre_of(cy * nx + cx)[0];
                while k < xs.len() && xs[k] < x {
                    k += 1;
                }
                if k % 2 == 1 {
                    let c = cy * nx + cx;
                    centre[c / 64] |= 1 << (c % 64);
                }
            }
        }
        centre
    }

    /// Cell `c`'s centre, in whole E7 units: the point its bit (`centre`) says the state of.
    fn centre_of(&self, c: usize) -> [i64; 2] {
        let (cx, cy) = (c % self.nx, c / self.nx);
        [(self.x0 + (cx as f64 + 0.5) * self.cw) as i64, (self.y0 + (cy as f64 + 0.5) * self.ch) as i64]
    }

    /// Cell `c`'s edges.
    fn edges(&self, c: usize) -> &[u32] {
        let (word, b) = (self.listed[c / 64], c % 64);
        if word >> b & 1 == 0 {
            return &[];
        }
        let k = self.rank[c / 64] as usize + (word & ((1u64 << b) - 1)).count_ones() as usize;
        &self.edges[self.starts[k] as usize..self.starts[k + 1] as usize]
    }
}

/// Of a bit a cell, the bits set before each word.
fn rank_of(bits: &[u64]) -> Vec<u32> {
    let mut n = 0u32;
    bits.iter()
        .map(|w| {
            let before = n;
            n += w.count_ones();
            before
        })
        .collect()
}

/// A shape's edges by place, for the boxes they meet (`Shape::edges_meeting`: `meets_rect`,
/// `covers_rect`, `fingerprint`): runs of `EdgeTree::RUN` edges one after another along a ring, each
/// run's box, and above them boxes of `EdgeTree::FAN` boxes each, up to a few at the top; a box is
/// read down only where it meets the box asked. (The grid's cells were read edge by edge: a z9–12
/// tile on a long coast read cells of thousands of edges, minutes a loop on the world's coverage,
/// task #894.) Made from the rings when a shape is (`Shape::new`), kept in the coverage's file with
/// them (`write_kept`): about a byte an edge.
#[derive(Clone, PartialEq)]
struct EdgeTree {
    /// Each run, in the order of `levels[0]`: its first edge (`Rings::edge`) and how many (≤ RUN,
    /// along its ring).
    first: Slab<u32>,
    count: Slab<u8>,
    /// Boxes (w, s, e, n, E7): `levels[0]` the runs', `levels[k][i]` the box of
    /// `levels[k - 1][i * FAN..(i + 1) * FAN]`; the last level has FAN boxes at most.
    levels: Vec<Slab<[i32; 4]>>,
}

impl EdgeTree {
    const RUN: usize = 16;
    const FAN: usize = 8;

    fn build(rings: &Rings) -> EdgeTree {
        let mut runs: Vec<(u32, u8, [i32; 4])> = Vec::new();
        for r in 0..rings.len() {
            let e = rings.edges(r);
            for first in e.clone().step_by(Self::RUN) {
                let n = (Self::RUN as u32).min(e.end - first);
                let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
                // (Its edges' points, the last one's second too.)
                for p in &rings.points[first as usize..=(first + n) as usize] {
                    b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
                }
                runs.push((first, n as u8, b));
            }
        }
        // Near runs together (by their centres' Morton order), so the boxes above them are tight.
        let morton = |b: &[i32; 4]| {
            let c = |lo: i32, hi: i32| (((lo as i64 + hi as i64) / 2 + (1i64 << 31)) >> 16) as u64;
            let spread = |mut v: u64| {
                v &= 0xffff;
                v = (v | (v << 8)) & 0x00ff_00ff;
                v = (v | (v << 4)) & 0x0f0f_0f0f;
                v = (v | (v << 2)) & 0x3333_3333;
                (v | (v << 1)) & 0x5555_5555
            };
            spread(c(b[0], b[2])) | (spread(c(b[1], b[3])) << 1)
        };
        runs.sort_by_key(|&(first, _, b)| (morton(&b), first));
        let mut levels = vec![runs.iter().map(|&(_, _, b)| b).collect::<Vec<_>>()];
        while levels.last().unwrap().len() > Self::FAN {
            let up = levels
                .last()
                .unwrap()
                .chunks(Self::FAN)
                .map(|c| {
                    c.iter().fold([i32::MAX, i32::MAX, i32::MIN, i32::MIN], |a, b| {
                        [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
                    })
                })
                .collect();
            levels.push(up);
        }
        EdgeTree {
            first: runs.iter().map(|r| r.0).collect::<Vec<_>>().into(),
            count: runs.iter().map(|r| r.1).collect::<Vec<_>>().into(),
            levels: levels.into_iter().map(Slab::from).collect(),
        }
    }

    /// Whether it's one `meeting` reads safely over `rings` (a tree read from a file, `from_kept`):
    /// a run a box, its edges within one ring, each level a box a FAN of the one below, FAN at most
    /// at the top. `closing`: a bit a point, set on each ring's closing point (no edge's first).
    fn holds(&self, rings: &Rings, closing: &[u64]) -> bool {
        let Some(top) = self.levels.last() else { return false };
        top.len() <= Self::FAN
            && self.first.len() == self.count.len()
            && self.levels[0].len() == self.first.len()
            && self.levels.windows(2).all(|w| w[1].len() == w[0].len().div_ceil(Self::FAN) && w[0].len() > Self::FAN)
            && self.first.iter().zip(self.count.iter()).all(|(&f, &n)| {
                let (f, n) = (f as usize, n as usize);
                (1..=Self::RUN).contains(&n) && f + n < rings.points.len() && (f..f + n).all(|e| !bit(closing, e))
            })
    }

    /// `Shape::edges_meeting` of `rings` (the rings it was made from): each edge (not of a
    /// point twice) meeting `rg` once, until `f` returns true; whether it did.
    fn meeting(&self, rings: &Rings, rg: [i64; 4], f: &mut dyn FnMut(u32, [i32; 2], [i32; 2]) -> bool) -> bool {
        self.runs_meeting(rg, &mut |first, n| {
            (first..first + n).any(|e| {
                let (a, b) = rings.edge(e);
                a != b && segment_meets_box([a[0] as i64, a[1] as i64], [b[0] as i64, b[1] as i64], rg) && f(e, a, b)
            })
        })
    }

    /// Calls `f` with each run (its first edge and how many) whose box meets `rg`, in the tree's
    /// order, until it returns true; whether one did. Its stack on the stack, no allocation (a point
    /// test reads it: `Shape::inside`, `near_edge`): read depth first, it holds at most `FAN` boxes
    /// a level.
    fn runs_meeting(&self, rg: [i64; 4], f: &mut impl FnMut(u32, u32) -> bool) -> bool {
        let meets =
            |b: &[i32; 4]| b[0] as i64 <= rg[2] && b[2] as i64 >= rg[0] && b[1] as i64 <= rg[3] && b[3] as i64 >= rg[1];
        let top = self.levels.len() - 1;
        // (A u32 a run: under 4 billion runs, 11 levels; 16 kept room for.)
        let mut stack = [(0u8, 0u32); Self::FAN * 16];
        assert!(self.levels.len() <= 16, "an edge tree of {} levels", self.levels.len());
        let mut n = 0;
        for i in (0..self.levels[top].len()).rev() {
            stack[n] = (top as u8, i as u32);
            n += 1;
        }
        while n > 0 {
            n -= 1;
            let (k, i) = (stack[n].0 as usize, stack[n].1 as usize);
            if !meets(&self.levels[k][i]) {
                continue;
            }
            if k > 0 {
                let below = self.levels[k - 1].len();
                for j in (i * Self::FAN..((i + 1) * Self::FAN).min(below)).rev() {
                    stack[n] = ((k - 1) as u8, j as u32);
                    n += 1;
                }
                continue;
            }
            if f(self.first[i], self.count[i] as u32) {
                return true;
            }
        }
        false
    }
}

/// The coverage: every region's outlines.
#[derive(Clone, Default)]
pub struct Coverage {
    /// Every region's shapes, the water of regions of land and water among them (`Shape::water`).
    pub shapes: Vec<Shape>,
    /// The regions with no land (sea zones, the high seas: docs/inputs.md §6.1.3): only the depth's
    /// targets read them (`meets_rect_depth`); every other step's coverage is `shapes` alone.
    pub depth_only: Vec<Shape>,
}

/// What's been worked out of a whole coverage, by its version (`Coverage::version`): the answers
/// every loop asks of it again (the z6 tiles near it, which of them make hi tiles), which depend on
/// its shapes alone (task #894: worked out every loop from the full geometry, they were most of the
/// checklist's minutes). Kept for the last `KEPT_VERSIONS` versions (a region's coverage is one).
#[derive(Default)]
pub struct Kept {
    /// `coverage_tiles`.
    pub tiles: std::sync::OnceLock<BTreeMap<(u32, u32), Vec<(u32, u32)>>>,
    /// terrain::terrain_pack::makes_hi, by z6 tile.
    pub makes_hi: std::sync::Mutex<std::collections::HashMap<(u32, u32), bool>>,
}

/// The coverage versions `Kept` keeps answers of: the whole coverage, and each region's (the
/// regions' progress asks each its own) with room. A version's answers are at most the 4,096 z6
/// tiles twice (its tiles, 8 B each, and `makes_hi`, ~16 B an entry), under 100 KB; all 512 under
/// 50 MB, in practice far less (a region is near a few z6 tiles).
const KEPT_VERSIONS: usize = 512;

static KEPT: std::sync::Mutex<Vec<(String, std::sync::Arc<Kept>)>> = std::sync::Mutex::new(Vec::new());

impl Coverage {
    /// Its version: a digest of what decides the answers `Kept` keeps (each shape's rings, by
    /// `Shape::rings_print`: their digest and lengths, worked out once a shape; buffer and water, in
    /// each list), worked out without reading the rings' points.
    pub fn version(&self) -> String {
        let mut h = blake3::Hasher::new();
        for (k, list) in [&self.shapes, &self.depth_only].into_iter().enumerate() {
            h.update(&[k as u8]);
            h.update(&(list.len() as u64).to_le_bytes());
            for sh in list {
                h.update(sh.rings_print());
                h.update(&sh.buffer_m.to_bits().to_le_bytes());
                h.update(&[u8::from(sh.water)]);
            }
        }
        h.finalize().to_hex()[..32].to_string()
    }

    /// What the coverage holds, as cheaply as `version` (the rings by their fingerprints, kept a
    /// shape): its version and each shape's source and country, in each list. What a plan's keys
    /// read of it (build's `context_rest`, `KeyCtx::stamp`, `bld_tiles`), several times a plan:
    /// `digest` reads every ring's points (seconds on the lead's mapped coverage), task #1077.
    pub fn identity(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(self.version().as_bytes());
        for list in [&self.shapes, &self.depth_only] {
            h.update(&(list.len() as u64).to_le_bytes());
            for sh in list {
                for t in [&sh.source, &sh.country] {
                    h.update(&(t.len() as u64).to_le_bytes());
                    h.update(t.as_bytes());
                }
            }
        }
        h.finalize().to_hex()[..32].to_string()
    }

    /// What's been worked out of this coverage's version (`Kept`), the same for every coverage of it.
    pub fn kept(&self) -> std::sync::Arc<Kept> {
        let v = self.version();
        let mut all = KEPT.lock().unwrap();
        if let Some(i) = all.iter().position(|(k, _)| *k == v) {
            let e = all.remove(i);
            all.push(e);
        } else {
            if all.len() >= KEPT_VERSIONS {
                all.remove(0);
            }
            all.push((v, Default::default()));
        }
        all.last().unwrap().1.clone()
    }

    /// A digest of what the coverage holds (every shape's source, rings, buffer, country and
    /// water): part of a resumed run's identity (jobrt::resume_log::job_id), task #889.
    pub fn digest(&self) -> String {
        let mut h = blake3::Hasher::new();
        for (k, list) in [&self.shapes, &self.depth_only].into_iter().enumerate() {
            h.update(&[k as u8]);
            h.update(&(list.len() as u64).to_le_bytes());
            for sh in list {
                for t in [&sh.source, &sh.country] {
                    h.update(&(t.len() as u64).to_le_bytes());
                    h.update(t.as_bytes());
                }
                h.update(&sh.buffer_m.to_bits().to_le_bytes());
                h.update(&[u8::from(sh.water)]);
                h.update(&(sh.rings.len() as u64).to_le_bytes());
                for r in sh.rings.iter() {
                    h.update(&(r.len() as u64).to_le_bytes());
                    for p in r {
                        h.update(&p[0].to_le_bytes());
                        h.update(&p[1].to_le_bytes());
                    }
                }
            }
        }
        h.finalize().to_hex().to_string()
    }

    /// The memory a step's process takes to read this coverage (MB; `coverage_of` in scenic-build,
    /// through `inputs::inputs::regions::read::accepted_coverage`: its kept file, mapped), worked out
    /// from the coverage itself: each shape's own (`Shape::held_bytes`), what reading one shape
    /// holds in passing (`from_kept`: its closing points marked), and the memos' cap (`MEMO_CAP`).
    /// Its rings, grids and edge trees are the file's pages (`Slab`), the file cache's, not the
    /// process's (task #1109: they were 1.74 GB of the world's). A job's memory bound adds it to
    /// what its step holds besides (the agent's `guess` and `peak`, task #639).
    pub fn read_peak_mb(&self) -> u64 {
        let mut bytes = MEMO_CAP as u64;
        let mut passing = 0u64;
        for list in [&self.shapes, &self.depth_only] {
            for sh in list {
                passing = passing.max((sh.rings.points.len() as u64).div_ceil(64) * 8);
                bytes += sh.held_bytes();
            }
        }
        bytes += passing;
        bytes.div_ceil(1 << 20)
    }
}

/// The buffer around `osm:` outlines (coasts), metres.
pub const OSM_BUFFER_M: f64 = 1000.0;

/// Reads a `.poly` file (Osmosis polygon format): rings, with `!`-prefixed sections as holes.
pub fn read_poly(text: &str) -> Result<Vec<Vec<[i32; 2]>>> {
    let mut rings = Vec::new();
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.next().context("empty .poly")?; // its name
    while let Some(l) = lines.next() {
        if l == "END" {
            break;
        }
        let mut ring = Vec::new();
        for l in lines.by_ref() {
            if l == "END" {
                break;
            }
            let v: Vec<f64> = l
                .split_whitespace()
                .map(|x| x.parse())
                .collect::<Result<_, _>>()
                .with_context(|| format!("bad .poly line {l:?}"))?;
            if v.len() < 2 {
                bail!("bad .poly line {l:?}");
            }
            ring.push([(v[0] * 1e7).round() as i32, (v[1] * 1e7).round() as i32]);
        }
        if ring.len() >= 3 {
            rings.push(ring);
        }
    }
    Ok(rings)
}

/// A fixture's circle (`Coverage::fixture`, `inputs::regions::accept_fixture`): the 64 points the
/// old `place:` parts had, `km` round `lon`, `lat`.
pub fn fixture_circle(lon: f64, lat: f64, km: f64) -> Vec<[i32; 2]> {
    let dy = km * 1000.0 / roadcore::geo::M_PER_DEG;
    let dx = km * 1000.0 / (roadcore::geo::M_PER_DEG * lat.to_radians().dcos().max(0.01));
    (0..64)
        .map(|i| {
            let t = i as f64 / 64.0 * std::f64::consts::TAU;
            [
                ((lon + dx * t.dcos()) * 1e7).round() as i32,
                ((lat + dy * t.dsin()).clamp(-89.9, 89.9) * 1e7).round() as i32,
            ]
        })
        .collect()
}

/// The environment variable the agent names its jobs' cache folder in (`<home>/cache`), where
/// `inputs::inputs::regions::read::accepted_coverage` keeps the coverage it reads.
pub const CACHE_ENV: &str = "SCENIC_CACHE";

const KEPT_MAGIC: &[u8; 8] = b"RDCOV008";

/// The kept coverage's file name for the regions' accepted `version` (in the cache's `coverage/`
/// folder, `inputs::inputs::regions::read::accepted_coverage`): `<hash16>.<format>.cov`, by the
/// version, the answering code its grids and edge trees were built by (`ANSWERING`: `Shape::new`
/// is among its code, so a file of other code is never read for this code's answers, task #1595
/// review) and the file's format (`KEPT_MAGIC`), so apps of two formats on one Mac (an update's
/// agent and the jobs an older one left) each keep their own file rather than deleting the other's
/// as unreadable and, while that one's held, making theirs in memory for good.
pub fn kept_name(version: &str) -> String {
    kept_name_by(version, ANSWERING)
}

/// `kept_name` of a file built by answering code `answering`.
fn kept_name_by(version: &str, answering: &str) -> String {
    let format = String::from_utf8_lossy(KEPT_MAGIC).to_ascii_lowercase();
    format!("{}.{format}.cov", store::naming::hash16(format!("{version} {answering}").as_bytes()))
}

/// Whether file `name` of the kept coverage's folder is of a newer format than this app's: a kept
/// file (`kept_name`), its `.making` lock or temporary file, whose `.rdcov<n>.` says a format past
/// `KEPT_MAGIC`'s. A newer app's, never swept by this one (task #1150's review: after an update
/// that changes the format, a job the older app left running would otherwise take the newer app's
/// file whenever no job of its held it, and the next one made it again, ~1.7 GB unbooked).
pub fn kept_newer(name: &str) -> bool {
    let format = |n: &str| -> Option<u32> { n[n.find(".rdcov")? + 6..].split('.').next()?.parse().ok() };
    let mine = format(&kept_name("")).expect("KEPT_MAGIC is RDCOV<n>");
    format(name).is_some_and(|f| f > mine)
}

/// The coverage's shapes as kept (`inputs::inputs::regions::read::accepted_coverage`): their
/// source, country, buffer, whether water, rings (`Rings`), box, grid (`Grid`) and edge tree
/// (`EdgeTree`), as held (task #807: the grids made again from the rings were 14 s of CPU a job),
/// each array at a multiple of 8 bytes into the file, so it's read in place (`from_kept`, task
/// #1109). Written as a stream (`write_kept`), never whole in memory: the file is about as large as
/// the coverage itself.
#[cfg(any(test, feature = "testkit"))]
pub fn kept_bytes(c: &Coverage) -> Vec<u8> {
    let mut b = Vec::new();
    write_kept(c, &mut b).unwrap();
    b
}

/// `kept_bytes` written to `w`.
pub fn write_kept(c: &Coverage, w: &mut dyn std::io::Write) -> std::io::Result<()> {
    /// The writer, and the bytes written (where the next goes in the file).
    struct At<'a>(&'a mut dyn std::io::Write, usize);
    impl At<'_> {
        fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
            self.1 += b.len();
            self.0.write_all(b)
        }
        fn n(&mut self, v: usize) -> std::io::Result<()> {
            self.put(&(v as u64).to_le_bytes())
        }
        /// Zeros up to the next multiple of 8.
        fn pad(&mut self) -> std::io::Result<()> {
            self.put(&[0; 8][..self.1.next_multiple_of(8) - self.1])
        }
        /// An array's values, padded.
        fn vals<T: bytemuck::Pod>(&mut self, v: &[T]) -> std::io::Result<()> {
            self.put(bytemuck::cast_slice(v))?;
            self.pad()
        }
        /// An array's length, then its values.
        fn array<T: bytemuck::Pod>(&mut self, v: &[T]) -> std::io::Result<()> {
            self.n(v.len())?;
            self.vals(v)
        }
    }
    let mut w = At(w, 0);
    w.put(KEPT_MAGIC)?;
    for list in [&c.shapes, &c.depth_only] {
        w.n(list.len())?;
        for sh in list {
            for t in [&sh.source, &sh.country] {
                w.array(t.as_bytes())?;
            }
            w.put(&sh.buffer_m.to_le_bytes())?;
            w.n(sh.water as usize)?;
            w.array(&sh.rings.starts)?;
            w.array(&sh.rings.points)?;
            w.vals(&sh.bbox)?;
            let g = &sh.grid;
            for v in [g.x0, g.y0, g.cw, g.ch] {
                w.put(&v.to_le_bytes())?;
            }
            w.n(g.nx)?;
            w.n(g.ny)?;
            w.vals(&g.centre)?;
            w.vals(&g.listed)?;
            w.vals(&g.rank)?;
            w.array(&g.starts)?;
            w.array(&g.edges)?;
            let t = &sh.tree;
            w.array(&t.first)?;
            w.vals(&t.count)?;
            w.n(t.levels.len())?;
            for l in &t.levels {
                w.array(l)?;
            }
        }
    }
    Ok(())
}

/// The coverage kept in the file `map` (`write_kept`), read in place: every shape's arrays views of
/// the mapped file (`Slab`), the shapes as `Shape::new` made them; None when it doesn't read (cut
/// short, bytes past the end, another format, or what's read isn't a shape's: a ring not closed, a
/// grid's cells or an edge tree's runs naming edges not there).
pub fn from_kept(map: store::cachefile::Mapped) -> Option<Coverage> {
    /// Where the next value is read (`at`) in the file.
    struct Read<'a> {
        map: &'a std::sync::Arc<store::cachefile::Mapped>,
        at: usize,
    }
    impl Read<'_> {
        fn take(&mut self, n: usize) -> Option<&[u8]> {
            let b = self.map.bytes().get(self.at..self.at.checked_add(n)?)?;
            self.at += n;
            Some(b)
        }
        fn n(&mut self) -> Option<usize> {
            usize::try_from(u64::from_le_bytes(self.take(8)?.try_into().ok()?)).ok()
        }
        fn f(&mut self) -> Option<f64> {
            Some(f64::from_le_bytes(self.take(8)?.try_into().ok()?))
        }
        /// `len` values, past them the padding.
        fn vals<T: bytemuck::Pod>(&mut self, len: usize) -> Option<Slab<T>> {
            let s = Slab::mapped(self.map, self.at, len)?;
            self.at = self.at.checked_add(len * std::mem::size_of::<T>())?.next_multiple_of(8);
            Some(s)
        }
        /// An array: its length, then its values.
        fn array<T: bytemuck::Pod>(&mut self) -> Option<Slab<T>> {
            let len = self.n()?;
            self.vals(len)
        }
        fn text(&mut self) -> Option<String> {
            Some(std::str::from_utf8(&self.array::<u8>()?).ok()?.to_string())
        }
    }
    /// Whether bits past the first `cells` of `bits` (its last word's) are clear.
    fn clear_past(bits: &[u64], cells: usize) -> bool {
        cells % 64 == 0 || bits.last().is_none_or(|w| w >> (cells % 64) == 0)
    }
    let map = std::sync::Arc::new(map);
    let mut r = Read { map: &map, at: 0 };
    if r.take(8)? != KEPT_MAGIC {
        return None;
    }
    let mut lists = [Vec::new(), Vec::new()];
    for shapes in lists.iter_mut() {
        for _ in 0..r.n()? {
            let source = r.text()?;
            let country = r.text()?;
            let buffer_m = r.f()?;
            let water = r.n()? != 0;
            let starts = r.array::<u32>()?;
            let points = r.array::<[i32; 2]>()?;
            // Each ring closed (a ring of one point is two), from the first point to the last; the
            // closing points marked, as no edge's first.
            let mut closing = vec![0u64; points.len().div_ceil(64)];
            if starts.first() != Some(&0) || starts.last().map(|&e| e as usize) != Some(points.len()) {
                return None;
            }
            for w in starts.windows(2) {
                let (s, e) = (w[0] as usize, w[1] as usize);
                if e < s || e > points.len() || e - s == 1 || (e > s && points[e - 1] != points[s]) {
                    return None;
                }
                if e > s {
                    closing[(e - 1) / 64] |= 1 << ((e - 1) % 64);
                }
            }
            let rings = Rings { points, starts };
            let bbox: [i32; 4] = r.vals::<[i32; 4]>(1)?[0];
            let (x0, y0, cw, ch) = (r.f()?, r.f()?, r.f()?, r.f()?);
            let (nx, ny) = (r.n()?, r.n()?);
            let cells = nx.checked_mul(ny).filter(|&c| c > 0)?;
            let centre = r.vals::<u64>(cells.div_ceil(64))?;
            let listed = r.vals::<u64>(cells.div_ceil(64))?;
            let rank = r.vals::<u32>(cells.div_ceil(64))?;
            let starts = r.array::<u32>()?;
            let edges = r.array::<u32>()?;
            // (The rank read checked against the listed cells as it's worked out, no copy made.)
            let mut count = 0usize;
            for (&k, w) in rank.iter().zip(listed.iter()) {
                if k as usize != count {
                    return None;
                }
                count += w.count_ones() as usize;
            }
            if !clear_past(&centre, cells)
                || !clear_past(&listed, cells)
                || starts.len() != count + 1
                || starts.first() != Some(&0)
                || starts.last().map(|&e| e as usize) != Some(edges.len())
                || starts.windows(2).any(|w| w[0] >= w[1])
                || edges.iter().any(|&e| e as usize >= rings.points.len() || bit(&closing, e as usize))
            {
                return None;
            }
            let grid = Grid { x0, y0, cw, ch, nx, ny, centre, listed, rank, starts, edges };
            let first = r.array::<u32>()?;
            let count = r.vals::<u8>(first.len())?;
            let levels = (0..r.n()?).map(|_| r.array::<[i32; 4]>()).collect::<Option<Vec<_>>>()?;
            let tree = EdgeTree { first, count, levels };
            if !tree.holds(&rings, &closing) {
                return None;
            }
            shapes.push(Shape {
                source,
                tree: std::sync::Arc::new(tree),
                rings_digest: Default::default(),
                rings_print: Default::default(),
                rings: std::sync::Arc::new(rings),
                buffer_m,
                bbox,
                country,
                water,
                grid: std::sync::Arc::new(grid),
                memo: Default::default(),
            });
        }
    }
    let [shapes, depth_only] = lists;
    (r.at == map.bytes().len()).then_some(Coverage { shapes, depth_only })
}

impl Coverage {
    /// A coverage for the tests, from fixtures as regions name them (`<id>: <entry>`): `place:<lon>,
    /// <lat>,<km>`, a circle of the 64 points the old `place:` parts had, and `poly:<file>`, a
    /// `.poly` in `dir` (a square, mostly). Never the app's: its regions are the accepted version's
    /// (`inputs::inputs::regions::read::accepted_coverage`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn fixture(recipes: &[Recipe], _outlines: Option<&Outlines>, dir: &Path) -> Result<Coverage> {
        let mut shapes = Vec::new();
        for r in recipes {
            for entry in &r.outline {
                let rings = if let Some(v) = entry.strip_prefix("place:") {
                    let n: Vec<f64> = v
                        .split(',')
                        .map(|x| x.trim().parse::<f64>())
                        .collect::<Result<_, _>>()
                        .with_context(|| entry.clone())?;
                    vec![fixture_circle(n[0], n[1], n[2])]
                } else if let Some(f) = entry.strip_prefix("poly:") {
                    read_poly(&std::fs::read_to_string(dir.join(f)).with_context(|| f.to_string())?)?
                } else {
                    bail!("{}: {entry}: a fixture is place: or poly:", r.id)
                };
                shapes.push(Shape::new(format!("{}: {entry}", r.id), rings, 0.0));
            }
        }
        Ok(Coverage { shapes, ..Default::default() })
    }

    /// Each region's own coverage (its shapes, as `inputs::inputs::regions::read::accepted_coverage` made them for it: "<id>: <from>"),
    /// in the order its first shape comes: no outline read again.
    pub fn by_region(&self) -> Vec<(String, Coverage)> {
        let mut out: Vec<(String, Coverage)> = Vec::new();
        for s in &self.shapes {
            let id = s.source.split_once(": ").map_or(s.source.as_str(), |(id, _)| id);
            match out.iter_mut().find(|(r, _)| r == id) {
                Some((_, c)) => c.shapes.push(s.clone()),
                None => out.push((id.to_string(), Coverage { shapes: vec![s.clone()], ..Default::default() })),
            }
        }
        out
    }

    pub fn contains(&self, p: [i32; 2]) -> bool {
        self.shapes.iter().any(|s| s.contains(p))
    }

    /// The shape a point is of: the first (in the recipes' order) whose outline holds it, else the
    /// first whose buffer reaches it. A town at a border is its own region's, not a neighbour's
    /// whose 1 km buffer reaches over (Monaco isn't France's, Windsor isn't Michigan's); where
    /// outlines overlap, the first's.
    pub fn shape_at(&self, p: [i32; 2]) -> Option<usize> {
        let mut buffered = None;
        for (i, s) in self.shapes.iter().enumerate() {
            if s.inside(p) {
                return Some(i);
            }
            if buffered.is_none() && s.near_edge(p) {
                buffered = Some(i);
            }
        }
        buffered
    }

    /// The shape `shape_at` gives every point of the box w, s, e, n (E7), when it's one: a shape
    /// whose outline covers the whole box (`Shape::covers_rect`) when no outline before it meets
    /// the box. None otherwise (the points then each asked).
    pub fn box_shape(&self, b: [i32; 4]) -> Option<usize> {
        for (i, s) in self.shapes.iter().enumerate() {
            if s.covers_rect(b) {
                return Some(i);
            }
            if s.meets_rect_inside(b) {
                return None;
            }
        }
        None
    }

    /// The shapes meeting the box w, s, e, n (E7) in the recipes' order, each as its fingerprint
    /// there (`Shape::fingerprint`) and its country: what decides a point's shape (`shape_at`, by
    /// the order) and its country, where `fingerprint` (sorted, by geometry alone) misses a change
    /// of order. The 3D buildings' tiles are keyed by it (docs/buildings3d.md §3.2).
    pub fn shapes_key(&self, b: [i32; 4]) -> String {
        let v: Vec<String> = self
            .shapes
            .iter()
            .filter_map(|s| s.fingerprint(b).map(|f| format!("{}{f}:{}", if s.water { "w" } else { "" }, s.country)))
            .collect();
        v.join(",")
    }

    /// Whether any shape's (buffered) box meets the box w, s, e, n (E7): a quick filter. (Its
    /// water aside, as `meets_rect`.)
    pub fn meets_box(&self, b: [i32; 4]) -> bool {
        self.shapes
            .iter()
            .filter(|s| !s.water)
            .any(|s| s.bbox[0] <= b[2] && s.bbox[2] >= b[0] && s.bbox[1] <= b[3] && s.bbox[3] >= b[1])
    }

    /// Whether the box w, s, e, n (E7) meets the coverage itself (`Shape::meets_rect`): its land,
    /// the regions' water aside (`Shape::water`), so a tile only water meets is no step's target
    /// but the depth's.
    pub fn meets_rect(&self, b: [i32; 4]) -> bool {
        self.shapes.iter().filter(|s| !s.water).any(|s| s.meets_rect(b))
    }

    /// `meets_rect` with the water too, the regions' and the regions with no land: the depth's
    /// targets.
    pub fn meets_rect_depth(&self, b: [i32; 4]) -> bool {
        self.shapes.iter().chain(&self.depth_only).any(|s| s.meets_rect(b))
    }

    /// The coverage as it is inside the box w, s, e, n (E7): its shapes' fingerprints there
    /// (`Shape::fingerprint`), each once, by geometry alone (not which region a shape came from).
    /// Equal fingerprints mean the same points of the box are covered, so a job keyed on the box it
    /// reads reruns only when the coverage changes there.
    pub fn fingerprint(&self, b: [i32; 4]) -> String {
        fingerprint_of(&self.shapes, b)
    }
}

/// Shapes `shapes` as they are inside the box w, s, e, n (E7), as `Coverage::fingerprint` reads a
/// coverage's: empty where none has anything in the box.
pub fn fingerprint_of(shapes: &[Shape], b: [i32; 4]) -> String {
    // (A region's water marked: which of the covered points are targets is the key's too.)
    let mut v: Vec<String> =
        shapes.iter().filter_map(|s| s.fingerprint(b).map(|f| if s.water { format!("w{f}") } else { f })).collect();
    v.sort();
    v.dedup();
    v.join(",")
}

// ---- what a run asked of the coverage ------------------------------------------------------------

/// The digest of the code the coverage works out its answers to what a run asked by
/// (`Coverage::answers`: `contains`, `meets_rect`, `meets_rect_all`, `contains_cell`, `country_at`,
/// `country_cell`, and the grids and edge trees they read, as `Shape::new` builds them; with all
/// they name, the kept file's reading and writing and the shapes' answer memo aside: the inputs
/// crate's build/checks_code.rs `answering_code`; the kept coverage file is named by it too,
/// `kept_name`). Neither `Coverage::version` nor `fingerprint` reads it: they digest the rings,
/// buffer and water, so a change to the answering code moves no identity. A record (buildstore::asked::Record) carries the
/// digest it was answered by in its cheap test, so once that code changes every record is asked
/// again, once, and only those answered differently move their key. Held to the code by the inputs
/// crate's build (`stale_codes`: a warning naming the value to set, and check.sh's guards fail).
pub const ANSWERING: &str = "ba426839175c899994e85aa3695a515e";

/// The zoom of the cells a run's point questions are kept by (`Asking::asked`): a cell whose
/// neighbourhood answers every point in it alike is kept as that one answer, not its points. A
/// cell's question is of its box and its neighbours' (`cell_box` 1), asked whole only where the
/// ring of cells around those answers alike too (`cell_box` 2): an outline moving less than a cell
/// near it doesn't make it two answers (z14: 2.4 km at the equator, 1.5 km at 50°).
pub const CELL_Z: u8 = 14;

/// What a run asked of the coverage (`Asking`), each question once, sorted, E7: the points it
/// asked about (`contains`), and the cells (x, y at `CELL_Z`) whose neighbourhood's every point it
/// asked about (`contains_cell` of `cell_box` 1); the boxes it asked of the land (`meets_rect`) and
/// of every shape (`meets_rect_all`); the points it asked the country of (`country_at`), and the
/// cells whose neighbourhood's every point's country it asked (`country_cell` of `cell_box` 1).
/// `Coverage::answers` answers them all again: the same answers, the same run. Its cells are of
/// zoom `cell_z` (the `CELL_Z` it was asked at), answered again at that zoom whatever `CELL_Z` is
/// now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub points: Vec<[i32; 2]>,
    pub land: Vec<[i32; 4]>,
    pub all: Vec<[i32; 4]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<[u32; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<[i32; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub country_cells: Vec<[u32; 2]>,
    /// The zoom of `cells` and `country_cells` (a record without it: 14, the zoom they were first
    /// asked at).
    #[serde(default = "first_cell_z")]
    pub cell_z: u8,
}

/// The cells' zoom of a record put before it held one.
fn first_cell_z() -> u8 {
    14
}

impl Default for Asked {
    fn default() -> Asked {
        Asked {
            points: Vec::new(),
            land: Vec::new(),
            all: Vec::new(),
            cells: Vec::new(),
            countries: Vec::new(),
            country_cells: Vec::new(),
            cell_z: CELL_Z,
        }
    }
}

/// The cell (`CELL_Z`) a point is in.
pub fn cell_of(p: [i32; 2]) -> [u32; 2] {
    let (x, y) = roadcore::geo::tile_of(roadcore::geo::merc_clamped(p[0] as f64 * 1e-7, p[1] as f64 * 1e-7), CELL_Z);
    [x, y]
}

/// A cell's box (E7) grown by `k` times its own size on each side (`k` rings of cells around it),
/// a few units over its rounded edges, so it holds every point `cell_of` puts in those cells.
pub fn cell_box(c: [u32; 2], k: i32) -> [i32; 4] {
    cell_box_at(CELL_Z, c, k)
}

/// `cell_box` of a cell of zoom `z`.
fn cell_box_at(z: u8, c: [u32; 2], k: i32) -> [i32; 4] {
    let b = codecs::hipack::tile_bounds(z, c[0], c[1]);
    let (w, h) = ((b[2] - b[0]) * k, (b[3] - b[1]) * k);
    [b[0] - w - 2, b[1] - h - 2, b[2] + w + 2, b[3] + h + 2]
}

/// Whether point `p` is in cell `c`'s neighbourhood, its question's box (`cell_box` 1).
pub fn in_cell(c: [u32; 2], p: [i32; 2]) -> bool {
    let b = cell_box(c, 1);
    p[0] >= b[0] && p[0] <= b[2] && p[1] >= b[1] && p[1] <= b[3]
}

/// The coverage asked through, each question kept (`asked`). A run whose key names what the
/// coverage answered it (buildstore::asked) reads it only through this, so nothing it reads goes
/// unkept: a point, a cell or a box, never the shapes themselves.
pub struct Asking<'a> {
    cov: &'a Coverage,
    points: std::sync::Mutex<std::collections::HashSet<[i32; 2]>>,
    land: std::sync::Mutex<std::collections::HashSet<[i32; 4]>>,
    all: std::sync::Mutex<std::collections::HashSet<[i32; 4]>>,
    countries: std::sync::Mutex<std::collections::HashSet<[i32; 2]>>,
    country_cells: std::sync::Mutex<std::collections::HashSet<[u32; 2]>>,
}

impl<'a> Asking<'a> {
    pub fn new(cov: &'a Coverage) -> Asking<'a> {
        Asking {
            cov,
            points: Default::default(),
            land: Default::default(),
            all: Default::default(),
            countries: Default::default(),
            country_cells: Default::default(),
        }
    }

    /// The coverage asked, for what a run reads of it otherwise (bld::bld::job: its z8 tiles,
    /// made here or by other workers, read it whole; what they ask of it, asked through this first).
    pub fn coverage(&self) -> &'a Coverage {
        self.cov
    }

    /// `Coverage::contains`.
    pub fn contains(&self, p: [i32; 2]) -> bool {
        self.points.lock().unwrap().insert(p);
        self.cov.contains(p)
    }

    /// Whether a way (its vertices) touches the coverage: each vertex asked until one is in.
    pub fn touches(&self, verts: &[[i32; 2]]) -> bool {
        verts.iter().any(|&p| self.contains(p))
    }

    /// `Coverage::meets_rect` (its land).
    pub fn meets_rect(&self, b: [i32; 4]) -> bool {
        self.land.lock().unwrap().insert(b);
        self.cov.meets_rect(b)
    }

    /// `Coverage::meets_rect_all`.
    pub fn meets_rect_all(&self, b: [i32; 4]) -> bool {
        self.all.lock().unwrap().insert(b);
        self.cov.meets_rect_all(b)
    }

    /// `Coverage::country_at`.
    pub fn country_at(&self, p: [i32; 2]) -> Option<&'a str> {
        self.countries.lock().unwrap().insert(p);
        self.cov.country_at(p)
    }

    /// The country of every point of cell `c`'s neighbourhood (`CELL_Z`, `cell_box` 1), when it's
    /// one answer there and in the ring of cells around (`Coverage::country_cell`), kept as one
    /// question; None otherwise, nothing asked (its points then each asked, `country_at`).
    pub fn country_cell(&self, c: [u32; 2]) -> Option<Option<&'a str>> {
        let a = self.cov.country_cell(cell_box(c, 1))?;
        (self.cov.country_cell(cell_box(c, 2))? == a).then(|| {
            self.country_cells.lock().unwrap().insert(c);
            a
        })
    }

    /// What was asked, its points kept by cell: those of a cell whose neighbourhood and the ring of
    /// cells around answer every point alike (`Coverage::contains_cell` of `cell_box` 1 and 2) kept
    /// as the cell's one question.
    pub fn asked(self) -> Asked {
        use rayon::prelude::*;
        fn sorted<T: Ord>(s: std::sync::Mutex<std::collections::HashSet<T>>) -> Vec<T> {
            let mut v: Vec<T> = s.into_inner().unwrap().into_iter().collect();
            v.sort_unstable();
            v
        }
        let cov = self.cov;
        let mut by_cell: std::collections::HashMap<[u32; 2], Vec<[i32; 2]>> = Default::default();
        for p in self.points.into_inner().unwrap() {
            by_cell.entry(cell_of(p)).or_default().push(p);
        }
        let by_cell: Vec<([u32; 2], Vec<[i32; 2]>)> = by_cell.into_iter().collect();
        let whole: Vec<bool> = by_cell
            .par_iter()
            .map(|(c, _)| {
                cov.contains_cell(cell_box(*c, 1)).is_some_and(|a| cov.contains_cell(cell_box(*c, 2)) == Some(a))
            })
            .collect();
        let (mut points, mut cells) = (Vec::new(), Vec::new());
        for ((c, ps), w) in by_cell.into_iter().zip(whole) {
            if w {
                cells.push(c);
            } else {
                points.extend(ps);
            }
        }
        points.sort_unstable();
        cells.sort_unstable();
        Asked {
            points,
            land: sorted(self.land),
            all: sorted(self.all),
            cells,
            countries: sorted(self.countries),
            country_cells: sorted(self.country_cells),
            cell_z: CELL_Z,
        }
    }
}

impl Coverage {
    /// Whether the box w, s, e, n (E7) meets any shape, the regions' water too (`Shape::meets_rect`).
    pub fn meets_rect_all(&self, b: [i32; 4]) -> bool {
        self.shapes.iter().any(|s| s.meets_rect(b))
    }

    /// `contains` of every point of the box w, s, e, n (E7), when it's one answer for them all: a
    /// shape holding them all (`Shape::contains_box`), or none holding any. None otherwise.
    pub fn contains_cell(&self, b: [i32; 4]) -> Option<bool> {
        let mut out = Some(false);
        for s in &self.shapes {
            match s.contains_box(b) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => out = None,
            }
        }
        out
    }

    /// The country of the shape a point is of (`shape_at`; "" for a shape of no known country),
    /// None when it's of none.
    pub fn country_at(&self, p: [i32; 2]) -> Option<&str> {
        self.shape_at(p).map(|i| self.shapes[i].country.as_str())
    }

    /// `country_at` of every point of the box w, s, e, n (E7), when it's one answer for them all:
    /// no shape holding any of them (`Shape::contains_box`), or one shape all their shape
    /// (`box_shape`). None otherwise.
    pub fn country_cell(&self, b: [i32; 4]) -> Option<Option<&str>> {
        if self.shapes.iter().all(|s| s.contains_box(b) == Some(false)) {
            return Some(None);
        }
        self.box_shape(b).map(|i| Some(self.shapes[i].country.as_str()))
    }

    /// The coverage's answers to what `a` asked, each asked again, as a digest: equal answers to
    /// the same questions, the same run. Which shapes give an answer never enters it, so water given
    /// from one region to another, or a region split in two, answers the same. A cell asked whole
    /// that the coverage now answers point by point answers as no run's do (a run asks a cell whole
    /// only where it's one answer).
    pub fn answers(&self, a: &Asked) -> String {
        use rayon::prelude::*;
        let bits = |v: Vec<bool>| -> Vec<u8> {
            v.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |b, (i, &x)| b | (u8::from(x) << i))).collect()
        };
        let mut h = blake3::Hasher::new();
        for (n, b) in [
            (a.points.len(), bits(a.points.par_iter().map(|&p| self.contains(p)).collect())),
            (a.land.len(), bits(a.land.par_iter().map(|&b| self.meets_rect(b)).collect())),
            (a.all.len(), bits(a.all.par_iter().map(|&b| self.meets_rect_all(b)).collect())),
        ] {
            h.update(&(n as u64).to_le_bytes());
            h.update(&b);
        }
        // (No cell or country asked, as before there were such questions: the digest as it was.)
        if !(a.cells.is_empty() && a.countries.is_empty() && a.country_cells.is_empty()) {
            let cells: Vec<u8> = a
                .cells
                .par_iter()
                .map(|&c| self.contains_cell(cell_box_at(a.cell_z, c, 1)).map_or(2, u8::from))
                .collect();
            h.update(&(a.cells.len() as u64).to_le_bytes());
            h.update(&cells);
            let named = |c: Option<Option<&str>>| match c {
                None => "\u{1}mixed".to_string(),
                Some(None) => "\u{0}none".to_string(),
                Some(Some(c)) => c.to_string(),
            };
            let countries: Vec<String> = a.countries.par_iter().map(|&p| named(Some(self.country_at(p)))).collect();
            let country_cells: Vec<String> =
                a.country_cells.par_iter().map(|&c| named(self.country_cell(cell_box_at(a.cell_z, c, 1)))).collect();
            for v in [countries, country_cells] {
                h.update(&(v.len() as u64).to_le_bytes());
                for s in v {
                    h.update(&(s.len() as u64).to_le_bytes());
                    h.update(s.as_bytes());
                }
            }
        }
        store::naming::hex16(&h.finalize())
    }
}

// ---- the coverage a catalogue records ------------------------------------------------------------

/// A region as a catalogue records it (docs/formats.md, The catalogue `coverage`): its recipe when the
/// catalogue was made, and each outline entry's polygons simplified for drawing, as GeoJSON
/// MultiPolygon coordinates (degrees to 5 decimals, about a metre; rings closed).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DrawnRegion {
    pub id: String,
    pub name: String,
    pub outline: Vec<String>,
    /// By outline entry; an entry that couldn't be read then has none.
    #[serde(default)]
    pub shapes: BTreeMap<String, Vec<Vec<Vec<[f64; 2]>>>>,
    /// A region still building (not recorded built yet): its units (z6 tiles) built of those it
    /// builds, by the records when the catalogue was made; on the map, and downloadable, as they come.
    /// None for a built region, and in catalogues made before this was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiles: Option<Tiles>,
}

/// A region's tiles built of its total (`DrawnRegion::tiles`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tiles {
    pub built: u32,
    pub total: u32,
}

impl DrawnRegion {
    /// Whether its outlines meet the box w, s, e, n (E7, edges included): an edge meeting the box,
    /// else the box wholly inside an outline (even–odd), which its centre tells.
    pub fn meets_rect(&self, r: [i32; 4]) -> bool {
        let rb = [r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64];
        let (cx, cy) = ((rb[0] + rb[2]) as f64 / 2.0, (rb[1] + rb[3]) as f64 / 2.0);
        let e7 = |p: [f64; 2]| [(p[0] * 1e7).round() as i64, (p[1] * 1e7).round() as i64];
        self.shapes.values().any(|polygons| {
            let mut inside = false;
            for ring in polygons.iter().flatten() {
                for i in 0..ring.len() {
                    let (a, b) = (e7(ring[i]), e7(ring[(i + 1) % ring.len()]));
                    if segment_meets_box(a, b, rb) {
                        return true;
                    }
                    let (ay, by) = (a[1] as f64, b[1] as f64);
                    if (ay > cy) != (by > cy) && cx < (b[0] - a[0]) as f64 * (cy - ay) / (by - ay) + a[0] as f64 {
                        inside = !inside;
                    }
                }
            }
            inside
        })
    }
}

/// How far a drawn outline may stray from its file's: about a pixel when the whole outline fills a
/// screen, within the pass's own range for the panel (1 km for countries, 60 m for the smallest
/// z3 tiles).
pub fn draw_tolerance_m(rings: &[Vec<[i32; 2]>]) -> f64 {
    let mut bb = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for p in rings.iter().flatten() {
        bb = [bb[0].min(p[0]), bb[1].min(p[1]), bb[2].max(p[0]), bb[3].max(p[1])];
    }
    if bb[0] > bb[2] {
        return 60.0;
    }
    let lat = ((bb[1] as f64 + bb[3] as f64) / 2.0 * 1e-7).to_radians();
    let w = (bb[2] as f64 - bb[0] as f64) * M_PER_E7 * lat.dcos();
    let h = (bb[3] as f64 - bb[1] as f64) * M_PER_E7;
    (w.max(h) / 2000.0).clamp(60.0, 1000.0)
}

/// A ring in degrees to 5 decimals, closed as GeoJSON has it.
pub fn ring_degrees(r: &[[i32; 2]]) -> Vec<[f64; 2]> {
    let d = |v: i32| (v as f64 / 100.0).round() / 1e5;
    let mut out: Vec<[f64; 2]> = r.iter().map(|p| [d(p[0]), d(p[1])]).collect();
    if out.len() > 1 && out.first() != out.last() {
        out.push(out[0]);
    }
    out
}

/// A plain even–odd test, for checking the grid.
pub fn inside_plain(rings: &[Vec<[i32; 2]>], p: [i32; 2]) -> bool {
    let r: Vec<&[[i32; 2]]> = rings.iter().map(Vec::as_slice).collect();
    roadcore::geo::inside(&r, p)
}

/// Whether the coverage comes within `roadcore::geo::NEAR_COVERAGE_KM` of the tile: the tile grown by
/// it meets it (exactly, so a small region between sample points isn't missed: Singapore in its z6
/// tile).
pub fn near_coverage(cov: &Coverage, z: u8, x: u32, y: u32) -> bool {
    cov.meets_rect(roadcore::geo::grown_e7(z, x, y, roadcore::geo::NEAR_COVERAGE_KM))
}

/// The part of `cov` near tile `z`/`x`/`y`: its shapes whose box meets the tile grown by a
/// kilometre past `roadcore::geo::NEAR_COVERAGE_KM` (the regions with no land left out), which
/// answers `near_coverage` of the tile and of every tile under it as `cov` does (a shape whose box
/// misses that answers none of them). Asking it, not the coverage, a z6 tile's thousands of z9–16
/// tiles each scan the few shapes near it, not all of them (task #1457: thousands of shapes, the
/// first plan's terrain targets a minute and a half).
pub fn near_part(cov: &Coverage, z: u8, x: u32, y: u32) -> Coverage {
    let b = roadcore::geo::grown_e7(z, x, y, roadcore::geo::NEAR_COVERAGE_KM + 1.0);
    Coverage {
        shapes: cov
            .shapes
            .iter()
            .filter(|s| s.bbox[0] <= b[2] && s.bbox[2] >= b[0] && s.bbox[1] <= b[3] && s.bbox[3] >= b[1])
            .cloned()
            .collect(),
        depth_only: Vec::new(),
    }
}

/// The z6 tiles near the coverage (`roadcore::geo::NEAR_COVERAGE_KM`), by z3 pack; once per coverage version (`Coverage::kept`).
pub fn coverage_tiles(cov: &Coverage) -> BTreeMap<(u32, u32), Vec<(u32, u32)>> {
    cov.kept().tiles.get_or_init(|| coverage_tiles_made(cov)).clone()
}

/// `coverage_tiles`, worked out.
fn coverage_tiles_made(cov: &Coverage) -> BTreeMap<(u32, u32), Vec<(u32, u32)>> {
    let mut by_q: BTreeMap<(u32, u32), Vec<(u32, u32)>> = BTreeMap::new();
    for x in 0..64u32 {
        for y in 0..64u32 {
            if near_coverage(cov, 6, x, y) {
                by_q.entry((x >> 3, y >> 3)).or_default().push((x, y));
            }
        }
    }
    by_q
}

/// The edge tree's check against the grid's cells, for tests here and in other crates (pipeline's
/// agent::build).
#[cfg(any(test, feature = "testkit"))]
pub mod testkit {
    use super::*;

    pub(crate) fn edges_by_cells(s: &Shape, rg: [i64; 4]) -> Vec<u32> {
        let g = &s.grid;
        let cell = |v: f64, v0: f64, size: f64, n: usize| (((v - v0) / size).floor().max(0.0) as usize).min(n - 1);
        let (cx0, cx1) = (cell(rg[0] as f64, g.x0, g.cw, g.nx), cell(rg[2] as f64, g.x0, g.cw, g.nx));
        let (cy0, cy1) = (cell(rg[1] as f64, g.y0, g.ch, g.ny), cell(rg[3] as f64, g.y0, g.ch, g.ny));
        let mut out = std::collections::BTreeSet::new();
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                for &e in g.edges(cy * g.nx + cx) {
                    let (a, b) = s.rings.edge(e);
                    if segment_meets_box([a[0] as i64, a[1] as i64], [b[0] as i64, b[1] as i64], rg) {
                        out.insert(e);
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    pub(crate) fn edges_by_tree(s: &Shape, rg: [i64; 4]) -> Vec<u32> {
        let mut out = Vec::new();
        s.edges_meeting(rg, &mut |at, _, _| {
            out.push(at);
            false
        });
        let n = out.len();
        out.sort_unstable();
        out.dedup();
        assert_eq!(out.len(), n, "each edge once");
        out
    }

    /// Of `boxes`, each meets the same edges of `s` by the edge tree as by the grid's cells.
    pub fn tree_agrees(s: &Shape, boxes: impl Iterator<Item = [i64; 4]>) -> usize {
        let mut n = 0;
        for rg in boxes {
            assert_eq!(edges_by_tree(s, rg), edges_by_cells(s, rg), "{}: box {rg:?}", s.source);
            n += 1;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;

    fn e7(x: f64, y: f64) -> [i32; 2] {
        [(x * 1e7).round() as i32, (y * 1e7).round() as i32]
    }

    /// Bytes as a kept coverage's file, read in place (`from_kept`), as the agent and its jobs read
    /// it (inputs::inputs::regions::read::accepted_coverage).
    fn read_kept(b: &[u8]) -> Option<Coverage> {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c.cov");
        std::fs::write(&p, b).unwrap();
        // (The file unlinked with its folder, mapped still: as a cache file deleted while it's read.)
        from_kept(store::cachefile::map(&p).unwrap().unwrap())
    }

    /// `c` kept and read back in place.
    fn kept_back(c: &Coverage) -> Option<Coverage> {
        read_kept(&kept_bytes(c))
    }

    /// The bytes of a shape's arrays that are its process's own (none when read in place).
    fn own_bytes(s: &Shape) -> u64 {
        let (r, g, t) = (&s.rings, &s.grid, &s.tree);
        r.points.own_bytes()
            + r.starts.own_bytes()
            + [&g.centre, &g.listed].iter().map(|v| v.own_bytes()).sum::<u64>()
            + [&g.rank, &g.starts, &g.edges, &t.first].iter().map(|v| v.own_bytes()).sum::<u64>()
            + t.count.own_bytes()
            + t.levels.iter().map(Slab::own_bytes).sum::<u64>()
    }

    /// A star-ish polygon with a hole, its points on a coarse lattice so tests hit vertices and
    /// edges exactly too.
    fn shape_rings() -> Vec<Vec<[i32; 2]>> {
        let outer: Vec<[i32; 2]> = (0..40)
            .map(|i| {
                let t = i as f64 / 40.0 * std::f64::consts::TAU;
                let r = if i % 2 == 0 { 1.0 } else { 0.6 };
                e7(-2.0 + r * t.dcos(), 55.0 + r * t.dsin() * 0.6)
            })
            .collect();
        let hole = vec![e7(-2.1, 54.95), e7(-1.9, 54.95), e7(-1.9, 55.05), e7(-2.1, 55.05)];
        vec![outer, hole]
    }

    /// The grid's one edge list with its listed cells' starts holds, cell by cell, the edges the
    /// list a cell held (lead memory, 25 Oct), in the same order, each by its place in the flat
    /// rings (task #935): random rings, with and without a buffer, a shape of one cell and the
    /// empty shape.
    #[test]
    fn grid_cells_list_the_edges_a_list_a_cell_did() {
        let mut seed = 777u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64
        };
        let mut cases: Vec<(Vec<Vec<[i32; 2]>>, f64)> = vec![(Vec::new(), 0.0), (vec![vec![e7(1.0, 1.0); 3]], 500.0)];
        for k in 0..12 {
            let rings: Vec<Vec<[i32; 2]>> = (0..1 + (rnd() * 4.0) as usize)
                .map(|_| {
                    let (cx, cy, r) = (rnd() * 20.0 - 10.0, rnd() * 120.0 - 60.0, 0.01 + rnd() * 3.0);
                    let n = 3 + (rnd() * 300.0) as usize;
                    (0..n)
                        .map(|i| {
                            let t = i as f64 / n as f64 * std::f64::consts::TAU;
                            let rr = r * (0.5 + rnd());
                            e7(cx + rr * t.dcos(), cy + rr * t.dsin())
                        })
                        .collect()
                })
                .collect();
            cases.push((rings, [0.0, 1000.0, OSM_BUFFER_M][k % 3]));
        }
        cases.push((shape_rings(), 1000.0));
        for (n, (rings, buffer_m)) in cases.into_iter().enumerate() {
            let s = Shape::new("t".into(), rings.clone(), buffer_m);
            let g = &s.grid;
            // (The old build, a list a cell, from the same cells per edge; the buffer in E7 units as Shape::new works it out.)
            let mut bb = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for p in rings.iter().flatten() {
                bb = [bb[0].min(p[0]), bb[1].min(p[1]), bb[2].max(p[0]), bb[3].max(p[1])];
            }
            let lat = (bb[1].unsigned_abs().max(bb[3].unsigned_abs()) as f64 * 1e-7).min(85.0);
            let be = ((buffer_m / (M_PER_E7 * lat.to_radians().dcos())).ceil() as i32)
                .max((buffer_m / M_PER_E7).ceil() as i32) as f64;
            let mut old: Vec<Vec<u32>> = vec![Vec::new(); g.nx * g.ny];
            for (ri, r) in rings.iter().enumerate() {
                for i in 0..r.len() {
                    let (a, b) = (r[i], r[(i + 1) % r.len()]);
                    if a == b {
                        continue;
                    }
                    let c = |v: f64, o: f64, w: f64, m: usize| (((v - o) / w).floor().max(0.0) as usize).min(m - 1);
                    let (cx0, cx1) = (
                        c(a[0].min(b[0]) as f64 - be, g.x0, g.cw, g.nx),
                        c(a[0].max(b[0]) as f64 + be, g.x0, g.cw, g.nx),
                    );
                    let (cy0, cy1) = (
                        c(a[1].min(b[1]) as f64 - be, g.y0, g.ch, g.ny),
                        c(a[1].max(b[1]) as f64 + be, g.y0, g.ch, g.ny),
                    );
                    for cy in cy0..=cy1 {
                        for cx in cx0..=cx1 {
                            old[cy * g.nx + cx].push(s.rings.starts[ri] + i as u32);
                        }
                    }
                }
            }
            for (c, e) in old.iter().enumerate() {
                assert_eq!(g.edges(c), &e[..], "case {n}, cell {c}");
                assert_eq!(bit(&g.listed, c), !e.is_empty(), "case {n}, cell {c}");
            }
            assert_eq!(g.starts.len(), old.iter().filter(|e| !e.is_empty()).count() + 1, "case {n}");
            assert_eq!(&g.edges[..], &old.concat()[..], "case {n}");
            // Each edge its ring's: from its point to the next, the last back to the first.
            for (ri, r) in rings.iter().enumerate() {
                assert_eq!(s.rings.ring(ri), &r[..]);
                for i in 0..r.len() {
                    assert_eq!(s.rings.edge(s.rings.starts[ri] + i as u32), (r[i], r[(i + 1) % r.len()]));
                }
            }
        }
    }

    #[test]
    fn grid_agrees_with_plain_test() {
        let rings = shape_rings();
        let s = Shape::new("t".into(), rings.clone(), 0.0);
        let mut n = 0;
        // Pseudo-random points over the box and a lattice through vertices.
        let mut seed = 12345u64;
        for _ in 0..20000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let x = -3.2 + (seed >> 33) as f64 / (1u64 << 31) as f64 * 2.4;
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let y = 54.2 + (seed >> 33) as f64 / (1u64 << 31) as f64 * 1.6;
            let p = e7(x, y);
            assert_eq!(s.contains(p), inside_plain(&rings, p), "at {x},{y}");
            n += inside_plain(&rings, p) as usize;
        }
        assert!(n > 1000, "{n} inside");
        for r in &rings {
            for &p in r {
                // On the boundary either answer is fine; it must not panic.
                let _ = s.contains(p);
            }
        }
    }

    #[test]
    fn an_edge_between_a_cells_centre_and_its_whole_units_leaves_the_cell_right() {
        // A square 103,100 units a side: 1,024 cells of 100.68359375, so cell (10, 10)'s centre is
        // at 1,057.18 each way and `inside` starts from 1,057. The hole's lower edge, from
        // (1000, 1057) to (1500, 1058), passes between them (at 1,057.114 there): 1,057 is below it,
        // in the shape; 1,057.18 above it, in the hole. (Task #1462: the cell's state, counted at
        // 1,057.18, inverted every answer in the cell.) The second hole's right edge, from
        // (1057, 1056) to (1056, 1500), crosses the centre's row 0.002 left of it, at a negative
        // offset from its start: counted left only if that offset is floored, not truncated.
        let n = 103_100;
        let holes = [vec![[1000, 1057], [1500, 1058], [1000, 2000]], vec![[900, 1056], [1057, 1056], [1056, 1500]]];
        for hole in holes {
            let rings = vec![vec![[0, 0], [n, 0], [n, n], [0, n]], hole];
            let s = Shape::new("t".into(), rings.clone(), 0.0);
            let c = 10 * s.grid.nx + 10;
            assert_eq!((s.grid.nx, s.grid.cw), (1024, 100.68359375));
            assert_eq!(s.grid.centre_of(c), [1057, 1057]);
            let mut checked = 0;
            for y in (1007..1107).step_by(3) {
                for x in (1007..1107).step_by(3) {
                    assert_eq!(s.cell([x, y]), c);
                    assert_eq!(s.inside([x, y]), inside_plain(&rings, [x, y]), "at {x},{y} of {:?}", rings[1]);
                    checked += 1;
                }
            }
            assert_eq!(checked, 34 * 34);
        }
    }

    #[test]
    fn buffer_reaches_a_kilometre() {
        let rings = vec![vec![e7(0.0, 50.0), e7(1.0, 50.0), e7(1.0, 51.0), e7(0.0, 51.0)]];
        let s = Shape::new("t".into(), rings, 1000.0);
        // 0.009° of latitude ≈ 1.0 km: just inside the buffer north of the top edge; 0.011° outside.
        assert!(s.contains(e7(0.5, 51.0085)));
        assert!(!s.contains(e7(0.5, 51.011)));
        // West of the west edge at 50.5° N, a km is 0.01412° of longitude.
        assert!(s.contains(e7(-0.0135, 50.5)));
        assert!(!s.contains(e7(-0.0150, 50.5)));
        assert!(s.contains(e7(0.5, 50.5)));
    }

    #[test]
    fn poly_files() {
        let text = "test\n1\n  0.0 50.0\n  1.0 50.0\n  1.0 51.0\n  0.0 51.0\nEND\n!2\n  0.4 50.4\n  0.6 50.4\n  0.6 50.6\n  0.4 50.6\nEND\nEND\n";
        let rings = read_poly(text).unwrap();
        assert_eq!(rings.len(), 2);
        let s = Shape::new("t".into(), rings, 0.0);
        assert!(s.contains(e7(0.2, 50.2)));
        assert!(!s.contains(e7(0.5, 50.5)));
    }

    #[test]
    fn a_drawn_region_meets_boxes_and_reads_back() {
        let ring = |pts: &[[f64; 2]]| pts.to_vec();
        let mut shapes = BTreeMap::new();
        shapes.insert(
            "shape:box.geojson".to_string(),
            vec![vec![ring(&[[10.0, 10.0], [11.0, 10.0], [11.0, 11.0], [10.0, 11.0], [10.0, 10.0]])]],
        );
        let r = DrawnRegion {
            id: "a".into(),
            name: "A".into(),
            outline: vec!["shape:box.geojson".into()],
            shapes,
            tiles: None,
        };
        let b = |w: f64, s: f64, e: f64, n: f64| [e7(w, s)[0], e7(w, s)[1], e7(e, n)[0], e7(e, n)[1]];
        assert!(r.meets_rect(b(10.9, 10.4, 11.2, 10.6)));
        assert!(r.meets_rect(b(10.4, 10.4, 10.6, 10.6)), "wholly inside");
        assert!(!r.meets_rect(b(11.1, 10.4, 11.2, 10.6)));
        let back: DrawnRegion = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
        assert_eq!(back, r);
        // A built region is written without `tiles` (as before it was recorded); one still building
        // with them; either read by this app, an unknown field left alone.
        assert!(serde_json::to_value(&r).unwrap().get("tiles").is_none());
        let building = DrawnRegion { tiles: Some(Tiles { built: 3, total: 8 }), ..r.clone() };
        let v = serde_json::to_value(&building).unwrap();
        assert_eq!(v["tiles"], serde_json::json!({"built": 3, "total": 8}));
        assert_eq!(serde_json::from_value::<DrawnRegion>(v).unwrap(), building);
        let mut later = serde_json::to_value(&r).unwrap();
        later["later"] = serde_json::json!(1);
        assert_eq!(serde_json::from_value::<DrawnRegion>(later).unwrap(), r);
        // Simplified by size: a country's outline by up to a kilometre, a town's by 60 m.
        assert_eq!(draw_tolerance_m(&[vec![e7(0.0, 40.0), e7(30.0, 40.0), e7(30.0, 60.0)]]), 1000.0);
        assert_eq!(draw_tolerance_m(&[vec![e7(0.0, 40.0), e7(0.01, 40.0), e7(0.01, 40.01)]]), 60.0);
    }

    /// The edges meeting the box `rg` by the grid's cells, each edge of each cell read (how
    /// `edges_meeting` worked before the edge tree, task #894), each place once, sorted.
    #[test]
    fn the_edge_tree_meets_the_edges_the_grid_cells_do() {
        // A jagged ring of many points (several runs, several levels), a hole, a ring of one point
        // twice, buffered and not; boxes of every size, inside, across and outside.
        let mut ring: Vec<[i32; 2]> = (0..2000)
            .map(|i| {
                let a = i as f64 / 2000.0 * std::f64::consts::TAU;
                let r = 2.0 + 0.3 * ((i * 7919) % 13) as f64 / 13.0;
                e7(10.0 + r * a.dcos(), 50.0 + r * a.dsin())
            })
            .collect();
        ring.push(ring[0]);
        let hole = vec![e7(10.0, 50.0), e7(10.5, 50.0), e7(10.5, 50.5), e7(10.0, 50.5)];
        let dup = vec![e7(9.0, 49.0), e7(9.0, 49.0), e7(9.1, 49.0)];
        let mut seed = 12345u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64
        };
        let mut boxes = Vec::new();
        for _ in 0..3000 {
            let (x, y) = (7.0 + 6.0 * rnd(), 47.0 + 6.0 * rnd());
            let size = 10f64.dpowf(-3.0 + 3.5 * rnd());
            let (a, b) = (e7(x, y), e7(x + size, y + size * rnd()));
            boxes.push([a[0] as i64, a[1] as i64, b[0] as i64, b[1] as i64]);
        }
        for buffer in [0.0, 1000.0] {
            let s = Shape::new("t".into(), vec![ring.clone(), hole.clone(), dup.clone()], buffer);
            assert_eq!(tree_agrees(&s, boxes.iter().copied()), boxes.len());
        }
        // No rings: nothing meets.
        assert!(edges_by_tree(&Shape::new("e".into(), vec![], 0.0), [0, 0, 10, 10]).is_empty());
    }

    /// Task #1457: a point test reads a dense cell's edges from the edge tree (`TREE_PAST`) and
    /// answers as reading the cell's list does: inside, and within the buffer. A jagged ring of many
    /// points (cells of hundreds of edges along it), a hole, buffered and not; points all over, many
    /// near the ring.
    #[test]
    fn a_dense_cells_point_tests_read_the_tree_as_its_list() {
        let n = 300_000u64;
        let mut ring: Vec<[i32; 2]> = (0..n)
            .map(|i| {
                let a = i as f64 / n as f64 * std::f64::consts::TAU;
                let r = 2.0 + 0.02 * ((i * 7919) % 13) as f64 / 13.0;
                e7(10.0 + r * a.dcos(), 50.0 + r * a.dsin())
            })
            .collect();
        ring.push(ring[0]);
        let hole = vec![e7(10.0, 50.0), e7(10.5, 50.0), e7(10.5, 50.5), e7(10.0, 50.5), e7(10.0, 50.0)];
        let mut seed = 99u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64
        };
        let mut points: Vec<[i32; 2]> = (0..20_000).map(|_| e7(7.5 + 5.0 * rnd(), 47.5 + 5.0 * rnd())).collect();
        // (Near the ring: within a few km of it, either side.)
        for _ in 0..40_000 {
            let a = rnd() * std::f64::consts::TAU;
            let r = 2.0 + 0.06 * (rnd() - 0.5);
            points.push(e7(10.0 + r * a.dcos(), 50.0 + r * a.dsin()));
        }
        for buffer in [0.0, 1000.0] {
            let s = Shape::new("t".into(), vec![ring.clone(), hole.clone()], buffer);
            let g = &s.grid;
            let dense = (0..g.nx * g.ny).filter(|&c| g.edges(c).len() > TREE_PAST).count();
            assert!(dense > 100, "{dense} cells past TREE_PAST");
            let kx = |p: [i32; 2]| M_PER_E7 * (p[1] as f64 * 1e-7).to_radians().dcos();
            let (mut ins, mut near) = (0, 0);
            for &p in &points {
                // (As the cell's list answers: its centre's state flipped by its edges crossing.)
                let (want_in, want_near) =
                    if p[0] < s.bbox[0] || p[0] > s.bbox[2] || p[1] < s.bbox[1] || p[1] > s.bbox[3] {
                        (false, false)
                    } else {
                        let c = s.cell(p);
                        let centre = g.centre_of(c);
                        let mut i = bit(&g.centre, c);
                        let mut nr = false;
                        for &e in g.edges(c) {
                            let (a, b) = s.rings.edge(e);
                            if segments_cross(
                                centre,
                                [p[0] as i64, p[1] as i64],
                                [a[0] as i64, a[1] as i64],
                                [b[0] as i64, b[1] as i64],
                            ) {
                                i = !i;
                            }
                            nr |= buffer > 0.0 && dist2_m(p, a, b, kx(p)) <= buffer * buffer;
                        }
                        (i, nr)
                    };
                assert_eq!(s.inside(p), want_in, "inside at {p:?}, buffer {buffer}");
                assert_eq!(s.near_edge(p), want_near, "near at {p:?}, buffer {buffer}");
                ins += want_in as usize;
                near += want_near as usize;
            }
            assert!(ins > 10_000 && (buffer == 0.0 || near > 1_000), "{ins} inside, {near} near");
        }
    }

    /// `near_part` answers `near_coverage` of a tile and of every tile under it as the whole
    /// coverage does, with only the shapes near it.
    #[test]
    fn a_tiles_near_part_answers_as_the_coverage() {
        let cov = Coverage {
            shapes: [(10.0, 50.0, 60.0), (11.5, 50.3, 5.0), (30.0, 10.0, 100.0), (9.0, 48.0, 1.0)]
                .iter()
                .enumerate()
                .map(|(i, &(lon, lat, km))| Shape::new(format!("r{i}: c"), vec![fixture_circle(lon, lat, km)], 1000.0))
                .collect(),
            ..Default::default()
        };
        let mut asked = 0;
        for (x, y) in [(33, 21), (33, 22), (34, 21), (32, 22), (37, 30)] {
            let part = near_part(&cov, 6, x, y);
            assert!(part.shapes.len() < cov.shapes.len());
            for z in 6..=12u8 {
                let k = z - 6;
                for tx in x << k..(x + 1) << k {
                    for ty in y << k..(y + 1) << k {
                        assert_eq!(near_coverage(&part, z, tx, ty), near_coverage(&cov, z, tx, ty), "{z}/{tx}/{ty}");
                        asked += near_coverage(&cov, z, tx, ty) as usize;
                    }
                }
            }
        }
        assert!(asked > 1000, "{asked} near");
    }

    #[test]
    fn a_coverage_keeps_its_answers_by_version() {
        let sq = |x: f64| vec![vec![e7(x, 0.0), e7(x + 1.0, 0.0), e7(x + 1.0, 1.0), e7(x, 1.0)]];
        let a = Coverage { shapes: vec![Shape::new("a: x".into(), sq(0.0), 0.0)], ..Default::default() };
        let same = Coverage { shapes: vec![Shape::new("b: y".into(), sq(0.0), 0.0)], ..Default::default() };
        let mut other = a.clone();
        other.shapes[0].water = true;
        let moved = Coverage { shapes: vec![Shape::new("a: x".into(), sq(2.0), 0.0)], ..Default::default() };
        assert_eq!(a.version(), same.version(), "the geometry decides, not the names");
        assert!(std::sync::Arc::ptr_eq(&a.kept(), &same.kept()));
        assert_ne!(a.version(), other.version());
        assert_ne!(a.version(), moved.version());
        // The same points split into other rings: another shape, another version.
        let split = |r: Vec<Vec<[i32; 2]>>| {
            let p = r.concat();
            vec![p[..2].to_vec(), p[2..].to_vec()]
        };
        let resplit = Coverage { shapes: vec![Shape::new("a: x".into(), split(sq(0.0)), 0.0)], ..Default::default() };
        assert_eq!(resplit.shapes[0].rings_digest(), a.shapes[0].rings_digest());
        assert_ne!(a.version(), resplit.version());
        assert!(!std::sync::Arc::ptr_eq(&a.kept(), &moved.kept()));
    }

    #[test]
    fn each_regions_coverage_is_its_own_shapes() {
        let d = tempfile::tempdir().unwrap();
        let rs = vec![
            Recipe {
                id: "a".into(),
                name: "A".into(),
                outline: vec!["place:20,20,10".into(), "place:21,20,10".into()],
            },
            Recipe { id: "b".into(), name: "B".into(), outline: vec!["place:40,40,10".into()] },
        ];
        let all = Coverage::fixture(&rs, None, d.path()).unwrap();
        let each = all.by_region();
        assert_eq!(each.iter().map(|(id, c)| (id.as_str(), c.shapes.len())).collect::<Vec<_>>(), [("a", 2), ("b", 1)]);
        // Its shapes' outlines and grids are the whole coverage's, not copies (#619: the agent held the
        // world's twice, 8 GB).
        let shared = |c: &Coverage| {
            c.shapes
                .iter()
                .map(|s| (std::sync::Arc::as_ptr(&s.rings), std::sync::Arc::as_ptr(&s.grid)))
                .collect::<Vec<_>>()
        };
        assert_eq!(each.iter().flat_map(|(_, c)| shared(c)).collect::<Vec<_>>(), shared(&all));
        // The same as made from each recipe alone.
        for (r, (_, c)) in rs.iter().zip(&each) {
            let alone = Coverage::fixture(std::slice::from_ref(r), None, d.path()).unwrap();
            let b = [190_000_000, 190_000_000, 420_000_000, 420_000_000];
            assert_eq!(c.fingerprint(b), alone.fingerprint(b));
            assert_eq!(c.contains([200_000_000, 200_000_000]), alone.contains([200_000_000, 200_000_000]));
        }
    }

    #[test]
    fn a_shapes_kept_answers_are_its_answers() {
        // (Its fingerprints and ways' answers kept, `Memo`: the same as one made afresh gives,
        // shared by its clones, and each question its own.)
        let b = |w: f64, s: f64, e: f64, n: f64| [e7(w, s)[0], e7(w, s)[1], e7(e, n)[0], e7(e, n)[1]];
        let ring = || vec![vec![e7(0.0, 50.0), e7(1.0, 50.0), e7(1.0, 51.0), e7(0.0, 51.0)]];
        let kept = Shape::new("r: poly:x".into(), ring(), 1000.0);
        let clone = kept.clone();
        let boxes =
            [b(0.2, 49.9, 0.4, 50.1), b(0.4, 50.4, 0.6, 50.6), b(2.0, 50.4, 2.2, 50.6), b(0.9, 50.9, 1.1, 51.1)];
        for bx in boxes {
            let fresh = Shape::new("r: poly:x".into(), ring(), 1000.0).fingerprint_made(bx);
            assert_eq!(kept.fingerprint(bx), fresh);
            assert_eq!(clone.fingerprint(bx), fresh, "a clone's, kept by the first");
            assert_eq!(kept.fingerprint(bx), fresh, "asked again");
        }
        // (The box its box misses told at once, not kept.)
        assert_eq!(kept.memo.lock().unwrap().fingerprints.len(), 3);
        // A way's points: in, out (its box apart: not kept), and one asked again by its digest.
        let (inside, outside) = ([7u8; 32], [8u8; 32]);
        let never = || -> std::vec::IntoIter<[i32; 2]> { panic!("not asked: kept, or its box misses the shape's") };
        assert!(kept.touches_way(&inside, b(0.5, 50.5, 0.6, 50.6), || vec![e7(0.5, 50.5), e7(0.6, 50.6)].into_iter()));
        assert!(
            !kept.touches_way(&outside, b(-0.5, 49.5, 0.5, 50.5), || vec![e7(-0.5, 50.5), e7(0.5, 49.5)].into_iter())
        );
        assert!(!kept.touches_way(&outside, b(3.0, 50.5, 3.1, 50.6), never));
        assert!(clone.touches_way(&inside, b(0.5, 50.5, 0.6, 50.6), never));
        assert_eq!(kept.memo.lock().unwrap().ways.len(), 2);
    }

    #[test]
    fn the_memos_together_stay_under_their_cap() {
        // (Every shape's memo counts toward one budget: past its cap, all start again. A budget of
        // this test's own, so no other test's memos are emptied.)
        let budget: &'static Budget =
            Box::leak(Box::new(Budget { cap: 1000, bytes: Default::default(), gen: Default::default() }));
        let b = |w: f64, s: f64, e: f64, n: f64| [e7(w, s)[0], e7(w, s)[1], e7(e, n)[0], e7(e, n)[1]];
        let ring = |x: f64| vec![vec![e7(x, 50.0), e7(x + 1.0, 50.0), e7(x + 1.0, 51.0), e7(x, 51.0)]];
        let shape = |x: f64| {
            let s = Shape::new("a".into(), ring(x), 0.0);
            s.memo.lock().unwrap().budget = budget;
            s
        };
        let (one, two) = (shape(0.0), shape(5.0));
        let f1 = one.fingerprint(b(0.2, 49.9, 0.4, 50.1));
        two.fingerprint(b(5.2, 49.9, 5.4, 50.1));
        let held = budget.bytes.load(std::sync::atomic::Ordering::SeqCst);
        assert!(held > 0 && held < budget.cap && one.memo.lock().unwrap().current());
        // Past the cap: a new generation; the other's answers are stale, none.
        let mut i = 0.0;
        while two.memo.lock().unwrap().gen == 0 {
            two.fingerprint(b(5.2 + i, 49.9, 5.3 + i, 50.1));
            i += 0.01;
        }
        assert!(budget.bytes.load(std::sync::atomic::Ordering::SeqCst) <= budget.cap);
        assert!(!one.memo.lock().unwrap().current(), "emptied as it next answers");
        assert_eq!(one.fingerprint(b(0.2, 49.9, 0.4, 50.1)), f1, "worked out again, the same");
        assert!(one.memo.lock().unwrap().current() && one.memo.lock().unwrap().fingerprints.len() == 1);
        drop(one);
        assert!(budget.bytes.load(std::sync::atomic::Ordering::SeqCst) < budget.cap);
    }

    #[test]
    fn a_threads_edge_list_is_given_empty_and_kept_and_a_call_inside_one_has_its_own() {
        let outer = with_edges(|e| {
            assert!(e.is_empty());
            e.extend([[1, 2, 3, 4]; 1000]);
            // (A fingerprint asked while one is worked out: a list of its own, the outer one whole.)
            let inner = with_edges(|i| {
                assert!(i.is_empty());
                i.push([5, 6, 7, 8]);
                i.len()
            });
            (inner, e.len())
        });
        assert_eq!(outer, (1, 1000));
        with_edges(|e| assert!(e.is_empty() && e.capacity() >= 1000, "given again empty, its room kept"));
        // (A list past `EDGES_KEPT` is let go of down to it.)
        with_edges(|e| e.extend(std::iter::repeat_n([0; 4], EDGES_KEPT + 1)));
        with_edges(|e| assert!(e.capacity() <= EDGES_KEPT, "{}", e.capacity()));
    }

    #[test]
    fn fingerprints_see_only_their_box() {
        let b = |w: f64, s: f64, e: f64, n: f64| [e7(w, s)[0], e7(w, s)[1], e7(e, n)[0], e7(e, n)[1]];
        let quad = |south: f64, north: f64| vec![vec![e7(0.0, south), e7(1.0, south), e7(1.0, north), e7(0.0, north)]];
        let fp = |rings: Vec<Vec<[i32; 2]>>, bx: [i32; 4]| {
            Coverage { shapes: vec![Shape::new("r: poly:x".into(), rings, 0.0)], ..Default::default() }.fingerprint(bx)
        };
        // A box across the south edge.
        let across = b(0.2, 49.9, 0.4, 50.1);
        let f0 = fp(quad(50.0, 51.0), across);
        assert!(!f0.is_empty());
        assert_eq!(fp(quad(50.0, 51.3), across), f0, "the north edge moved, far from the box");
        assert_ne!(fp(quad(50.05, 51.0), across), f0, "the south edge moved through the box");
        // A box wholly inside: covered, whatever the edges far away do; wholly outside: nothing.
        let inner = b(0.4, 50.4, 0.6, 50.6);
        assert!(!fp(quad(50.0, 51.0), inner).is_empty());
        assert_eq!(fp(quad(50.0, 51.0), inner), fp(quad(49.0, 52.0), inner));
        assert_eq!(fp(quad(50.0, 51.0), b(2.0, 50.4, 2.2, 50.6)), "");
        // Same geometry from another region or entry: the same fingerprint.
        let two = Coverage {
            shapes: vec![
                Shape::new("a: poly:x".into(), quad(50.0, 51.0), 0.0),
                Shape::new("b: osm:1".into(), quad(50.0, 51.0), 0.0),
            ],
            ..Default::default()
        };
        assert_eq!(two.fingerprint(across), f0);
        // The buffer: an edge 0.5 km outside the box is within a 1 km buffer of it.
        let near = b(0.2, 49.9, 0.4, 49.995);
        let buffered = |south: f64| {
            Coverage { shapes: vec![Shape::new("o".into(), quad(south, 51.0), 1000.0)], ..Default::default() }
                .fingerprint(near)
        };
        assert_ne!(buffered(50.0), buffered(50.001), "the edge moved within the buffer's reach");
    }

    #[test]
    fn a_line_through_a_vertex_crosses_once() {
        // The review's case: from (0, -5) up to (0, 5), through the vertex (0, 0) of a ring
        // ...(-1, 1) -> (0, 0) -> (1, 1)...: one crossing; a ring touching the line there, none.
        let (p1, p2) = ([0, -5], [0, 5]);
        let through = [segments_cross(p1, p2, [-1, 1], [0, 0]), segments_cross(p1, p2, [0, 0], [1, 1])];
        assert_eq!(through.iter().filter(|&&c| c).count(), 1);
        let touching = [segments_cross(p1, p2, [-1, 1], [0, 0]), segments_cross(p1, p2, [0, 0], [-1, -1])];
        assert_eq!(touching.iter().filter(|&&c| c).count(), 0);
        // And the same along a slanted line.
        let (p1, p2) = ([-5, -5], [5, 5]);
        let through = [segments_cross(p1, p2, [-2, 2], [0, 0]), segments_cross(p1, p2, [0, 0], [2, -2])];
        assert_eq!(through.iter().filter(|&&c| c).count(), 1);
    }

    #[test]
    fn a_ring_held_twice_isnt_the_ring() {
        let b = |w: f64, s: f64, e: f64, n: f64| [e7(w, s)[0], e7(w, s)[1], e7(e, n)[0], e7(e, n)[1]];
        let quad = vec![e7(0.0, 50.0), e7(1.0, 50.0), e7(1.0, 51.0), e7(0.0, 51.0)];
        let once = Coverage { shapes: vec![Shape::new("a".into(), vec![quad.clone()], 0.0)], ..Default::default() };
        let twice =
            Coverage { shapes: vec![Shape::new("a".into(), vec![quad.clone(), quad], 0.0)], ..Default::default() };
        // A box across the south edge, its corner outside: under even-odd the doubled ring covers
        // nothing, so the fingerprints must differ.
        let across = b(0.2, 49.9, 0.4, 50.1);
        assert!(twice.shapes[0].contains(e7(0.3, 50.05)) != once.shapes[0].contains(e7(0.3, 50.05)));
        assert_ne!(once.fingerprint(across), twice.fingerprint(across));
    }

    #[test]
    fn boxes_meet_exactly() {
        let b = |w: f64, s: f64, e: f64, n: f64| [e7(w, s)[0], e7(w, s)[1], e7(e, n)[0], e7(e, n)[1]];
        // Singapore-sized (0.4° × 0.2°), between the points an 8×8 sample of a z6 tile would test.
        let small =
            Shape::new("s".into(), vec![vec![e7(103.6, 1.2), e7(104.0, 1.2), e7(104.0, 1.4), e7(103.6, 1.4)]], 0.0);
        assert!(small.meets_rect(b(101.25, 0.0, 106.875, 5.6)));
        assert!(!small.meets_rect(b(104.1, 1.0, 105.0, 2.0)));
        // A box wholly inside a big shape, no edge near it; one wholly in its hole.
        let big = Shape::new("b".into(), shape_rings(), 0.0);
        assert!(big.meets_rect(b(-2.45, 54.98, -2.35, 55.02)));
        assert!(!big.meets_rect(b(-2.05, 54.98, -2.0, 55.02)));
        // Every box agrees with points: a box meets the shape when a point inside it is inside, and
        // a box with none of a fine lattice inside and no edge near is outside.
        for i in 0..60 {
            for j in 0..40 {
                let (x, y) = (-3.2 + i as f64 * 0.04, 54.3 + j as f64 * 0.035);
                let r = b(x, y, x + 0.03, y + 0.02);
                let any =
                    (0..=6).any(|a| (0..=4).any(|c| big.contains(e7(x + a as f64 * 0.005, y + c as f64 * 0.005))));
                if any {
                    assert!(big.meets_rect(r), "box at {x},{y}");
                }
            }
        }
        // A thin strip crossing a box with no vertex in it and no corner inside.
        let strip =
            Shape::new("t".into(), vec![vec![e7(0.0, 10.0), e7(2.0, 10.0), e7(2.0, 10.001), e7(0.0, 10.001)]], 0.0);
        assert!(strip.meets_rect(b(0.9, 9.9, 1.1, 10.1)));
        assert!(!strip.meets_rect(b(0.9, 10.01, 1.1, 10.1)));
        // The buffer: 1 km around an osm: outline.
        let buffered =
            Shape::new("o".into(), vec![vec![e7(0.0, 50.0), e7(1.0, 50.0), e7(1.0, 51.0), e7(0.0, 51.0)]], 1000.0);
        assert!(buffered.meets_rect(b(1.008, 50.5, 1.02, 50.6)));
        assert!(!buffered.meets_rect(b(1.03, 50.5, 1.04, 50.6)));
    }

    #[test]
    fn shapes_at_points_and_boxes() {
        let b = |w: f64, s: f64, e: f64, n: f64| [e7(w, s)[0], e7(w, s)[1], e7(e, n)[0], e7(e, n)[1]];
        let square = |x: f64| vec![vec![e7(x, 50.0), e7(x + 1.0, 50.0), e7(x + 1.0, 51.0), e7(x, 51.0)]];
        // Two shapes side by side, the second overlapping the first's east edge.
        let c = Coverage {
            shapes: vec![Shape::new("a".into(), square(0.0), 1000.0), Shape::new("b".into(), square(0.9), 0.0)],
            ..Default::default()
        };
        assert_eq!(c.shape_at(e7(0.5, 50.5)), Some(0));
        assert_eq!(c.shape_at(e7(0.95, 50.5)), Some(0), "in both: the first");
        assert_eq!(c.shape_at(e7(1.5, 50.5)), Some(1));
        assert_eq!(c.shape_at(e7(3.0, 50.5)), None);
        // Within the first's buffer but inside the second: the second's (its outline before any
        // buffer); within the first's buffer only: the first's.
        assert_eq!(c.shape_at(e7(1.005, 50.5)), Some(1));
        assert_eq!(c.shape_at(e7(0.5, 51.005)), Some(0));
        assert_eq!(c.shape_at(e7(0.5, 51.02)), None);
        // A box there likewise: in the second's outline, the first's buffer no matter.
        assert_eq!(c.box_shape(b(1.002, 50.4, 1.008, 50.6)), Some(1));
        // A box wholly inside the first, far from its edges: every point of it the first's.
        assert!(c.shapes[0].covers_rect(b(0.4, 50.4, 0.6, 50.6)));
        assert_eq!(c.box_shape(b(0.4, 50.4, 0.6, 50.6)), Some(0));
        // Near an edge (within the buffer), across one, or where the first meets it first: asked
        // point by point.
        assert!(!c.shapes[0].covers_rect(b(0.4, 50.4, 0.995, 50.6)));
        assert_eq!(c.box_shape(b(0.95, 50.4, 1.5, 50.6)), None);
        assert_eq!(c.box_shape(b(1.3, 50.4, 1.6, 50.6)), Some(1));
        assert_eq!(c.box_shape(b(3.0, 50.4, 3.2, 50.6)), None);
        // Every point of a box box_shape answers for has that shape.
        for (w, e) in [(0.4, 0.6), (1.002, 1.008), (1.3, 1.6)] {
            let s = c.box_shape(b(w, 50.4, e, 50.6)).unwrap();
            for k in 0..=10 {
                let x = w + (e - w) * k as f64 / 10.0;
                assert_eq!(c.shape_at(e7(x, 50.4 + 0.02 * k as f64)), Some(s), "{x}");
            }
        }
        // The key of a box: its shapes in order, with their countries; the order matters.
        let mut c2 = c.clone();
        c2.shapes.swap(0, 1);
        let near = b(0.95, 50.4, 1.0, 50.6);
        assert_ne!(c.shapes_key(near), c2.shapes_key(near));
        assert_eq!(c.fingerprint(near), c2.fingerprint(near), "fingerprint misses the order");
        c2.shapes[0].country = "FR".into();
        assert_ne!(c2.shapes_key(near), {
            let mut c3 = c2.clone();
            c3.shapes[0].country = "MC".into();
            c3.shapes_key(near)
        });
        assert_eq!(c.shapes_key(b(3.0, 50.4, 3.2, 50.6)), "");
    }

    /// A region's water (#468): held (`contains`, `touches`, the fingerprint), no target
    /// (`meets_rect`, `meets_box`) but the depth's; kept with its mark.
    #[test]
    fn a_regions_water_is_held_but_no_target() {
        let sq = |x0: f64, x1: f64| vec![vec![e7(x0, 50.0), e7(x1, 50.0), e7(x1, 51.0), e7(x0, 51.0)]];
        let land = Shape::new("r: x".into(), sq(0.0, 1.0), 0.0);
        let mut sea = Shape::new("r: x (water)".into(), sq(1.0, 2.0), 0.0);
        sea.water = true;
        let c = Coverage { shapes: vec![land.clone(), sea], depth_only: Vec::new() };
        let r = |x: f64| [e7(x, 50.5)[0], e7(x, 50.5)[1], e7(x + 0.1, 50.5)[0], e7(x, 50.6)[1]];
        assert!(c.meets_rect(r(0.4)) && c.meets_rect_depth(r(0.4)));
        assert!(!c.meets_rect(r(1.4)) && c.meets_rect_depth(r(1.4)) && c.contains(e7(1.5, 50.5)));
        assert!(!c.meets_box(r(1.4)) && Asking::new(&c).touches(&[e7(1.5, 50.5)]));
        let alone = Coverage { shapes: vec![land], depth_only: Vec::new() };
        assert_ne!(c.fingerprint(r(1.4)), alone.fingerprint(r(1.4)));
        let back = kept_back(&c).unwrap();
        assert_eq!(back.shapes.iter().map(|s| s.water).collect::<Vec<_>>(), vec![false, true]);
        assert!(!back.meets_rect(r(1.4)) && back.meets_rect_depth(r(1.4)));
    }

    /// Task #1595 review: a kept coverage is named by the answering code that built its grids and
    /// edge trees (`ANSWERING`) beside its version and format, so a file built by other answering
    /// code (another `Shape::new`) is another file, never read for this code's answers; its format
    /// still read from its name (`kept_newer`).
    #[test]
    fn a_kept_coverage_is_named_by_its_answering_code() {
        assert_eq!(kept_name("v"), kept_name_by("v", ANSWERING));
        assert_ne!(kept_name_by("v", ANSWERING), kept_name_by("v", "another"));
        assert_ne!(kept_name_by("v", ANSWERING), kept_name_by("w", ANSWERING));
        let format = String::from_utf8_lossy(KEPT_MAGIC).to_ascii_lowercase();
        assert!(kept_name_by("v", "another").ends_with(&format!(".{format}.cov")));
        assert!(!kept_newer(&kept_name_by("v", "another")));
        let next = format!("0123456789abcdef.rdcov{}.cov", u32::from_str_radix(&format[5..], 10).unwrap() + 1);
        assert!(kept_newer(&next));
    }

    /// A kept coverage that isn't a coverage's is not read: an edge from a ring's closing point (to
    /// the next ring's first), a ring not closed, a ring ending past the points, a listed cell of no
    /// edges, a rank not the listed cells', an edge tree's run past the points or from a closing
    /// point, a level not its FAN of the one below.
    #[test]
    fn a_kept_coverage_not_a_coverages_is_not_read() {
        let sq = |x: f64| vec![e7(x, 0.0), e7(x + 1.0, 0.0), e7(x + 1.0, 1.0), e7(x, 1.0)];
        let good = Coverage { shapes: vec![Shape::new("a".into(), vec![sq(0.0), sq(2.0)], 0.0)], ..Default::default() };
        let back = kept_back(&good).unwrap();
        let (a, b) = (&back.shapes[0], &good.shapes[0]);
        assert!(a.rings == b.rings && a.grid == b.grid && a.tree == b.tree);
        let broken = |f: &dyn Fn(&mut Shape)| {
            let mut c = good.clone();
            f(&mut c.shapes[0]);
            kept_back(&c).is_none()
        };
        fn grid(s: &mut Shape) -> &mut Grid {
            std::sync::Arc::make_mut(&mut s.grid)
        }
        fn rings(s: &mut Shape) -> &mut Rings {
            std::sync::Arc::make_mut(&mut s.rings)
        }
        fn tree(s: &mut Shape) -> &mut EdgeTree {
            std::sync::Arc::make_mut(&mut s.tree)
        }
        assert!(broken(&|s| grid(s).edges.edit(|v| *v.last_mut().unwrap() = 4)));
        assert!(broken(&|s| rings(s).points.edit(|v| v[4] = e7(5.0, 5.0))));
        // (A ring's end past the points, the next ring's before it: refused, not read past them.)
        assert!(broken(&|s| rings(s).starts.edit(|v| v[1] = 20)));
        assert!(broken(&|s| {
            let g = grid(s);
            let c = (0..g.nx * g.ny).find(|&c| !bit(&g.listed, c)).unwrap();
            g.listed.edit(|v| v[c / 64] |= 1 << (c % 64));
        }));
        assert!(broken(&|s| grid(s).rank.edit(|v| *v.last_mut().unwrap() += 1)));
        assert!(broken(&|s| tree(s).first.edit(|v| v[0] = 9)));
        assert!(broken(&|s| tree(s).first.edit(|v| v[0] = 4)));
        assert!(broken(&|s| tree(s).count.edit(|v| v[0] = 0)));
        assert!(broken(&|s| tree(s).levels.push(Slab::default())));
        assert!(!broken(&|_| ()));
    }

    /// A coverage read in place (`from_kept`, task #1109) answers every question as the one made
    /// from its rings does, on a real-shaped one (a buffered coast with a hole, small outlines
    /// besides, water, a region of water alone): its digest and version, which shape holds a point,
    /// whether a box meets or is covered, the fingerprints and shapes' keys of tiles from z6 to z12,
    /// the z6 tiles near it; and holds none of its arrays of its own.
    #[test]
    fn a_coverage_read_in_place_answers_as_the_one_made() {
        let coast: Vec<[i32; 2]> = (0..20_000)
            .map(|i| {
                let t = i as f64 / 20_000.0 * std::f64::consts::TAU;
                let r = 4.0 + 0.3 * (t * 97.0).dsin() + 0.1 * (t * 1_301.0).dsin();
                e7(10.0 + r * t.dcos(), 50.0 + r * 0.6 * t.dsin())
            })
            .collect();
        let mut shapes =
            vec![Shape::new("r: osm:1".into(), vec![coast, fixture_circle(10.0, 50.0, 30.0)], OSM_BUFFER_M)];
        shapes[0].country = "DE".into();
        let mut sea = Shape::new("r: osm:1 (water)".into(), vec![fixture_circle(16.0, 50.0, 150.0)], 0.0);
        sea.water = true;
        shapes.push(sea);
        for k in 0..40 {
            let (x, y) = (2.0 + (k % 8) as f64 * 0.7, 46.0 + (k / 8) as f64 * 0.9);
            shapes.push(Shape::new(format!("r{k}: place"), vec![fixture_circle(x, y, 25.0)], 0.0));
        }
        let made = Coverage {
            shapes,
            depth_only: vec![Shape::new("zone: x".into(), vec![fixture_circle(20.0, 45.0, 200.0)], 0.0)],
        };
        let read = kept_back(&made).unwrap();
        assert!(read.shapes.iter().chain(&read.depth_only).all(|s| own_bytes(s) == 0), "its arrays the file's");
        assert!(made.shapes.iter().all(|s| own_bytes(s) > 0));
        assert_eq!((read.digest(), read.version()), (made.digest(), made.version()));
        for (a, b) in made.shapes.iter().chain(&made.depth_only).zip(read.shapes.iter().chain(&read.depth_only)) {
            assert!(a.rings == b.rings && a.grid == b.grid && a.tree == b.tree && a.bbox == b.bbox);
            assert_eq!((&a.source, &a.country, a.buffer_m, a.water), (&b.source, &b.country, b.buffer_m, b.water));
        }
        let mut n = 0;
        for i in 0..4_000u32 {
            let p = e7(1.0 + (i % 80) as f64 * 0.25 + 0.013, 43.0 + (i / 80) as f64 * 0.25 + 0.007);
            assert_eq!(made.shape_at(p), read.shape_at(p), "{p:?}");
            assert_eq!(made.contains(p), read.contains(p), "{p:?}");
            n += made.contains(p) as usize;
        }
        assert!(n > 500, "{n} points inside");
        for z in [6u8, 8, 10, 12] {
            let [x0, x1, y0, y1] = roadcore::geo::tile_range(z, [0.0, 42.0, 26.0, 56.0]);
            let step = ((x1 - x0) / 24).max(1) as usize;
            for x in (x0..=x1).step_by(step) {
                for y in (y0..=y1).step_by(step) {
                    let b = roadcore::geo::grown_e7(z, x, y, 0.0);
                    assert_eq!(made.fingerprint(b), read.fingerprint(b), "{z}/{x}/{y}");
                    assert_eq!(made.shapes_key(b), read.shapes_key(b), "{z}/{x}/{y}");
                    assert_eq!(made.box_shape(b), read.box_shape(b), "{z}/{x}/{y}");
                    assert_eq!(
                        (made.meets_rect(b), made.meets_rect_depth(b), made.meets_box(b)),
                        (read.meets_rect(b), read.meets_rect_depth(b), read.meets_box(b)),
                        "{z}/{x}/{y}"
                    );
                }
            }
        }
        assert_eq!(coverage_tiles_made(&made), coverage_tiles_made(&read));
    }

    /// A coverage's read bound (`Coverage::read_peak_mb`, tasks #639 and #1109): the memos' cap and
    /// what reading one shape holds in passing, its shapes' arrays left out (the file's pages, the
    /// file cache's), far under the file; and a file cut short isn't read.
    #[test]
    fn the_read_bound_is_what_reading_in_place_holds() {
        let coast: Vec<[i32; 2]> = (0..300_000)
            .map(|i| {
                let t = i as f64 / 300_000.0 * std::f64::consts::TAU;
                let r = 4.0 + 0.3 * (t * 997.0).dsin() + 0.1 * (t * 13_001.0).dsin();
                e7(10.0 + r * t.dcos(), 50.0 + r * 0.6 * t.dsin())
            })
            .collect();
        let mut shapes = vec![Shape::new("r: osm:1".into(), vec![coast], OSM_BUFFER_M)];
        for k in 0..200 {
            let (x, y) = (-5.0 + (k % 20) as f64, 40.0 + (k / 20) as f64);
            shapes.push(Shape::new(format!("r{k}: place"), vec![fixture_circle(x, y, 20.0)], 0.0));
        }
        let made = Coverage { shapes, depth_only: Vec::new() };
        let k = kept_bytes(&made);
        let c = read_kept(&k).unwrap();
        // Cut short anywhere, or with a byte past its end: not read.
        assert!(read_kept(&k[..k.len() - 1]).is_none());
        assert!(read_kept(&[&k[..], &[0][..]].concat()).is_none());
        // Held of its own: the memos' cap, the shapes' (their structs, sources and countries), and
        // the coast's closing points marked as it's read.
        let mb = c.read_peak_mb();
        assert!(c.shapes.iter().all(|s| own_bytes(s) == 0));
        assert!(mb << 20 >= MEMO_CAP as u64 + 300_001 / 8 + c.shapes.iter().map(Shape::held_bytes).sum::<u64>());
        assert_eq!(mb, made.read_peak_mb(), "by the coverage, however it's held");
        assert!(mb < (MEMO_CAP >> 20) as u64 + 2 && k.len() > 20 << 20, "{mb} MB, the file {} B", k.len());
    }
}
