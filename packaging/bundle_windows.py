#!/usr/bin/env python3
"""Build and package the self-contained Windows release bundle and installer.

Uses only the Python standard library (zero third-party dependencies).
Shared by local developer builds and GitHub Actions (ci.yml / release.yml).
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

BUNDLE_NAME = "sudokooler-windows-x86_64"
DEFAULT_ISCC = Path(r"C:\Program Files (x86)\Inno Setup 6\ISCC.exe")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build sudokooler release binaries, portable zip, and Inno Setup installer."
    )
    parser.add_argument("--out-dir", default="dist", help="Output directory (default: dist)")
    parser.add_argument("--skip-build", action="store_true", help="Skip cargo build --release --bins")
    parser.add_argument("--binary", help="Path to sudokooler.exe")
    parser.add_argument("--tray-binary", help="Path to sudokooler-tray.exe")
    parser.add_argument("--version", help="Override installer AppVersion (defaults to Cargo.toml)")
    parser.add_argument(
        "--require-installer",
        action="store_true",
        help="Fail if Inno Setup (iscc) is not available",
    )
    parser.add_argument(
        "--validate-iss-only",
        action="store_true",
        help="Validate packaging/sudokooler.iss offline with dummy staged files",
    )
    return parser.parse_args()


def read_cargo_version(repo_root: Path) -> str:
    """Return the crate version from Cargo.toml, defaulting to 0.1.0."""
    cargo_toml = (repo_root / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"', cargo_toml)
    return match.group(1) if match else "0.1.0"


def find_iscc() -> str | None:
    """Locate Inno Setup's ISCC.exe on PATH or at its default install location."""
    which = shutil.which("iscc")
    if which:
        return which
    if DEFAULT_ISCC.is_file():
        return str(DEFAULT_ISCC)
    return None


def compile_installer(
    iss_path: Path, app_version: str, stage_dir: Path, out_dir: Path, *, require: bool
) -> Path | None:
    """Compile the Inno Setup installer from staged files, optionally failing if ISCC is missing."""
    iscc = find_iscc()
    if not iscc:
        if require:
            raise RuntimeError("Inno Setup compiler (iscc) not found, and --require-installer was set.")
        print("Note: Inno Setup (iscc) not found; skipping sudokooler-setup.exe (portable zip is ready).")
        return None

    print(f"[5/5] Compiling Windows installer via Inno Setup ({iscc})...")
    subprocess.run(
        [
            iscc,
            f"/DAppVersion={app_version}",
            f"/DStageDir={stage_dir}",
            f"/DOutputDir={out_dir}",
            str(iss_path),
        ],
        check=True,
    )
    setup_path = out_dir / "sudokooler-setup.exe"
    if not setup_path.is_file():
        raise RuntimeError(f"Expected installer '{setup_path}' was not generated.")
    print(f"Installer ready: {setup_path}")
    return setup_path


def validate_iss_offline(repo_root: Path) -> None:
    """Validate packaging/sudokooler.iss offline using empty placeholder binaries."""
    iss_path = repo_root / "packaging" / "sudokooler.iss"
    with tempfile.TemporaryDirectory(prefix="sudokooler-iss-") as tmp:
        tmp_path = Path(tmp)
        stage = tmp_path / "stage"
        out_dir = tmp_path / "out"
        (stage / "pawnio").mkdir(parents=True, exist_ok=True)
        (stage / "installer").mkdir(parents=True, exist_ok=True)
        out_dir.mkdir(parents=True, exist_ok=True)

        for rel in (
            "sudokooler-tray.exe",
            "sudokooler.exe",
            "pawnio/AMDFamily17.bin",
            "pawnio/IntelMSR.bin",
            "installer/PawnIO_setup.exe",
        ):
            (stage / rel).write_bytes(b"")

        shutil.copy2(repo_root / "LICENSE", stage / "LICENSE")
        shutil.copy2(repo_root / "README.md", stage / "README.md")
        (stage / "THIRD_PARTY_LICENSES.txt").write_text("test\n", encoding="utf-8")

        compile_installer(iss_path, "0.0.0-ci", stage, out_dir, require=True)


def github_headers() -> dict[str, str]:
    """Build GitHub API request headers, including GITHUB_TOKEN when available."""
    headers = {"User-Agent": "sudokooler-release-bundler"}
    token = os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    return headers


def get_release_asset(repo: str, pattern: str) -> tuple[str, str, str]:
    """Return (tag_name, asset_name, download_url) for the first matching latest-release asset."""
    url = f"https://api.github.com/repos/{repo}/releases/latest"
    req = urllib.request.Request(url, headers=github_headers())
    with urllib.request.urlopen(req, timeout=30) as resp:
        release = json.loads(resp.read().decode("utf-8"))

    for asset in release.get("assets", []):
        name = asset.get("name", "")
        if fnmatch.fnmatch(name, pattern):
            return release["tag_name"], name, asset["browser_download_url"]

    raise RuntimeError(f"Could not find asset matching '{pattern}' in latest release of {repo}.")


