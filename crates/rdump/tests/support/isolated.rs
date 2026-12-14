// Spawns the `rdump` binary isolated from the developer's own configuration.
//
// The global config lives in the platform config directory, so a test that spawns the
// binary with the developer's environment reads their real presets (and fails when that
// file is invalid). Every spawn goes through `rdump` or `rdump_std`, which point `HOME`,
// `XDG_CONFIG_HOME`, `APPDATA` and `LOCALAPPDATA` at an empty per-test-binary directory; this
// also holds for release builds, where `RDUMP_TEST_CONFIG_DIR` is ignored. Tests that need a
// config directory still set their own `RDUMP_TEST_CONFIG_DIR` or `HOME` after this.
// In-process library code is isolated separately, by the `RDUMP_TEST_CONFIG_DIR` default in
// `.cargo/config.toml` (checked by `test_isolation_guard.rs`).
// `tests/test_isolation_guard.rs` fails if a test spawns the binary any other way.
//
// Included as `#[path = "support/isolated.rs"] mod isolated;` (or, from `common.rs`, which is
// also a module of other tests, through `include!`), always with a `dead_code` allowance:
// each test crate uses a subset of these helpers.

use std::path::PathBuf;
use std::sync::OnceLock;

/// An empty home directory shared by this test binary (under Cargo's per-target temp dir).
#[allow(
    clippy::expect_used,
    reason = "test fixture helper; failing to create the directory should abort the test"
)]
pub(crate) fn isolated_home() -> PathBuf {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("rdump-isolated-home")
            .join(env!("CARGO_CRATE_NAME"));
        std::fs::create_dir_all(home.join(".config")).expect("create the isolated home");
        home
    })
    .clone()
}

/// Environment overrides that keep the binary away from the developer's configuration.
pub(crate) fn isolation_env() -> [(&'static str, PathBuf); 4] {
    let home = isolated_home();
    [
        ("XDG_CONFIG_HOME", home.join(".config")),
        ("APPDATA", home.join("AppData").join("Roaming")),
        ("LOCALAPPDATA", home.join("AppData").join("Local")),
        ("HOME", home),
    ]
}

/// `assert_cmd` command for the `rdump` binary with an isolated configuration.
///
/// Not gated on `cli`: like the tests that call it, it must compile under
/// `--no-default-features` (the binary is then simply not built).
pub(crate) fn rdump() -> assert_cmd::Command {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    for (key, value) in isolation_env() {
        let _cmd = cmd.env(key, value);
    }
    cmd
}

/// `std::process::Command` for the `rdump` binary with an isolated configuration.
#[cfg(feature = "cli")]
pub(crate) fn rdump_std() -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_rdump"));
    let _cmd = cmd.envs(isolation_env());
    cmd
}
