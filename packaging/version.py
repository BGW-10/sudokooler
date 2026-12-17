"""Read the package version or sync it from a release workflow's Git tag."""

from __future__ import annotations

import os
from pathlib import Path
import re

VERSION_FIELD = re.compile(r'(?m)^version\s*=\s*"([^"]+)"')


def read_cargo_version(repo_root: Path) -> str:
    cargo_toml = (repo_root / "Cargo.toml").read_text(encoding="utf-8")
    match = VERSION_FIELD.search(cargo_toml)
    if not match:
        raise ValueError("version field not found in Cargo.toml")
    return match.group(1)


def sync_version(repo_root: Path, tag: str) -> None:
    version = tag.removeprefix("v")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?", version):
        raise ValueError(f"Expected a release tag like v1.2.3, got {tag!r}")

    manifest = repo_root / "Cargo.toml"
    lockfile = repo_root / "Cargo.lock"
    current = read_cargo_version(repo_root)
    locked = lockfile.read_text(encoding="utf-8")
    # Only change the local package. Cargo --locked checks the dependency graph.
    package = '[[package]]\nname = "sudokooler"\nversion = '
    old = f'{package}"{current}"'
    if locked.count(old) != 1:
        raise ValueError(f"Expected exactly one sudokooler {current} entry in Cargo.lock")

    updated = VERSION_FIELD.sub(f'version = "{version}"', manifest.read_text(encoding="utf-8"), count=1)
    manifest.write_text(updated, encoding="utf-8")
    lockfile.write_text(locked.replace(old, f'{package}"{version}"'), encoding="utf-8")
    print(f"Synced Cargo.toml and Cargo.lock to {version}")


if __name__ == "__main__":
    sync_version(Path(__file__).resolve().parent.parent, os.environ["TAG_NAME"])
