//! xtask - Build automation for the rdump workspace (adapted from Rust-OE rust-template).
//!
//! This binary provides a single entry point for all CI/validation tasks.
//! Agents and developers should run `cargo xtask ci` to validate changes.
//!
//! # Available Commands
//!
//! - `ci` - Run format, check, features, clippy, test, doctest, deny, doc, and generated-docs
//! - `fmt` - Check formatting in every workspace member
//! - `check` - Check every workspace member and target kind
//! - `clippy` - Run clippy in every workspace member and target kind
//! - `test` - Run workspace unit, integration, example, and benchmark tests
//! - `doctest` - Run workspace library documentation tests
//! - `deny` - Check dependencies (licenses, security, duplicates)
//! - `doc` - Build documentation
//! - `features` - Check the advertised `rdump` feature combinations
//! - `generated-docs` - Regenerate `docs/generated` and reject uncommitted drift
//! - `guidance` - Verify adopted Rust-OE guidance with `rust-oe check`
//! - `guidance-lock` - Offline check of managed guidance against `rust-oe.lock.json`
//! - `toolchain-pins` - Check every Rust version pin agrees with `rust-toolchain.toml`
//! - `proc-macros` - Require every registry proc macro to be allow-listed
//! - `cargo-aliases` - Reject cargo aliases that shadow the tools CI runs
//! - `package-contents` - Reject hidden files and out-of-package reads in published crates
//! - `install-tools` - Install required cargo tools

use std::env;
use std::process::ExitCode;
use xshell::{Shell, cmd};

mod cargo_aliases;
mod guidance_lock;
mod package_contents;
mod proc_macros;
mod toolchain_pins;
mod tooling;

/// A shell rooted at the workspace, with that root.
type WorkspaceShell = (Shell, std::path::PathBuf);

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let task = args.first().map(String::as_str);
    let extra = args.get(1..).unwrap_or_default();
    let extra = extra.strip_prefix(&["--".to_owned()]).unwrap_or(extra);
    if baseline_rejects_extra(task, extra) {
        return ExitCode::FAILURE;
    }

    let Ok((sh, root)) = workspace_shell() else {
        return ExitCode::FAILURE;
    };

    let result = match task {
        Some("ci") => ci(&sh),
        Some("fmt") => fmt(&sh),
        Some("check") => check(&sh),
        Some("clippy") => clippy(&sh),
        Some("test") => test(&sh),
        Some("doctest") => doctest(&sh),
        Some("deny") => deny(&sh),
        Some("doc") => doc(&sh),
        Some("features") => features(&sh),
        Some("generated-docs") => generated_docs(&sh),
        Some("guidance") => guidance(&sh),
        Some("guidance-lock") => guidance_lock::check(&root),
        Some("toolchain-pins") => toolchain_pins::check(&root),
        Some("proc-macros") => proc_macros::check(&sh, &root),
        Some("cargo-aliases") => cargo_aliases::check(&root),
        Some("package-contents") => package_contents::check(&sh, &root),
        Some("install-tools") => tooling::install(&sh, extra),
        Some(
            name @ ("tools" | "vet" | "vet-init" | "mutants" | "miri" | "coverage" | "crap"
            | "fuzz" | "semver"),
        ) => tooling::run(&sh, name, extra),
        Some("help" | "-h" | "--help") | None => {
            print_help();
            Ok(())
        },
        Some(unknown) => {
            eprintln!("Unknown command: {unknown}");
            print_help();
            Err(())
        },
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(()) => ExitCode::FAILURE,
    }
}

/// A shell (and process working directory) at the workspace root.
///
/// Every task uses workspace-relative paths (`scripts/`, `fuzz/`, `supply-chain/`, `docs/`),
/// so tasks behave the same from any invoking directory.
///
/// # Errors
/// Returns an error if the shell cannot be created or the root cannot be entered.
fn workspace_shell() -> Result<WorkspaceShell, ()> {
    let sh = Shell::new().map_err(|err| eprintln!("Failed to create shell: {err}"))?;
    let root = workspace_root();
    sh.change_dir(&root);
    env::set_current_dir(&root)
        .map_err(|err| eprintln!("Failed to enter workspace root {}: {err}", root.display()))?;
    Ok((sh, root))
}

