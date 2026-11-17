//! Semantic predicates select the construct they name, end to end through `rdump search`,
//! in the languages whose queries used to match any identifier (Elixir, Haskell, Zig) or
//! any name (`import:` in Ruby). Each case pairs a file that must match with one that
//! mentions the same name only as a local, parameter, string or plain identifier.
#![cfg(test)]

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

/// A predicate, a file it must match and a file it must not.
struct Case {
    query: &'static str,
    matching: (&'static str, &'static str),
    other: (&'static str, &'static str),
}

const CASES: &[Case] = &[
    Case {
        query: "func:handle",
        matching: (
            "worker.ex",
            "defmodule Worker do\n  def handle(msg), do: msg\nend\n",
        ),
        other: (
            "caller.ex",
            "defmodule Caller do\n  def run(handle), do: handle\nend\n",
        ),
    },
    Case {
        query: "import:Data.Map",
        matching: (
            "Lookup.hs",
            "module Lookup where\n\nimport qualified Data.Map as M\n\nempty = M.empty\n",
        ),
        other: ("Other.hs", "module Other where\n\nname = \"Data.Map\"\n"),
    },
    Case {
        query: "func:main",
        matching: (
            "main.zig",
            "pub fn main() void {\n    const x = 1;\n    _ = x;\n}\n",
        ),
        other: (
            "lib.zig",
            "pub fn run() void {\n    const main = 1;\n    _ = main;\n}\n",
        ),
    },
    Case {
        query: "import:json",
        matching: ("loader.rb", "require 'json'\n\nputs JSON.dump({})\n"),
        other: ("plain.rb", "json = 1\nputs json\n"),
    },
];

#[test]
fn predicates_match_their_construct_and_not_a_same_named_identifier() {
    for case in CASES {
        let temp = tempfile::tempdir().expect("tempdir");
        for (name, content) in [case.matching, case.other] {
            std::fs::write(temp.path().join(name), content).expect("fixture");
        }
        let output = isolated::rdump()
            .current_dir(temp.path())
            .args([
                "search", "--color", "never", "--format", "paths", case.query,
            ])
            .output()
            .expect("run rdump");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{}: exit {:?}\nstdout: {stdout}\nstderr: {}",
            case.query,
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            stdout.lines().collect::<Vec<_>>(),
            [format!("./{}", case.matching.0)],
            "{}",
            case.query
        );
    }
}
