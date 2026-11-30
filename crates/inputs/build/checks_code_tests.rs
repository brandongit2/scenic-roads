//! The checks' code digests (build/checks_code.rs, task #1467): a change to the code a unit's
//! checks compile to, in its module or anything it names (across modules and crates), moves its
//! digest, and nothing else does; the typed versions left are held to the code they cover.
#![cfg(test)]

use super::checks_code::{
    answering_code, answering_items, codes, coverage_change, resolution_code, rule_codes, stale_codes, World,
    ANSWERING_KEPT_OUT,
};
use std::collections::BTreeMap;
use std::path::Path;

/// A workspace as the inputs crate's: `inputs` (its gate's `mod.rs` with a registry naming the units
/// `a` and `b`, `gate`; `other`, `extra`, `conv` and `deep`, modules outside `src/inputs/`), a path
/// dependency `dep`, and a crate for each form a manifest names one by (`wsdep` the workspace's,
/// `tabled` by a table of its own, `unixdep` a target's, `real` renamed `renamed`, `patched` a
/// registry's the workspace patches to a path, `replaced` one it replaces by an ID spec with its source).
fn base() -> BTreeMap<&'static str, String> {
    let f = "pub fn f() -> u32 {\n    1\n}\n";
    [
        ("Cargo.toml", "[workspace]\nmembers = [\"inputs\", \"dep\"]\n\n[workspace.dependencies]\nwsdep = { path = \"wsdep\" }\n\n[patch.crates-io]\npatched = { path = \"patched\" }\n\n[replace]\n\"toy-registry#replaced:1.0.0\" = { path = \"replaced\" }\n".into()),
        (
            "inputs/Cargo.toml",
            "[package]\nname = \"inputs\"\n\n[dependencies]\ndep = { path = \"../dep\" }\nserde = \"1\"\nwsdep.workspace = true\nrenamed = { path = \"../real\", package = \"real\" } # (Its name in code.)\npatched = \"1\"\nreplaced = \"1\"\n\n[target.'cfg(unix)'.dependencies]\nunixdep = { path = \"../unixdep\" }\n\n[dependencies.tabled]\npath = \"../tabled\"\nfeatures = [\n    \"x\",\n]\n\n[dev-dependencies]\nnot_read = { path = \"../nowhere\" }\n".into(),
        ),
        ("inputs/src/lib.rs", "pub mod inputs;\npub mod other;\npub mod extra;\npub mod conv;\npub mod deep;\n".into()),
        (
            "inputs/src/other.rs",
            "pub fn helper() -> u32 {\n    1\n}\n\npub fn unused() -> u32 {\n    1\n}\n\npub fn deep() -> u32 {\n    5\n}\n\npub fn one() -> u32 {\n    1\n}\n\npub enum Mode {\n    Fast,\n    Slow,\n}\n\npub struct Tool;\n\nimpl Tool {\n    pub fn used(&self) -> u32 {\n        1\n    }\n\n    pub fn idle(&self) -> u32 {\n        1\n    }\n}\n\nimpl std::fmt::Display for Tool {\n    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {\n        write!(f, \"tool\")\n    }\n}\n\npub mod codec {\n    pub fn deserialize() -> u32 {\n        1\n    }\n}\n\npub struct Gauge;\n\npub fn setup() {\n    impl Gauge {\n        pub fn read(&self) -> u32 {\n            7\n        }\n    }\n}\n".into(),
        ),
        ("inputs/src/conv.rs", "impl From<crate::other::Tool> for String {\n    fn from(_: crate::other::Tool) -> String {\n        \"conv\".into()\n    }\n}\n".into()),
        (
            "inputs/src/deep.rs",
            "use dep::twice::Twice;\n\npub mod inner {\n    use super::*;\n\n    pub fn twiced() -> u32 {\n        2u32.twice()\n    }\n}\n".into(),
        ),
        ("inputs/src/extra.rs", "impl crate::other::Tool {\n    pub fn elsewhere(&self) -> u32 {\n        4\n    }\n}\n".into()),
        (
            "inputs/src/inputs/mod.rs",
            "pub mod a;\npub mod b;\npub mod gate;\n#[cfg(test)]\nmod tests;\n\npub struct Finding;\n\nimpl Finding {\n    pub fn holds(&self) -> bool {\n        true\n    }\n}\n\npub const UNITS: [&str; 2] = [a::UNIT, b::UNIT];\n".into(),
        ),
        (
            "inputs/src/inputs/a.rs",
            r#"//! Unit a.
mod child;

use super::Finding;
use crate::other::Mode::*;
use dep::prelude::*;
use crate::other::codec;

pub const UNIT: &str = "a";

/// The themes the app knows.
pub const THEMES: [&str; 2] = ["terrain", "bathymetry"];

pub const SCHEMA: &str = include_str!("a/schema.json");

pub const LIMIT: u32 = 9;

#[derive(serde::Deserialize)]
pub struct Opts {
    #[serde(default = "crate::other::one")]
    pub n: u32,
    #[serde(with = "codec")]
    pub m: u32,
}

pub fn check(theme: &str, n: u32) -> Result<u32, String> {
    // (A theme it knows.)
    if !THEMES.contains(&theme) || !Finding.holds() {
        return Err(format!("{theme} isn't a theme the app knows, past {LIMIT}"));
    }
    let pair = (n);
    match pair {
        0 => Ok(child::least() + crate::other::helper() + dep::geo::far()),
        1 => Ok(::dep::geo::near() + n.twice()),
        2 => Ok({
            use crate::other::*;
            deep()
        }),
        3 => Ok(crate::other::Tool.used() + crate::other::Tool.elsewhere() + Fast as u32),
        4 => Ok(String::from(crate::other::Tool).len() as u32 + crate::other::Gauge.read()),
        n => Ok(n),
    }
}

#[cfg(any(test, feature = "testkit"))]
pub const STAGED: [&str; 1] = ["x"];

#[test]
fn inline() {}

#[cfg(test)]
mod tests;
"#
            .into(),
        ),
        ("inputs/src/inputs/a/child.rs", "pub fn least() -> u32 {\n    1\n}\n".into()),
        ("inputs/src/inputs/a/tests.rs", "#[test]\nfn t() {\n    assert_eq!(super::check(\"terrain\", 1), Ok(1));\n}\n".into()),
        ("inputs/src/inputs/a/schema.json", "{\"v\": 1}".into()),
        (
            "inputs/src/inputs/b.rs",
            "pub const UNIT: &str = \"b\";\n\npub fn other() -> u32 {\n    let dep = 2;\n    dep + wsdep::f() + renamed::f() + unixdep::f() + tabled::f() + patched::f() + replaced::f() + crate::deep::inner::twiced()\n}\n".into(),
        ),
        ("inputs/src/inputs/gate.rs", "pub fn decide() -> bool {\n    super::Finding.holds()\n}\n".into()),
        ("inputs/src/inputs/tests.rs", "#[test]\nfn t() {}\n".into()),
        ("dep/Cargo.toml", "[package]\nname = \"dep\"\n".into()),
        ("dep/src/lib.rs", "pub mod geo;\npub mod twice;\npub mod unused;\n\npub mod prelude {\n    pub use crate::twice::Twice;\n}\n".into()),
        ("dep/src/geo.rs", "pub fn far() -> u32 {\n    3\n}\n\npub fn near() -> u32 {\n    6\n}\n".into()),
        (
            "dep/src/twice.rs",
            "pub trait Twice {\n    fn twice(self) -> Self;\n}\n\nmacro_rules! twice {\n    ($t:ty, $k:expr) => {\n        impl Twice for $t {\n            fn twice(self) -> $t {\n                self * $k\n            }\n        }\n    };\n}\n\ntwice!(u32, 2);\n".into(),
        ),
        ("dep/src/unused.rs", "pub fn nothing() -> u32 {\n    4\n}\n".into()),
        ("wsdep/Cargo.toml", "[package]\nname = \"wsdep\"\n".into()),
        ("wsdep/src/lib.rs", f.into()),
        ("tabled/Cargo.toml", "[package]\nname = \"tabled\"\n".into()),
        ("tabled/src/lib.rs", f.into()),
        ("unixdep/Cargo.toml", "[package]\nname = \"unixdep\"\n".into()),
        ("unixdep/src/lib.rs", f.into()),
        ("real/Cargo.toml", "[package]\nname = \"real\"\n".into()),
        ("real/src/lib.rs", f.into()),
        ("patched/Cargo.toml", "[package]\nname = \"patched\"\n".into()),
        ("patched/src/lib.rs", f.into()),
        ("replaced/Cargo.toml", "[package]\nname = \"replaced\"\n".into()),
        ("replaced/src/lib.rs", f.into()),
    ]
    .into_iter()
    .collect()
}

