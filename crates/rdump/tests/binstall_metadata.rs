//! `cargo binstall rdump` / `cargo binstall rdump-mcp` download the release archives named by
//! `[package.metadata.binstall]`. A rename on either side would silently send binstall to a
//! missing URL (it then falls back to compiling), so this test ties the manifests to the
//! release workflow's archive name, tag convention and per-target formats.

#[path = "support/linked_deps.rs"]
mod linked_deps;

use std::path::Path;

#[expect(
    clippy::panic,
    reason = "test fixture helper; an unreadable source should abort the test"
)]
fn read(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    // Windows checkouts may convert to CRLF; the assertions below match LF-joined lines.
    std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
        .replace("\r\n", "\n")
}

const PKG_URL: &str = "pkg-url = \"{ repo }/releases/download/v{ version }/{ name }-v{ version }-{ target }{ archive-suffix }\"";

#[test]
fn binstall_metadata_matches_the_release_archives() {
    let workflow = read("../../.github/workflows/rdump-mcp.yml");
    let release = read("../../scripts/release.sh");
    assert!(
        workflow.contains("archive=\"$bin-$TAG-$TARGET.$ARCHIVE_EXT\""),
        "archive name changed; update [package.metadata.binstall] pkg-url"
    );
    assert!(
        workflow.contains("for bin in rdump rdump-mcp; do"),
        "archived binaries changed"
    );
    assert!(
        workflow.contains(
            "tar -czf \"dist/$archive\" -C dist \"$bin$BIN_EXT\" LICENSE-MIT LICENSE-APACHE"
        ) && workflow.contains("./dist/LICENSE-MIT ./dist/LICENSE-APACHE"),
        "release archives must carry the license texts"
    );
    assert!(
        release.contains("TAG=\"v$VERSION\""),
        "tag convention changed"
    );
    for target in [
        "x86_64-unknown-linux-gnu",
        "x86_64-apple-darwin",
        "aarch64-apple-darwin",
    ] {
        assert!(
            workflow.contains(&format!(
                "target: {target}\n            archive_ext: tar.gz"
            )),
            "{target} is no longer a tar.gz release target"
        );
    }
    assert!(
        workflow.contains("target: x86_64-pc-windows-msvc\n            archive_ext: zip"),
        "windows is no longer a zip release target"
    );

    for manifest in ["Cargo.toml", "../rdump-mcp/Cargo.toml"] {
        let text = read(manifest);
        assert!(text.contains(PKG_URL), "{manifest}: pkg-url");
        assert!(
            text.contains("bin-dir = \"{ bin }{ binary-ext }\""),
            "{manifest}: archives hold the binary at their root"
        );
        assert!(
            text.contains(
                "[package.metadata.binstall.overrides.x86_64-pc-windows-msvc]\npkg-fmt = \"zip\""
            ),
            "{manifest}: windows archives are zip"
        );
    }
}