fn baseline_rejects_extra(task: Option<&str>, extra: &[String]) -> bool {
    if !extra.is_empty()
        && matches!(
            task,
            Some(
                "ci" | "fmt"
                    | "check"
                    | "features"
                    | "generated-docs"
                    | "guidance"
                    | "guidance-lock"
                    | "toolchain-pins"
                    | "proc-macros"
                    | "cargo-aliases"
                    | "package-contents"
                    | "clippy"
                    | "test"
                    | "doctest"
                    | "deny"
                    | "doc"
                    | "help"
                    | "-h"
                    | "--help"
            )
        )
    {
        eprintln!(
            "This baseline task accepts no extra arguments; use an explicitly scoped tool command."
        );
        return true;
    }
    false
}

fn print_help() {
    eprintln!(
        r"
xtask - Build automation for the rdump workspace

USAGE:
    cargo xtask <COMMAND>

COMMANDS:
    ci             Run fmt, toolchain-pins, cargo-aliases, check, features, clippy, test,
                   doctest, deny, proc-macros, package-contents, doc, generated-docs,
                   guidance-lock
    fmt            Check formatting in every workspace member
    check          Check workspace members and target kinds (locked)
    clippy         Lint workspace members and target kinds (locked)
    test           Run workspace target tests (locked)
    doctest        Run workspace library documentation tests (locked)
    deny           Check dependencies: shipped, dev, and fuzz graphs
    doc            Build documentation
    features       Check rdump default, no-default, and async feature sets, and rdump-mcp
                   built alone (locked)
    generated-docs Regenerate docs/generated and reject uncommitted drift
    guidance       Verify adopted Rust-OE guidance (requires rust-oe on PATH)
    guidance-lock  Offline check of managed guidance against rust-oe.lock.json
    toolchain-pins Check every Rust version pin agrees with rust-toolchain.toml
    proc-macros    Require every registry proc macro (workspace and fuzz) to be allow-listed
    cargo-aliases  Reject cargo aliases that shadow deny, vet, fuzz, semver-checks, ...
    package-contents  Reject hidden files and out-of-package reads in published crates
    install-tools [TOOL ...]  Install selected pinned tools (default: deny)
    tools          List pins for optional tools and nightly
    vet/vet-init   Check or explicitly initialize a project audit policy
    mutants        Mutation testing (explicit scope required)
    miri           Interpret selected tests on the pinned nightly
    coverage/crap  Produce LCOV or consume it for an advisory complexity report
    fuzz TARGET    Run an owned fuzz target for at most 30 seconds
    semver         Check a public library against an explicit baseline
    help           Print this help message

EXAMPLES:
    cargo xtask ci           # Run full CI pipeline
    cargo xtask clippy       # Just run clippy
    cargo xtask install-tools # Install cargo-deny if missing
"
    );
}

/// Run the full CI pipeline.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn ci(sh: &Shell) -> Result<(), ()> {
    eprintln!("\n=== Running full CI pipeline ===\n");

    fmt(sh)?;
    toolchain_pins::check(&workspace_root())?;
    cargo_aliases::check(&workspace_root())?;
    check(sh)?;
    features(sh)?;
    clippy(sh)?;
    test(sh)?;
    doctest(sh)?;
    deny(sh)?;
    proc_macros::check(sh, &workspace_root())?;
    package_contents::check(sh, &workspace_root())?;
    doc(sh)?;
    generated_docs(sh)?;
    guidance_lock::check(&workspace_root())?;

    eprintln!("\n=== All checks passed ===\n");
    Ok(())
}

