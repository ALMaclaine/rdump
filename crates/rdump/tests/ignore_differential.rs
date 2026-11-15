//! Differential test of discovery's ignore handling against the `ignore` crate it replaced.
//!
//! The fifth Rust-OE pass disabled the `ignore` crate's own ignore-file reading (it opened
//! FIFOs and read files unbounded) and rebuilt the rules in `backend/safe_files.rs`, claiming
//! the same precedence: `.rdumpignore` > `.ignore` > `.gitignore` > `info/exclude` > global,
//! first match per kind from the entry's directory outwards, `.gitignore` only inside a
//! repository and not across a nested repository boundary, hidden entries skipped unless
//! re-included. Only a handful of hand-picked cases checked that claim, so this test
//! generates trees (deterministically, from fixed seeds) and requires the discovered files to
//! equal what the previous `WalkBuilder` configuration (`hidden(true)` plus
//! `add_custom_ignore_filename(".rdumpignore")`, everything else default) yields.
//!
//! Both sides see the same user-level git excludes file (`Gitignore::global`); the global rdump
//! ignore file lives in the relocated test config directory and is absent.

#[path = "support/linked_deps.rs"]
mod linked_deps;

use rdump::backend::{DiscoveryRequest, RealFsSearchBackend, SearchBackend};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Deterministic generator (SplitMix64), so a failure reproduces from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items
            .get(self.below(items.len()))
            .copied()
            .unwrap_or_default()
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

const DIRS: [&str; 5] = ["", "a", "a/b", "c", ".h"];
const FILES: [&str; 5] = ["x.rs", "y.txt", "z.log", ".d.rs", "b"];
const IGNORE_FILES: [&str; 3] = [".gitignore", ".ignore", ".rdumpignore"];
const PATTERNS: [&str; 16] = [
    "*.rs",
    "!x.rs",
    "y.txt",
    "/x.rs",
    "b/",
    "b",
    "*.log",
    "!*.log",
    "z*",
    "a/**",
    "!a/",
    "!.h",
    "!.d.rs",
    "**/b/x.rs",
    "#x.rs",
    "!y.txt",
];

/// Writes one generated tree under `root`.
#[expect(
    clippy::expect_used,
    reason = "test fixture helper; failing to build the tree should abort the test"
)]
fn build_tree(root: &Path, rng: &mut Rng) {
    for dir in DIRS {
        fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    for dir in DIRS {
        for file in FILES {
            // `a/b` is a directory; a file named `b` elsewhere tests `b` vs `b/`.
            if rng.chance(60) && !(dir == "a" && file == "b") {
                fs::write(root.join(dir).join(file), "x\n").expect("write");
            }
        }
        for ignore_file in IGNORE_FILES {
            if rng.chance(35) {
                let lines: Vec<&str> = (0..1 + rng.below(3)).map(|_| rng.pick(&PATTERNS)).collect();
                // A leading byte-order mark and CRLF endings, which both readers strip.
                let bom = if rng.chance(20) { "\u{feff}" } else { "" };
                let newline = if rng.chance(20) { "\r\n" } else { "\n" };
                fs::write(
                    root.join(dir).join(ignore_file),
                    format!("{bom}{}{newline}", lines.join(newline)),
                )
                .expect("write ignore file");
            }
        }
    }
    // Repository markers: none, the root, a nested repository, or both.
    for dir in ["", "a"] {
        if rng.chance(40) {
            fs::create_dir_all(root.join(dir).join(".git/info")).expect("mkdir .git");
            if rng.chance(50) {
                fs::write(
                    root.join(dir).join(".git/info/exclude"),
                    rng.pick(&PATTERNS).to_owned() + "\n",
                )
                .expect("write exclude");
            }
        }
    }
}

#[expect(clippy::expect_used, reason = "differential oracle")]
fn discovered(root: &Path) -> BTreeSet<PathBuf> {
    let backend = RealFsSearchBackend;
    let report = backend
        .discover(&DiscoveryRequest {
            root: root.to_path_buf(),
            display_root: root.to_path_buf(),
            no_ignore: false,
            hidden: false,
            max_depth: None,
            ignore_debug: false,
        })
        .expect("discover");
    report
        .candidates
        .into_iter()
        .filter_map(|candidate| candidate.root_relative_path)
        .collect()
}

#[expect(clippy::expect_used, reason = "differential oracle")]
fn reference(root: &Path) -> BTreeSet<PathBuf> {
    let mut builder = ignore::WalkBuilder::new(root);
    let _hidden = builder.hidden(true);
    let _custom = builder.add_custom_ignore_filename(".rdumpignore");
    builder
        .build()
        .map(|entry| entry.expect("walk entry"))
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .map(|entry| {
            entry
                .path()
                .strip_prefix(root)
                .expect("under root")
                .to_path_buf()
        })
        .collect()
}

#[test]
fn discovery_ignores_exactly_what_the_ignore_crate_did() {
    let mut failures = Vec::new();
    for seed in 0..400u64 {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        let root = dunce::canonicalize(dir.path()).unwrap_or_else(|err| panic!("root: {err}"));
        let mut rng = Rng(seed);
        build_tree(&root, &mut rng);
        let ours = discovered(&root);
        let theirs = reference(&root);
        if ours != theirs {
            let extra: Vec<_> = ours.difference(&theirs).collect();
            let missing: Vec<_> = theirs.difference(&ours).collect();
            failures.push(format!(
                "seed {seed}: rdump also lists {extra:?}, omits {missing:?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of 400 trees differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