def download_file(url: str, dst: Path) -> None:
    """Stream a remote file to `dst`."""
    req = urllib.request.Request(url, headers=github_headers())
    with urllib.request.urlopen(req, timeout=60) as resp, dst.open("wb") as out:
        shutil.copyfileobj(resp, out)


def write_zip(stage_dir: Path, zip_path: Path) -> None:
    """Archive all staged files under a top-level `BUNDLE_NAME/` directory."""
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for file_path in sorted(stage_dir.rglob("*")):
            if file_path.is_file():
                arcname = Path(BUNDLE_NAME) / file_path.relative_to(stage_dir)
                zf.write(file_path, arcname.as_posix())


def main() -> int:
    args = parse_args()
    repo_root = Path(__file__).resolve().parent.parent

    if args.validate_iss_only:
        validate_iss_offline(repo_root)
        return 0

    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = repo_root / out_dir

    bin_path = Path(args.binary) if args.binary else repo_root / "target" / "release" / "sudokooler.exe"
    tray_path = (
        Path(args.tray_binary)
        if args.tray_binary
        else repo_root / "target" / "release" / "sudokooler-tray.exe"
    )

    if not args.skip_build:
        print("[1/4] Building sudokooler release binaries...")
        subprocess.run(["cargo", "build", "--release", "--bins"], cwd=repo_root, check=True)
    else:
        print("[1/4] Skipping cargo build (--skip-build).")

    if not bin_path.is_file():
        raise FileNotFoundError(f"Release binary not found at '{bin_path}'.")
    if not tray_path.is_file():
        raise FileNotFoundError(f"Release tray binary not found at '{tray_path}'.")

    stage_dir = out_dir / BUNDLE_NAME
    zip_path = out_dir / f"{BUNDLE_NAME}.zip"
    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    if zip_path.exists():
        zip_path.unlink()

    pawnio_stage = stage_dir / "pawnio"
    installer_stage = stage_dir / "installer"
    pawnio_stage.mkdir(parents=True, exist_ok=True)
    installer_stage.mkdir(parents=True, exist_ok=True)

    print("[2/4] Downloading latest PawnIO installer and CPU modules...")
    setup_tag, setup_name, setup_url = get_release_asset("namazso/PawnIO.Setup", "PawnIO_setup*.exe")
    download_file(setup_url, installer_stage / "PawnIO_setup.exe")
    print(f"      Fetched {setup_name} ({setup_tag})")

    mod_tag, mod_name, mod_url = get_release_asset("namazso/PawnIO.Modules", "release_*.zip")
    with tempfile.TemporaryDirectory(prefix="sudokooler-mod-") as tmp:
        mod_zip = Path(tmp) / mod_name
        download_file(mod_url, mod_zip)
        with zipfile.ZipFile(mod_zip) as zf:
            for mod_file in ("AMDFamily17.bin", "IntelMSR.bin"):
                member = next(
                    (m for m in zf.namelist() if Path(m).name == mod_file and not m.endswith("/")),
                    None,
                )
                if not member:
                    raise RuntimeError(f"{mod_file} not found inside {mod_name}.")
                (pawnio_stage / mod_file).write_bytes(zf.read(member))
    print(f"      Extracted AMDFamily17.bin & IntelMSR.bin ({mod_tag})")

    print(f"[3/4] Staging bundle files into '{stage_dir}'...")
    shutil.copy2(bin_path, stage_dir / "sudokooler.exe")
    shutil.copy2(tray_path, stage_dir / "sudokooler-tray.exe")
    shutil.copy2(repo_root / "LICENSE", stage_dir / "LICENSE")
    shutil.copy2(repo_root / "README.md", stage_dir / "README.md")

    licenses = (
        "sudokooler Windows Release Bundle - Third-Party Licenses & Sources\n"
        "====================================================================\n\n"
        "1. sudokooler (sudokooler.exe, sudokooler-tray.exe)\n"
        "   License: MIT\n"
        "   Source:  https://github.com/BGW-10/sudokooler\n\n"
        f"2. PawnIO Driver Installer (installer\\PawnIO_setup.exe, version {setup_tag})\n"
        "   License: GPL-2.0\n"
        "   Source:  https://github.com/namazso/PawnIO\n\n"
        f"3. PawnIO CPU Modules (pawnio\\AMDFamily17.bin, pawnio\\IntelMSR.bin, version {mod_tag})\n"
        "   License: LGPL-2.1-or-later\n"
        "   Source:  https://github.com/namazso/PawnIO.Modules\n"
    )
    (stage_dir / "THIRD_PARTY_LICENSES.txt").write_text(licenses, encoding="utf-8")

    print(f"[4/4] Creating archive '{zip_path}'...")
    write_zip(stage_dir, zip_path)
    print(f"Bundle ready: {zip_path}")

    app_version = args.version or read_cargo_version(repo_root)
    compile_installer(
        repo_root / "packaging" / "sudokooler.iss",
        app_version,
        stage_dir,
        out_dir,
        require=args.require_installer,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