/// Check code formatting.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn fmt(sh: &Shell) -> Result<(), ()> {
    eprintln!(">> cargo fmt --all --check");
    cmd!(sh, "cargo fmt --all --check")
        .run()
        .map_err(|err| eprintln!("fmt failed: {err}"))
}

/// Check every workspace member and Cargo target kind.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn check(sh: &Shell) -> Result<(), ()> {
    cmd!(
        sh,
        "cargo check --workspace --all-targets --all-features --locked"
    )
    .run()
    .map_err(|err| eprintln!("check failed: {err}"))
}

/// Run clippy on every workspace member and Cargo target kind.
///
/// `-D warnings` makes every rustc and clippy warning fail the lane; plain `cargo build`
/// and `cargo check` keep warnings non-fatal for local iteration.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn clippy(sh: &Shell) -> Result<(), ()> {
    cmd!(
        sh,
        "cargo clippy --workspace --all-targets --all-features --locked -- -D warnings"
    )
    .run()
    .map_err(|err| eprintln!("clippy failed: {err}"))
}

/// Run all tests.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn test(sh: &Shell) -> Result<(), ()> {
    cmd!(
        sh,
        "cargo test --workspace --all-targets --all-features --locked"
    )
    .run()
    .map_err(|err| eprintln!("test failed: {err}"))
}

/// Run library documentation examples separately from target tests.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn doctest(sh: &Shell) -> Result<(), ()> {
    if !has_library_doctests(sh)? {
        eprintln!("No enabled workspace library doctests; nothing to run.");
        return Ok(());
    }
    cmd!(sh, "cargo test --workspace --doc --all-features --locked")
        .run()
        .map_err(|err| eprintln!("doctest failed: {err}"))
}

/// Inspect Cargo's target declarations before selecting library doctests.
///
/// # Errors
/// Returns an error if Cargo metadata fails or its response cannot be read.
fn has_library_doctests(sh: &Shell) -> Result<bool, ()> {
    let text = cmd!(sh, "cargo metadata --no-deps --format-version 1 --locked")
        .read()
        .map_err(|err| eprintln!("metadata failed: {err}"))?;
    let metadata: serde_json::Value =
        serde_json::from_str(&text).map_err(|err| eprintln!("invalid Cargo metadata: {err}"))?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or_else(|| eprintln!("Cargo metadata lacks packages"))?;
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or_else(|| eprintln!("Cargo metadata lacks workspace members"))?;
    let mut kinds = packages
        .iter()
        .filter(|package| members.contains(&package["id"]))
        .filter_map(|package| package["targets"].as_array())
        .flatten()
        .filter(|target| target["doctest"].as_bool() == Some(true))
        .filter_map(|target| target["kind"].as_array())
        .flatten();
    Ok(kinds.any(|kind| {
        matches!(
            kind.as_str(),
            Some("lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro")
        )
    }))
}

/// Check dependencies with cargo-deny: the shipped graph (`deny.toml`), the dev graph
/// (`deny-dev.toml`), and the fuzz harness graph (`deny-fuzz.toml`), whose build scripts run
/// on every `cargo fuzz build` although it is not a workspace member.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn deny(sh: &Shell) -> Result<(), ()> {
    // An alias named `deny` would replace cargo-deny with any command.
    cargo_aliases::check(&workspace_root())?;
    tooling::ensure(sh, "deny")?;
    eprintln!(">> cargo deny --workspace --all-features --locked check");

    // Check if cargo-deny is installed
    if cmd!(sh, "cargo deny --version").quiet().run().is_err() {
        eprintln!("cargo-deny not installed. Run: cargo xtask install-tools");
        return Err(());
    }

    cmd!(sh, "cargo deny --workspace --all-features --locked check")
        .run()
        .map_err(|err| eprintln!("deny failed: {err}"))?;

    // Dev-dependency build scripts run on every build even though they do not ship.
    eprintln!(">> cargo deny ... check --config deny-dev.toml bans sources advisories");
    cmd!(
        sh,
        "cargo deny --workspace --all-features --locked check --config deny-dev.toml bans sources advisories"
    )
    .run()
    .map_err(|err| eprintln!("deny (dev graph) failed: {err}"))?;

    eprintln!(">> cargo deny --manifest-path fuzz/Cargo.toml ... --config deny-fuzz.toml");
    cmd!(
        sh,
        "cargo deny --manifest-path fuzz/Cargo.toml --all-features --locked check --config deny-fuzz.toml bans sources advisories"
    )
    .run()
    .map_err(|err| eprintln!("deny (fuzz graph) failed: {err}"))
}

