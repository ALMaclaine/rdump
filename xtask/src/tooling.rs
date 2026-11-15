//! Explicit optional tool commands; project policy and workload selection stay visible.

use std::fs;
use std::path::Path;
use xshell::{Shell, cmd};

type TaskResult = Result<(), ()>;

/// Report a rejected operation.
///
/// # Errors
/// Always returns the described failure.
fn reject<T>(message: impl std::fmt::Display) -> Result<T, ()> {
    fail(message);
    Err(())
}

fn fail(message: impl std::fmt::Display) {
    eprintln!("{message}");
}

/// Read the embedded version catalog.
///
/// # Errors
/// Returns an error if the catalog is malformed.
fn catalog() -> Result<serde_json::Value, ()> {
    serde_json::from_str(include_str!("../../tooling/tools.json")).map_err(fail)
}

/// Read a required string from the pinned tool catalog.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn field(value: &serde_json::Value, key: &str) -> Result<String, ()> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| fail(format!("missing tooling field: {key}")))
}

/// Read the dated nightly used by interpreter and fuzz commands.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn nightly() -> Result<String, ()> {
    field(&catalog()?, "nightly")
}

/// Install an explicitly selected tool; the baseline defaults to cargo-deny.
///
/// # Errors
/// Returns an error on an unknown selection or a failed installation.
pub fn install(sh: &Shell, names: &[String]) -> TaskResult {
    if names.is_empty() {
        return install(sh, &["deny".to_owned()]);
    }
    let data = catalog()?;
    for name in names {
        if name != "miri" && data["tools"][name].is_null() {
            return reject(format!(
                "Unknown tool {name}; run cargo xtask tools for supported selections."
            ));
        }
    }
    for name in names {
        if name == "miri" || name == "fuzz" {
            let version = nightly()?;
            cmd!(sh, "rustup toolchain install {version} --profile minimal --component miri --component rust-src").run().map_err(fail)?;
        }
        if name == "miri" {
            let version = nightly()?;
            cmd!(sh, "cargo +{version} miri setup")
                .run()
                .map_err(fail)?;
            continue;
        }
        let spec = &data["tools"][name];
        let package = field(spec, "package")?;
        let version = format!("={}", field(spec, "version")?);
        cmd!(
            sh,
            "cargo install {package} --version {version} --locked --jobs 2"
        )
        .run()
        .map_err(fail)?;
        if name == "coverage" {
            cmd!(sh, "rustup component add llvm-tools-preview")
                .run()
                .map_err(fail)?;
        }
    }
    Ok(())
}

/// Verify the selected binary version before delegating to an optional tool.
///
/// # Errors
/// Returns an error when the tool is missing or its version differs from the pin.
pub fn ensure(sh: &Shell, name: &str) -> TaskResult {
    let data = catalog()?;
    let spec = &data["tools"][name];
    let command = field(spec, "command")?;
    let version = field(spec, "version")?;
    let output = cmd!(sh, "cargo {command} --version")
        .read()
        .map_err(|error| {
            fail(format!("{error}; run cargo xtask install-tools {name}"));
        })?;
    if output.split_whitespace().last() != Some(version.as_str()) {
        return reject(format!(
            "expected {command} {version}, found {output}; run cargo xtask install-tools {name}"
        ));
    }
    Ok(())
}

/// Require an existing project input or generated artifact.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn require(path: &str, message: &str) -> TaskResult {
    if Path::new(path).is_file() {
        Ok(())
    } else {
        reject(message)
    }
}

fn argument<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
        .or_else(|| {
            args.iter()
                .find_map(|arg| arg.strip_prefix(&format!("{name}=")))
        })
}

/// Create the shared directory for generated reports.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn output_directory(sh: &Shell) -> TaskResult {
    sh.create_dir("target/tooling").map(|_| ()).map_err(fail)
}

/// Check the owned audit store without minimizing exemptions.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn vet(sh: &Shell, args: &[String]) -> TaskResult {
    let store = argument(args, "--store-path").unwrap_or("supply-chain");
    require(
        &format!("{store}/config.toml"),
        "Vet policy is absent. Read tooling/README.md; cargo xtask vet-init generates exemptions requiring owner review.",
    )?;
    require(
        &format!("{store}/audits.toml"),
        "Vet audits.toml is absent; repair the selected policy store.",
    )?;
    ensure(sh, "vet")?;
    cmd!(sh, "cargo vet --locked --no-minimize-exemptions {args...}")
        .run()
        .map_err(fail)
}

/// Run mutations in isolated copies of an explicit source scope.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn mutants(sh: &Shell, args: &[String]) -> TaskResult {
    if args.iter().any(|arg| arg == "--in-place") {
        return reject(
            "Use isolated mutation copies; --in-place is not supported by this wrapper.",
        );
    }
    if argument(args, "--file").is_none()
        && argument(args, "--package").is_none()
        && !args.iter().any(|arg| arg == "--workspace")
    {
        return reject(
            "Choose mutation scope: --file PATH, --package NAME, or explicit --workspace.",
        );
    }
    ensure(sh, "mutants")?;
    output_directory(sh)?;
    cmd!(
        sh,
        "cargo mutants --test-tool cargo --cargo-arg=--locked --timeout 60 --jobs 1 --output target/tooling/mutants {args...}"
    )
    .run()
    .map_err(fail)
}