/// The workspace with `edit` (path, from, to) applied, written to `d`, read.
fn read_with(d: &Path, edit: &[(&str, &str, &str)]) -> Result<World, String> {
    let mut files = base();
    for (p, from, to) in edit {
        let t = files.get_mut(p).unwrap();
        assert!(t.contains(from), "{p}: {from}");
        *t = t.replacen(from, to, 1);
    }
    let _ = std::fs::remove_dir_all(d);
    for (p, t) in &files {
        let f = d.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, t).unwrap();
    }
    World::read(&d.join("inputs"))
}

/// Each unit's code, the workspace with `edit` applied.
fn codes_with(d: &Path, edit: &[(&str, &str, &str)]) -> BTreeMap<String, String> {
    codes(&read_with(d, edit).unwrap()).unwrap().into_iter().collect()
}

#[test]
fn what_a_unit_names_moves_its_digest_and_nothing_else_does() {
    let d = tempfile::tempdir().unwrap();
    let base = codes_with(d.path(), &[]);
    assert_eq!(base.keys().collect::<Vec<_>>(), ["a", "b", "gate"], "the modules mod.rs declares");
    let (a, b, other) = ("inputs/src/inputs/a.rs", "inputs/src/inputs/b.rs", "inputs/src/other.rs");
    let mod_rs = "inputs/src/inputs/mod.rs";
    // (Each: what it edits, and the units whose code it moves.)
    let cases: Vec<(&str, Vec<(&str, &str, &str)>, &[&str])> = vec![
        (
            "its rule table",
            vec![(
                a,
                "[&str; 2] = [\"terrain\", \"bathymetry\"]",
                "[&str; 3] = [\"terrain\", \"bathymetry\", \"buildings\"]",
            )],
            &["a"],
        ),
        ("a finding's words", vec![(a, "isn't a theme the app knows", "isn't a theme")], &["a"]),
        ("a const named only in a format string", vec![(a, "LIMIT: u32 = 9", "LIMIT: u32 = 10")], &["a"]),
        ("a child module", vec![("inputs/src/inputs/a/child.rs", "    1\n", "    0\n")], &["a"]),
        ("a file it compiles in", vec![("inputs/src/inputs/a/schema.json", "1", "2")], &["a"]),
        ("a tuple for a value in parentheses", vec![(a, "let pair = (n);", "let pair = (n,);")], &["a"]),
        (
            "a function of another module it calls",
            vec![(other, "    1\n}\n\npub fn unused", "    2\n}\n\npub fn unused")],
            &["a"],
        ),
        (
            "a function an attribute's string names",
            vec![(other, "pub fn one() -> u32 {\n    1", "pub fn one() -> u32 {\n    2")],
            &["a"],
        ),
        ("a function a function's own glob brings in", vec![(other, "    5\n", "    6\n")], &["a"]),
        ("an enum whose variants a glob brings in", vec![(other, "    Slow,\n", "    Slow,\n    Still,\n")], &["a"]),
        (
            "a method it calls",
            vec![(other, "pub fn used(&self) -> u32 {\n        1", "pub fn used(&self) -> u32 {\n        2")],
            &["a"],
        ),
        ("a method of its type's impl in another module", vec![("inputs/src/extra.rs", "4", "5")], &["a"]),
        ("a crates.io trait's impl for its type", vec![(other, "\"tool\"", "\"tools\"")], &["a"]),
        ("a function of a crate it depends on", vec![("dep/src/geo.rs", "3", "5")], &["a"]),
        ("a function it names by a leading ::", vec![("dep/src/geo.rs", "6", "7")], &["a"]),
        // (a: its trait by a glob of a module re-exporting it; b: by a `use super::*` taking its parent's `use`.)
        (
            "a dependency's macro making the impl it calls",
            vec![("dep/src/twice.rs", "self * $k", "self + $k")],
            &["a", "b"],
        ),
        ("that macro's invocation", vec![("dep/src/twice.rs", "twice!(u32, 2)", "twice!(u32, 3)")], &["a", "b"]),
        (
            "a module an attribute's string names",
            vec![(other, "pub fn deserialize() -> u32 {\n        1", "pub fn deserialize() -> u32 {\n        2")],
            &["a"],
        ),
        ("an impl in a function's body", vec![(other, "            7\n", "            8\n")], &["a"]),
        (
            "an impl of a crates.io trait for a crates.io type, of its type",
            vec![("inputs/src/conv.rs", "\"conv\"", "\"convert\"")],
            &["a"],
        ),
        ("a dependency the workspace patches to a path", vec![("patched/src/lib.rs", "1", "2")], &["b"]),
        ("one it replaces by a spec naming its source", vec![("replaced/src/lib.rs", "1", "2")], &["b"]),
        ("the gate's own item it names", vec![(mod_rs, "        true\n", "        false\n")], &["a", "gate"]),
        ("another unit", vec![(b, "let dep = 2;", "let dep = 7;")], &["b"]),
        ("a workspace dependency", vec![("wsdep/src/lib.rs", "1", "2")], &["b"]),
        ("a renamed dependency", vec![("real/src/lib.rs", "1", "2")], &["b"]),
        ("a target's dependency", vec![("unixdep/src/lib.rs", "1", "2")], &["b"]),
        ("a dependency by a table of its own", vec![("tabled/src/lib.rs", "1", "2")], &["b"]),
    ];
    for (what, edit, moved) in cases {
        let got = codes_with(d.path(), &edit);
        for (unit, code) in &got {
            assert_eq!(code != &base[unit], moved.contains(&unit.as_str()), "{what}: {unit}'s code");
        }
    }
}