/// Build documentation.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn doc(sh: &Shell) -> Result<(), ()> {
    cmd!(
        sh,
        "cargo doc --workspace --no-deps --all-features --locked"
    )
    .env("RUSTDOCFLAGS", "-D warnings")
    .run()
    .map_err(|err| eprintln!("doc failed: {err}"))
}

/// Check each advertised `rdump` feature selection independently.
///
/// `--all-features` (used by the other tasks) does not prove that the default
/// CLI build, the library-only build, or the async-only build compile and pass their
/// library tests on their own, nor that rdump-mcp compiles without them.
///
/// # Errors
/// Returns an error if a required command is unavailable or fails.
fn features(sh: &Shell) -> Result<(), ()> {
    for selection in [
        &["--no-default-features"][..],
        &["--no-default-features", "--features", "async"][..],
        &[][..],
    ] {
        cmd!(
            sh,
            "cargo check -p rdump --all-targets --locked {selection...}"
        )
        .run()
        .map_err(|err| eprintln!("feature check failed: {err}"))?;
        // `test` runs the full suite with --all-features; also run the library's own
        // tests under each narrower selection so feature-gated code paths execute.
        cmd!(sh, "cargo test -p rdump --lib --locked {selection...}")
            .run()
            .map_err(|err| eprintln!("feature test failed: {err}"))?;
    }
    // rdump-mcp depends on rdump with `default-features = false`. Every workspace-wide build
    // unifies rdump's `cli`/`async` features in, so only a build of rdump-mcp on its own (what
    // `cargo install rdump-mcp` compiles) shows that it does not rely on them.
    cmd!(sh, "cargo check -p rdump-mcp --all-targets --locked")
        .run()
        .map_err(|err| eprintln!("feature check (rdump-mcp alone) failed: {err}"))
}

/// Regenerate machine-readable docs and require them to be committed.
///
/// # Errors
/// Returns an error if regeneration fails or produces uncommitted changes.
fn generated_docs(sh: &Shell) -> Result<(), ()> {
    cmd!(sh, "./scripts/regenerate-generated-docs.sh")
        .run()
        .map_err(|err| eprintln!("generated docs failed: {err}"))?;
    cmd!(sh, "git diff --exit-code -- docs/generated")
        .run()
        .map_err(|err| eprintln!("generated docs drifted; commit docs/generated: {err}"))?;
    // `git diff` ignores untracked files; a newly generated file must be committed too.
    let untracked = cmd!(
        sh,
        "git ls-files --others --exclude-standard -- docs/generated"
    )
    .read()
    .map_err(|err| eprintln!("generated docs: git ls-files failed: {err}"))?;
    if untracked.trim().is_empty() {
        Ok(())
    } else {
        eprintln!("generated docs produced untracked files; commit them:\n{untracked}");
        Err(())
    }
}

/// Verify the adopted Rust-OE guidance inventory using only local project data.
///
/// # Errors
/// Returns an error if `rust-oe` is unavailable or reports drift.
fn guidance(sh: &Shell) -> Result<(), ()> {
    cmd!(sh, "rust-oe check")
        .run()
        .map_err(|err| eprintln!("rust-oe check failed (install rust-oe-cli from Kellnr): {err}"))
}

/// The workspace root (the parent of this crate's manifest directory).
fn workspace_root() -> std::path::PathBuf {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().unwrap_or(manifest).to_path_buf()
}
