//! A z6 tile folder's arrays (ways.bin, verts.bin and the per-vertex and per-sample arrays the z6 tile's
//! steps write) as its base pack (docs/formats.md "Base pack").

use crate::summary::Summary;
use crate::tile::TileId;
use anyhow::{ensure, Result};
use rayon::prelude::*;
use roadcore::elev;
use roadcore::scenic::{ch, Sample};
use roadcore::{class, Array, WayRec, Ways};
use std::collections::BTreeMap;
use std::io::Write;
use std::ops::Range;
use std::path::Path;
use store::sect::SectWriter;

/// A z6 tile folder's arrays, memory-mapped.
pub struct Legacy {
    pub ways: Ways,
    pub strings: Vec<String>,
    pub elev: elev::Stored,
    pub raw: Array<f32>,
    pub grade: Array<u8>,
    pub src: Array<u8>,
    pub scenic: Option<Array<[u8; ch::N]>>,
    pub drape: Option<Array<i16>>,
    pub samples: Array<Sample>,
    pub samplech: Array<[u8; ch::N]>,
    /// (OSM way id, route relation id) of rail tracks, sorted by way id.
    pub rail_rels: Vec<(i64, i64)>,
}

impl Legacy {
    pub fn open(dir: &Path) -> Result<Self> {
        let ways = Ways::open(dir)?;
        let nv = ways.verts().len();
        let a = |n: &str| -> Result<Array<u8>> { Array::open(&dir.join(n)) };
        let s = Legacy {
            strings: roadcore::read_strings(dir)?,
            elev: elev::Stored::open(dir)?,
            raw: Array::open(&dir.join("elev.f32"))?,
            grade: a("grade.u8")?,
            src: a("src.u8")?,
            scenic: Array::open(&dir.join("scenic.u8")).ok().filter(|x: &Array<[u8; ch::N]>| x.get().len() == nv),
            drape: Array::open(&dir.join("vterrain.i16")).ok().filter(|x: &Array<i16>| x.get().len() == nv),
            samples: Array::open(&dir.join("samples.bin"))?,
            samplech: Array::open(&dir.join("samples.ch.u8"))?,
            rail_rels: std::fs::read(dir.join("rail-rels.bin"))
                .map(|b| {
                    b.chunks_exact(16)
                        .map(|c| {
                            (
                                i64::from_le_bytes(c[..8].try_into().unwrap()),
                                i64::from_le_bytes(c[8..].try_into().unwrap()),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
            ways,
        };
        ensure!(
            s.elev.get().len() == nv && s.raw.get().len() == nv && s.grade.get().len() == nv && s.src.get().len() == nv,
            "per-vertex arrays out of step with verts.bin"
        );
        ensure!(s.samples.get().len() == s.samplech.get().len(), "samples.ch.u8 out of step with samples.bin");
        Ok(s)
    }

    pub fn first_vertex(&self, w: &WayRec) -> [i32; 2] {
        self.ways.verts()[w.vstart as usize]
    }

    /// The way's vertex range.
    pub fn range(w: &WayRec) -> std::ops::Range<usize> {
        w.vstart as usize..(w.vstart + w.vcount as u64) as usize
    }

    /// Every way's z6 tile (z6 tile of its first vertex), and the ways of each z6 tile in base-pack order:
    /// by the z9 tile of the first vertex, then the folder's (Morton) order.
    pub fn units(&self) -> BTreeMap<TileId, Vec<u32>> {
        let ways = self.ways.ways();
        let keyed: Vec<(TileId, u64, u32)> = ways
            .par_iter()
            .enumerate()
            .map(|(i, w)| {
                let p = self.first_vertex(w);
                let u = TileId::of_point(6, p);
                let z9 = TileId::of_point(9, p).key();
                (u, z9, i as u32)
            })
            .collect();
        let mut by: BTreeMap<TileId, Vec<(u64, u32)>> = BTreeMap::new();
        for (u, z9, i) in keyed {
            by.entry(u).or_default().push((z9, i));
        }
        by.into_iter()
            .map(|(u, mut v)| {
                v.sort_unstable();
                (u, v.into_iter().map(|x| x.1).collect())
            })
            .collect()
    }
}

/// Little-endian bytes of a slice of plain records.
pub fn bytes<T: bytemuck::Pod>(v: &[T]) -> &[u8] {
    bytemuck::cast_slice(v)
}

pub use roadcore::sections::{RailRel, RoadRec, Sub9};

/// Writes z6 tile `unit`'s base pack at `path` (a sectioned file, store::sect) from the folder's
/// ways `idx` (in base-pack order). Its per-vertex and per-sample sections are streamed from the
/// folder's arrays (memory-mapped) a way at a time: what it holds is per way (its record, strings,
/// z9 sub-tile, rail relation and its run of samples), never a copy of the tile's vertices or
/// samples (built whole, a dense z6 tile's 164M vertices had held 9.6 GB).
pub fn write_base(lg: &Legacy, unit: TileId, idx: &[u32], built: &str, path: &Path) -> Result<()> {
    let all = lg.ways.ways();
    let verts = lg.ways.verts();
    let elev = lg.elev.get();
    let samples = lg.samples.get();
    // Per way, in base-pack order: its record (renumbered: its vertices, its strings), its z9
    // sub-tile, rail relation and run of samples (the folder's are grouped by way, in the folder's
    // way order), and what the meta sums of it.
    let mut strings: Vec<&str> = vec![""];
    let mut sid: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut local_str = |g: u32| -> u32 {
        if g == 0 {
            return 0;
        }
        *sid.entry(g).or_insert_with(|| {
            strings.push(lg.strings[g as usize].as_str());
            (strings.len() - 1) as u32
        })
    };
    let mut ways: Vec<WayRec> = Vec::with_capacity(idx.len());
    let mut sub9: Vec<Sub9> = Vec::new();
    let mut rail: Vec<RailRel> = Vec::new();
    let mut sruns: Vec<Range<usize>> = Vec::with_capacity(idx.len());
    let mut summary = Summary::default();
    let mut nv = 0u64;
    for (li, &gi) in idx.iter().enumerate() {
        let w = &all[gi as usize];
        let r = Legacy::range(w);
        let mut nw = *w;
        nw.vstart = nv;
        nw.name = local_str(w.name);
        nw.ref_ = local_str(w.ref_);
        nw.surface = local_str(w.surface);
        nw.route = local_str(w.route);
        nv += w.vcount as u64;
        let e = &mut summary.extent;
        for p in &verts[r.clone()] {
            *e = [e[0].min(p[0]), e[1].min(p[1]), e[2].max(p[0]), e[3].max(p[1])];
        }
        summary.add_way(&nw, &verts[r.clone()], elev.slice(r));
        let z9 = TileId::of_point(9, verts[w.vstart as usize]).key();
        match sub9.last_mut() {
            Some(s) if s.key == z9 => s.count += 1,
            _ => sub9.push(Sub9 { key: z9, first: li as u32, count: 1 }),
        }
        if class::is_rail(w.class) {
            if let Ok(k) = lg.rail_rels.binary_search_by_key(&w.id, |x| x.0) {
                let rel = lg.rail_rels[k].1 as u64;
                rail.push(RailRel { way: li as u32, rel_lo: rel as u32, rel_hi: (rel >> 32) as u32, _pad: 0 });
            }
        }
        sruns.push(samples.partition_point(|s| s.way < gi)..samples.partition_point(|s| s.way <= gi));
        ways.push(nw);
    }
    (summary.ways, summary.vertices) = (ways.len() as u64, nv);
    let mut sb = strings.join("\n");
    sb.push('\n');
    let meta = serde_json::json!({
        "fmt": 1,
        // ("unit": the base pack's stored key for its z6 tile, kept: meta of every base pack on the NAS.)
        "unit": unit.slash(),
        "ways": ways.len(),
        "verts": nv,
        "samples": sruns.iter().map(Range::len).sum::<usize>(),
        "extent": summary.extent,
        "source": built,
        "scenic": lg.scenic.is_some(),
        "drape": lg.drape.is_some(),
        "summary": summary,
    });
    let mut w = SectWriter::create(path, meta)?;
    let vranges = || idx.iter().map(|&gi| Legacy::range(&all[gi as usize]));
    w.add_pod("ways", &ways)?;
    streamed(&mut w, "verts", vranges().map(|r| bytes(&verts[r])))?;
    streamed(&mut w, "elevu", vranges().map(|r| bytes(elev.slice(r).0)))?;
    streamed(&mut w, "raw", vranges().map(|r| bytes(&lg.raw.get()[r])))?;
    streamed(&mut w, "grade", vranges().map(|r| &lg.grade.get()[r]))?;
    streamed(&mut w, "src", vranges().map(|r| &lg.src.get()[r]))?;
    w.add("strings", sb.as_bytes())?;
    // (Each sample renumbered to its way's place in the base pack.)
    w.add_with("samples", |s| {
        let mut run: Vec<Sample> = Vec::new();
        for (li, r) in sruns.iter().enumerate() {
            run.clear();
            run.extend(samples[r.clone()].iter().map(|&x| Sample { way: li as u32, ..x }));
            s.write_all(bytes(&run))?;
        }
        Ok(())
    })?;
    streamed(&mut w, "samplech", sruns.iter().map(|r| bytes(&lg.samplech.get()[r.clone()])))?;
    w.add_pod("sub9", &sub9)?;
    w.add_pod("rail", &rail)?;
    if let Some(a) = &lg.scenic {
        streamed(&mut w, "scenic", vranges().map(|r| bytes(&a.get()[r])))?;
    }
    if let Some(a) = &lg.drape {
        streamed(&mut w, "drape", vranges().map(|r| bytes(&a.get()[r])))?;
    }
    w.finish()?;
    Ok(())
}

/// A section of `w` written from `parts`, in order, as they come.
fn streamed<'a>(w: &mut SectWriter, name: &str, parts: impl Iterator<Item = &'a [u8]>) -> Result<()> {
    w.add_with(name, |s| {
        for p in parts {
            s.write_all(p)?;
        }
        Ok(())
    })
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use roadcore::sections;

    /// A z6 tile folder of `n` ways (each 1–6 vertices, every array written, a few rail tracks with
    /// relations, samples for most ways), in `dir`, as the z6 tile's steps leave it.
    fn folder(dir: &Path, n: usize) {
        let mut ways = Vec::new();
        let mut verts: Vec<[i32; 2]> = Vec::new();
        let mut samples: Vec<Sample> = Vec::new();
        let mut rels: Vec<(i64, i64)> = Vec::new();
        for i in 0..n {
            let vc = 1 + (i * 7) % 6;
            let (lon, lat) = (-50_000_000 + (i as i32 % 97) * 900_000, 450_000_000 + (i as i32 % 89) * 700_000);
            let class = if i % 11 == 0 { class::INTERCITY } else { class::PRIMARY };
            ways.push(WayRec {
                id: 1000 + i as i64,
                vstart: verts.len() as u64,
                vcount: vc as u32,
                name: (i % 5) as u32,
                ref_: (i % 3) as u32,
                route: (i % 4 == 1) as u32 * 4,
                class,
                rail: (i % 11 == 0) as u8 * 0b101,
                ..bytemuck::Zeroable::zeroed()
            });
            if i % 22 == 0 {
                rels.push((1000 + i as i64, (7i64 << 33) + i as i64));
            }
            verts.extend((0..vc).map(|k| [lon + k as i32 * 1_000, lat + k as i32 * 800]));
            if i % 4 != 3 {
                samples.extend((0..1 + i % 3).map(|k| Sample {
                    way: i as u32,
                    dist: k as f32 * 50.0,
                    lon,
                    lat,
                    eye: 1.5 + i as f32,
                    flags: (k % 2) as u8,
                    _pad: [0; 3],
                }));
            }
        }
        let nv = verts.len();
        let mut wb = roadcore::WAYS_MAGIC.to_vec();
        wb.extend_from_slice(&(ways.len() as u64).to_le_bytes());
        wb.extend_from_slice(bytes(&ways));
        let put = |name: &str, b: &[u8]| std::fs::write(dir.join(name), b).unwrap();
        put("ways.bin", &wb);
        put("verts.bin", bytes(&verts));
        put("strings.txt", b"\nA road\nB road\nC\nD street\nRoute 9");
        let el: Vec<u16> = (0..nv).map(|k| elev::to_u16((k as i32 * 37) % 30_000 - 2_000)).collect();
        put("final.u16", bytes(&el));
        put("elev.f32", bytes(&(0..nv).map(|k| k as f32 * 0.25).collect::<Vec<_>>()));
        put("grade.u8", &(0..nv).map(|k| (k % 251) as u8).collect::<Vec<_>>());
        put("src.u8", &(0..nv).map(|k| (k % 7) as u8).collect::<Vec<_>>());
        put("scenic.u8", &(0..nv * ch::N).map(|k| (k % 253) as u8).collect::<Vec<_>>());
        put("vterrain.i16", bytes(&(0..nv).map(|k| (k % 3000) as i16 - 100).collect::<Vec<_>>()));
        put("samples.bin", bytes(&samples));
        put("samples.ch.u8", &(0..samples.len() * ch::N).map(|k| (k % 241) as u8).collect::<Vec<_>>());
        put(
            "rail-rels.bin",
            &rels.iter().flat_map(|(a, b)| [a.to_le_bytes(), b.to_le_bytes()].concat()).collect::<Vec<_>>(),
        );
    }

    /// The base pack as the sections were built before they were streamed: each section whole, in
    /// memory (what `write_base` writes must be byte for byte the same).
    fn whole(lg: &Legacy, unit: TileId, idx: &[u32], built: &str, path: &Path) {
        let all = lg.ways.ways();
        let verts = lg.ways.verts();
        let mut strings: Vec<&str> = vec![""];
        let mut sid: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        let mut local_str = |g: u32| -> u32 {
            if g == 0 {
                return 0;
            }
            *sid.entry(g).or_insert_with(|| {
                strings.push(lg.strings[g as usize].as_str());
                (strings.len() - 1) as u32
            })
        };
        let (mut ways, mut v, mut el, mut raw, mut gr, mut src, mut sc, mut dr) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut ext = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let (mut sub9, mut rail): (Vec<Sub9>, Vec<RailRel>) = (Vec::new(), Vec::new());
        let samples = lg.samples.get();
        let schan = lg.samplech.get();
        let (mut ls, mut lc): (Vec<Sample>, Vec<[u8; ch::N]>) = (Vec::new(), Vec::new());
        for (li, &gi) in idx.iter().enumerate() {
            let w = &all[gi as usize];
            let r = Legacy::range(w);
            let mut nw = *w;
            nw.vstart = v.len() as u64;
            nw.name = local_str(w.name);
            nw.ref_ = local_str(w.ref_);
            nw.surface = local_str(w.surface);
            nw.route = local_str(w.route);
            for p in &verts[r.clone()] {
                ext = [ext[0].min(p[0]), ext[1].min(p[1]), ext[2].max(p[0]), ext[3].max(p[1])];
            }
            v.extend_from_slice(&verts[r.clone()]);
            let le = lg.elev.get().slice(r.clone());
            el.extend((0..le.len()).map(|i| elev::to_u16(le.dm(i))));
            raw.extend_from_slice(&lg.raw.get()[r.clone()]);
            gr.extend_from_slice(&lg.grade.get()[r.clone()]);
            src.extend_from_slice(&lg.src.get()[r.clone()]);
            sc.extend_from_slice(&lg.scenic.as_ref().unwrap().get()[r.clone()]);
            dr.extend_from_slice(&lg.drape.as_ref().unwrap().get()[r.clone()]);
            let z9 = TileId::of_point(9, verts[w.vstart as usize]).key();
            match sub9.last_mut() {
                Some(s) if s.key == z9 => s.count += 1,
                _ => sub9.push(Sub9 { key: z9, first: li as u32, count: 1 }),
            }
            if class::is_rail(w.class) {
                if let Ok(k) = lg.rail_rels.binary_search_by_key(&w.id, |x| x.0) {
                    let rel = lg.rail_rels[k].1 as u64;
                    rail.push(RailRel { way: li as u32, rel_lo: rel as u32, rel_hi: (rel >> 32) as u32, _pad: 0 });
                }
            }
            ways.push(nw);
            let (a, b) = (samples.partition_point(|s| s.way < gi), samples.partition_point(|s| s.way <= gi));
            for k in a..b {
                ls.push(Sample { way: li as u32, ..samples[k] });
                lc.push(schan[k]);
            }
        }
        let mut sb = strings.join("\n");
        sb.push('\n');
        let meta = serde_json::json!({
            "fmt": 1, "unit": unit.slash(), "ways": ways.len(), "verts": v.len(), "samples": ls.len(),
            "extent": ext, "source": built, "scenic": true, "drape": true,
            "summary": Summary::of(&ways, &v, elev::Elevs(&el)),
        });
        let mut w = SectWriter::create(path, meta).unwrap();
        for (n, b) in [
            ("ways", bytes(&ways)),
            ("verts", bytes(&v)),
            ("elevu", bytes(&el)),
            ("raw", bytes(&raw)),
            ("grade", &gr[..]),
            ("src", &src[..]),
            ("strings", sb.as_bytes()),
            ("samples", bytes(&ls)),
            ("samplech", bytes(&lc)),
            ("sub9", bytes(&sub9)),
            ("rail", bytes(&rail)),
            ("scenic", bytes(&sc)),
            ("drape", bytes(&dr)),
        ] {
            w.add(n, b).unwrap();
        }
        w.finish().unwrap();
    }

    /// The base pack streamed a way at a time is byte for byte the one built whole, for a tile's
    /// owned ways in base-pack order (not the folder's) and for a subset of them, and its sections
    /// read back as a base pack's (the rail relations, the sub-tiles, the samples renumbered).
    #[test]
    fn the_base_pack_streamed_is_the_one_built_whole() {
        let d = tempfile::tempdir().unwrap();
        folder(d.path(), 3000);
        let lg = Legacy::open(d.path()).unwrap();
        let u = TileId { z: 6, x: 23, y: 22 };
        let order: Vec<u32> = lg.units().into_values().flatten().collect();
        assert_eq!(order.len(), 3000);
        for (k, idx) in [order.clone(), order.iter().copied().filter(|i| i % 3 != 1).collect()].iter().enumerate() {
            let (a, b) = (d.path().join(format!("a{k}.sect")), d.path().join(format!("b{k}.sect")));
            write_base(&lg, u, idx, "pass:2026-09-28", &a).unwrap();
            whole(&lg, u, idx, "pass:2026-09-28", &b);
            assert!(std::fs::read(&a).unwrap() == std::fs::read(&b).unwrap(), "idx {k}: the same bytes");
            let r = store::sect::SectReader::open(store::range::MmapFile::open(&a).unwrap()).unwrap();
            let rail: Vec<RailRel> = r.read_pod("rail").unwrap();
            let sub9: Vec<sections::Sub9> = r.read_pod("sub9").unwrap();
            assert!(!rail.is_empty() && sub9.len() > 1, "{} rail, {} sub-tiles", rail.len(), sub9.len());
            let ls: Vec<Sample> = r.read_pod("samples").unwrap();
            assert!(ls.windows(2).all(|p| p[0].way <= p[1].way) && ls.last().unwrap().way < idx.len() as u32);
        }
    }
}