#[test]
fn comments_layout_tests_and_what_no_unit_names_move_no_digest() {
    let d = tempfile::tempdir().unwrap();
    let base = codes_with(d.path(), &[]);
    let (a, other) = ("inputs/src/inputs/a.rs", "inputs/src/other.rs");
    let cases: Vec<(&str, Vec<(&str, &str, &str)>)> = vec![
        (
            "a comment",
            vec![(a, "    // (A theme it knows.)\n", "    // (A theme it knows, as the app does.)\n    // More.\n")],
        ),
        ("a doc comment", vec![(a, "/// The themes the app knows.", "/// The themes the app knows, by name.")]),
        ("an inner doc comment", vec![(a, "//! Unit a.", "//! Unit a, its checks.")]),
        (
            "layout and a trailing comma",
            vec![(
                a,
                "[&str; 2] = [\"terrain\", \"bathymetry\"];",
                "[&str; 2] = [\n    \"terrain\",\n    \"bathymetry\",\n];",
            )],
        ),
        (
            "a match arm in braces",
            vec![(
                a,
                "0 => Ok(child::least() + crate::other::helper() + dep::geo::far()),",
                "0 => {\n            Ok(child::least() + crate::other::helper() + dep::geo::far())\n        }",
            )],
        ),
        ("a testkit fixture", vec![(a, "[&str; 1] = [\"x\"]", "[&str; 2] = [\"x\", \"y\"]")]),
        ("a #[test] function", vec![(a, "fn inline() {}", "fn inline() {\n    assert!(true);\n}")]),
        ("its test module", vec![("inputs/src/inputs/a/tests.rs", "fn t()", "fn t2()")]),
        ("the gate's test module", vec![("inputs/src/inputs/tests.rs", "fn t()", "fn t2()")]),
        (
            "a function no unit calls",
            vec![(other, "pub fn unused() -> u32 {\n    1", "pub fn unused() -> u32 {\n    9")],
        ),
        (
            "a method of a type it reaches that nothing calls",
            vec![(other, "pub fn idle(&self) -> u32 {\n        1", "pub fn idle(&self) -> u32 {\n        2")],
        ),
        ("a module of a dependency no unit names", vec![("dep/src/unused.rs", "4", "8")]),
        ("a dev-dependency's manifest line", vec![("inputs/Cargo.toml", "not_read", "not_read_either")]),
        ("a manifest's comment", vec![("inputs/Cargo.toml", "# (Its name in code.)", "# (Its name.)")]),
    ];
    for (what, edit) in cases {
        assert_eq!(codes_with(d.path(), &edit), base, "{what}");
    }
    // The registry naming a unit reaches none of its code: b changed, the gate's is as it was.
    let got = codes_with(d.path(), &[("inputs/src/inputs/b.rs", "let dep = 2;", "let dep = 7;")]);
    assert_eq!(got["gate"], base["gate"]);
}