/// Export LCOV from the selected Cargo tests.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn coverage(sh: &Shell, args: &[String]) -> TaskResult {
    ensure(sh, "coverage")?;
    sh.create_dir("target/tooling/coverage").map_err(fail)?;
    cmd!(sh, "cargo llvm-cov --workspace --all-features --locked --lcov --output-path target/tooling/coverage/lcov.info {args...}").run().map_err(fail)
}

/// Report complexity and coverage without a default score gate.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn crap(sh: &Shell, args: &[String]) -> TaskResult {
    let lcov = argument(args, "--lcov").unwrap_or("target/tooling/coverage/lcov.info");
    require(
        lcov,
        "LCOV input is missing; run cargo xtask coverage or select --lcov FILE.",
    )?;
    ensure(sh, "crap")?;
    output_directory(sh)?;
    if argument(args, "--lcov").is_some() {
        cmd!(
            sh,
            "cargo crap --workspace --format json --output target/tooling/crap.json {args...}"
        )
        .run()
        .map_err(fail)
    } else {
        cmd!(sh, "cargo crap --workspace --lcov {lcov} --format json --output target/tooling/crap.json {args...}").run().map_err(fail)
    }
}

/// Bound a selected campaign and detect lockfile drift.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn fuzz(sh: &Shell, args: &[String]) -> TaskResult {
    let Some(target) = args.first().filter(|arg| !arg.starts_with('-')) else {
        return reject(
            "Choose a configured fuzz target: cargo xtask fuzz TARGET [CORPUS_OR_ARTIFACT].",
        );
    };
    if args.len() > 2 {
        return reject(
            "Fuzz accepts a target and an optional corpus/artifact; use the upstream CLI for custom campaigns.",
        );
    }
    require(
        "fuzz/Cargo.toml",
        "No fuzz harness. Add an owned target and separate fuzz/Cargo.lock; see tooling/README.md.",
    )?;
    require(
        "fuzz/Cargo.lock",
        "Create and review fuzz/Cargo.lock before fuzzing.",
    )?;
    ensure(sh, "fuzz")?;
    let version = nightly()?;
    let before = fs::read("fuzz/Cargo.lock").map_err(fail)?;
    let corpus = &args[1..];
    let result = cmd!(
        sh,
        // -max_len reaches the 64 KiB query bound; -rss_limit_mb turns amplification
        // (preset fan-out) into a reported crash instead of a slow run.
        "cargo +{version} fuzz run {target} {corpus...} -- -max_total_time=30 -timeout=5 -max_len=65536 -rss_limit_mb=2048"
    )
    .run()
    .map_err(fail);
    if fs::read("fuzz/Cargo.lock").map_err(fail)? != before {
        return reject("Fuzz changed its lockfile; review the diff and repeat the campaign.");
    }
    result
}

/// Compare library declarations against an explicit release baseline.
///
/// # Errors
/// Returns an error on missing configuration or a failed operation.
fn semver(sh: &Shell, args: &[String]) -> TaskResult {
    if argument(args, "--baseline-rev").is_none() && argument(args, "--baseline-version").is_none()
    {
        return reject(
            "Select a public-library baseline with --baseline-rev REV or --baseline-version VERSION.",
        );
    }
    if !has_library(sh, args)? {
        return reject("Semver checks require a workspace library target.");
    }
    ensure(sh, "semver")?;
    cmd!(
        sh,
        "cargo semver-checks check-release --workspace --all-features {args...}"
    )
    .run()
    .map_err(fail)
}

/// Inspect target declarations independently of doctest opt-outs.
///
/// # Errors
/// Returns an error if Cargo metadata fails or its response is malformed.
fn has_library(sh: &Shell, args: &[String]) -> Result<bool, ()> {
    let manifest = argument(args, "--manifest-path").unwrap_or("Cargo.toml");
    let text = cmd!(
        sh,
        "cargo metadata --manifest-path {manifest} --no-deps --format-version 1 --locked"
    )
    .read()
    .map_err(fail)?;
    let data: serde_json::Value = serde_json::from_str(&text).map_err(fail)?;
    let packages = data["packages"]
        .as_array()
        .ok_or_else(|| fail("Cargo metadata lacks packages"))?;
    let mut kinds = packages
        .iter()
        .filter_map(|package| package["targets"].as_array())
        .flatten()
        .filter_map(|target| target["kind"].as_array())
        .flatten();
    Ok(kinds.any(|kind| {
        matches!(
            kind.as_str(),
            Some("lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro")
        )
    }))
}

/// Run a named optional lane, preserving upstream failure exits.
///
/// # Errors
/// Returns an error on missing configuration, tool/version problems, or failed checks.
pub fn run(sh: &Shell, task: &str, args: &[String]) -> TaskResult {
    match task {
        "tools" if args.is_empty() => {
            eprintln!("{}", catalog()?);
            Ok(())
        },
        "vet" => vet(sh, args),
        "vet-init" => {
            ensure(sh, "vet")?;
            eprintln!(
                "Initialization creates exemptions, not completed audits. Review every generated policy entry before requiring Vet."
            );
            cmd!(sh, "cargo vet init {args...}").run().map_err(fail)
        },
        "mutants" => mutants(sh, args),
        "miri" => {
            let version = nightly()?;
            cmd!(
                sh,
                "cargo +{version} miri test --workspace --locked {args...}"
            )
            .run()
            .map_err(fail)
        },
        "coverage" => coverage(sh, args),
        "crap" => crap(sh, args),
        "fuzz" => fuzz(sh, args),
        "semver" => semver(sh, args),
        _ => reject("Unknown optional task or unsupported arguments; see tooling/README.md."),
    }
}
