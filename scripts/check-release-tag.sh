#!/usr/bin/env bash
# Fail unless TAG (vX.Y.Z) equals the version of every publishable crate and every internal
# requirement between them is the exact pin `=X.Y.Z` (the crates release in lockstep).
#
# Reads `cargo metadata --no-deps` (no build scripts run, no network), so the check does not
# depend on how a manifest spells or orders a dependency's keys.
set -euo pipefail

tag="${1:?usage: check-release-tag.sh vX.Y.Z}"
expected="${tag#v}"
if [[ ! "$expected" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "error: tag '$tag' is not of the form vMAJOR.MINOR.PATCH" >&2
  exit 1
fi

python=python3
command -v "$python" >/dev/null 2>&1 || python=python
command -v "$python" >/dev/null 2>&1 || { echo "error: python3 is required" >&2; exit 1; }

cargo metadata --no-deps --format-version 1 --offline |
  EXPECTED="$expected" "$python" -I -c '
import json, os, sys

expected = os.environ["EXPECTED"]
crates = ("rdump-contracts", "rdump", "rdump-mcp")
packages = {p["name"]: p for p in json.load(sys.stdin)["packages"]}
errors = []
for name in crates:
    package = packages.get(name)
    if package is None:
        errors.append(f"publishable crate {name} is not a workspace member")
        continue
    version = package["version"]
    if version != expected:
        errors.append(f"{name} has version {version!r}, tag requires {expected!r}")
    for dep in package["dependencies"]:
        target, req, kind = dep["name"], dep["req"], dep["kind"] or "normal"
        if target not in crates:
            continue
        # A path dependency without `version` cannot be published; any other requirement
        # (caret, tilde, wildcard) lets a consumer resolve a different internal crate.
        if req != "=" + expected:
            errors.append(
                f"{name} -> {target} ({kind}) requires {req!r}; "
                f"it must be the exact pin ={expected}"
            )
for error in errors:
    print(f"error: {error}", file=sys.stderr)
sys.exit(1 if errors else 0)
'
