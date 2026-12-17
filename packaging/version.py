"""Read the package version or sync it from a release workflow's Git tag."""

from __future__ import annotations

import os
from pathlib import Path
import re

VERSION_FIELD = re.compile(r'(?m)^version\s*=\s*"([^"]+)"')


def read_cargo_version(repo_root: Path) -> str:
    cargo_toml = (repo_root / "Cargo.toml").read_text(encoding="utf-8")
    match = VERSION_FIELD.search(cargo_toml)
    return match.group(1) if match else "0.1.0"


def sync_version(repo_root: Path, tag: str) -> None:
    version = tag.removeprefix("v")
    manifest = repo_root / "Cargo.toml"
    updated, count = VERSION_FIELD.subn(
        lambda _: f'version = "{version}"', manifest.read_text(encoding="utf-8"), count=1
    )
    if not count:
        raise ValueError("version field not found in Cargo.toml")
    manifest.write_text(updated, encoding="utf-8")
    print(f"Synced Cargo.toml version to {version}")


if __name__ == "__main__":
    sync_version(Path(__file__).resolve().parent.parent, os.environ["TAG_NAME"])