/// A compiled-in file named other than by a string literal can't be digested: an error, never a
/// digest without it; a file that doesn't parse is an error naming where; so is a manifest's
/// dependency of a form not read, an item of `mod.rs` but the registry's naming a unit, and a unit
/// reaching the registry.
#[test]
fn what_it_cant_read_or_cut_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    let a = "inputs/src/inputs/a.rs";
    let toml = "inputs/Cargo.toml";
    let by = format!("{}!(concat!(\"a/\", \"schema.json\"))", "include_str");
    let cases: [(&str, (&str, &str, &str), &str); 5] = [
        ("an include by a macro", (a, r#"include_str!("a/schema.json")"#, &by), "not a string literal"),
        ("a syntax error", (a, "pub fn check(", "pub fn check(("), "a.rs:26:"),
        ("a dependency's value", (toml, "serde = \"1\"", "serde = 1"), "Cargo.toml:6: a dependency this doesn't read"),
        (
            "a dependency's key",
            (toml, "path = \"../dep\" }", "path = \"../dep\", from = \"x\" }"),
            "Cargo.toml:5: a dependency key",
        ),
        ("a dependency table's key", (toml, "features = [", "frozen = ["), "Cargo.toml:17: a dependency key"),
    ];
    for (what, edit, says) in cases {
        let e = read_with(d.path(), &[edit]).err().unwrap_or_else(|| panic!("{what}: read"));
        assert!(e.contains(says), "{what}: {e}");
    }
    let named = (
        "inputs/src/inputs/mod.rs",
        "pub const UNITS",
        "pub fn first() -> &'static str {\n    a::UNIT\n}\n\npub const UNITS",
    );
    let e = codes(&read_with(d.path(), &[named]).unwrap()).err().unwrap();
    assert!(e.contains("`first` names inputs::a") && e.contains("move it into a child module"), "{e}");
    let reaching = (
        a,
        "pub const UNIT: &str = \"a\";",
        "pub const UNIT: &str = \"a\";\n\npub const ALL: usize = super::UNITS.len();",
    );
    let e = codes(&read_with(d.path(), &[reaching]).unwrap()).err().unwrap();
    assert!(e.contains("a's code reaches the gate's registry item `UNITS`"), "{e}");
}

/// What build.rs compiled in is what the sources say now (a stale OUT_DIR, or a file read and not
/// rerun on, would differ).
#[test]
fn the_codes_compiled_in_are_the_sources_now() {
    let w = World::read(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    for (module, code) in codes(&w).unwrap() {
        assert_eq!(crate::inputs::code_of(&format!("inputs::inputs::{module}")), code, "{module}");
    }
}

/// The typed versions left and the coverage's answering code are held to the code they cover: a
/// change there with the digest as it was fails here, saying what to do.
#[test]
fn the_resolution_the_measure_rules_and_the_answering_are_held_to_their_code() {
    let (w, regions, elevation, coverage) = held_sources();
    let stale = stale_codes(&w, &regions, &elevation, &coverage);
    assert!(stale.is_empty(), "{}", stale.join("\n"));
    // (The text read is what compiled in.)
    assert!(regions.contains(&format!("RESOLUTION_CODE: &str = \"{}\"", crate::inputs::regions::RESOLUTION_CODE)));
    for (step, d) in crate::inputs::elevation::RULE_CODES {
        assert!(elevation.contains(&format!("(\"{step}\", \"{d}\")")), "{step}");
    }
    assert!(coverage.contains(&format!("ANSWERING: &str = \"{}\"", buildstore::coverage::ANSWERING)));
}

/// The world and the held digests' files, as build.rs reads them.
fn held_sources() -> (World, String, String, String) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap();
    (
        World::read(dir).unwrap(),
        read("src/inputs/regions/mod.rs"),
        read("src/inputs/elevation.rs"),
        read("../buildstore/src/coverage.rs"),
    )
}

/// What the guard prints (#1578, build.rs and tools/app/guards.sh) names the value to set: the
/// digest of the code as it is now, for the regions' code, a measure step's and the coverage's
/// answering code alike; and what build.rs wrote is what the sources say.
#[test]
fn a_stale_held_digest_is_printed_with_the_value_to_set() {
    let (w, regions, elevation, coverage) = held_sources();
    let now = resolution_code(&w);
    let old = "0123456789abcdef0123456789abcdef";
    assert!(regions.contains(&now), "held as the code is (the test above)");
    let stale = stale_codes(&w, &regions.replace(&now, old), &elevation, &coverage);
    assert_eq!(
        stale,
        [format!(
            "regions::RESOLUTION_CODE is \"{old}\", and the code it covers is now \"{now}\": set it to \"{now}\" (and \
             bump regions::RESOLUTION if what an unchanged region resolves to, or its problems' words, changes)"
        )]
    );
    let (step, now) = rule_codes(&w).swap_remove(1);
    let stale = stale_codes(&w, &regions, &elevation.replace(&now, old), &coverage);
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert!(
        stale[0].starts_with(&format!(
            "elevation::RULE_CODES' {step} is \"{old}\", and its measuring code is now \"{now}\": set it to \"{now}\""
        )),
        "{}",
        stale[0]
    );
    // (Task #1595: the coverage's answering code.)
    let now = answering_code(&w);
    assert!(coverage.contains(&now), "held as the code is (the test above)");
    let stale = stale_codes(&w, &regions, &elevation, &coverage.replace(&now, old));
    assert_eq!(
        stale,
        [format!(
            "buildstore's coverage::ANSWERING is \"{old}\", and the code it covers is now \"{now}\": set it to \
             \"{now}\" (every coverage record is asked again once)"
        )]
    );
    let gone = stale_codes(&w, "", &elevation, "");
    assert!(gone[0].starts_with("regions::RESOLUTION_CODE is missing,"), "{gone:?}");
    assert!(gone.last().unwrap().starts_with("buildstore's coverage::ANSWERING is missing,"), "{gone:?}");
    assert_eq!(
        std::fs::read_to_string(concat!(env!("OUT_DIR"), "/stale_codes")).unwrap(),
        stale_codes(&w, &regions, &elevation, &coverage).iter().map(|s| format!("{s}\n")).collect::<String>(),
        "build.rs's"
    );
}

/// Task #1595 review: the coverage's answering code holds `Coverage`'s own answering methods and
/// the shapes' they call (a change to any of them is stale, as the guard says), and leaves out the
/// kept file's reading and writing, the shapes' answer memo (`ANSWERING_KEPT_OUT`) and the
/// coverage's identity (`Coverage::version`, `fingerprint`): a change there asks no record again.
#[test]
fn the_answering_code_holds_the_coverages_answering_methods_and_leaves_out_the_rest() {
    let (mut w, regions, elevation, coverage) = held_sources();
    let now = answering_code(&w);
    let items = answering_items(&w);
    let answering = [
        ("Coverage", "contains"),
        ("Coverage", "meets_rect"),
        ("Coverage", "meets_rect_all"),
        ("Coverage", "contains_cell"),
        ("Coverage", "country_at"),
        ("Coverage", "country_cell"),
        ("Coverage", "shape_at"),
        ("Coverage", "box_shape"),
        ("Coverage", "answers"),
        ("Shape", "contains_box"),
        ("Shape", "covers_rect"),
        ("Shape", "meets_rect_inside"),
        ("Shape", "new"),
        ("Grid", "build"),
    ];
    for (ty, m) in answering {
        assert!(items.contains(&format!("buildstore::coverage::{ty}::{m}")), "{ty}::{m}");
        coverage_change(&mut w, ty, m, 1);
        assert_ne!(answering_code(&w), now, "{ty}::{m}");
        let stale = stale_codes(&w, &regions, &elevation, &coverage);
        assert!(
            stale.len() == 1 && stale[0].starts_with("buildstore's coverage::ANSWERING is"),
            "{ty}::{m}: {stale:?}"
        );
        coverage_change(&mut w, ty, m, 1u128.wrapping_neg());
    }
    assert_eq!(answering_code(&w), now);
    let left =
        ANSWERING_KEPT_OUT.iter().map(|n| (*n, *n)).chain([("Coverage", "version"), ("Coverage", "fingerprint")]);
    for (ty, m) in left {
        let named = if ty == m { format!("::{m}") } else { format!("::{ty}::{m}") };
        assert!(!items.iter().any(|i| i.ends_with(&named)), "{ty}::{m}");
        coverage_change(&mut w, ty, m, 1);
        assert_eq!(answering_code(&w), now, "{ty}::{m}");
        coverage_change(&mut w, ty, m, 1u128.wrapping_neg());
    }
}
