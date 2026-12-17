#!/usr/bin/env python3
"""Build Linux release artifacts (portable .tar.gz and Debian .deb package).

Uses only the Python standard library + `dpkg-deb`.
Shared by local developer builds and GitHub Actions (ci.yml / release.yml).
"""

from __future__ import annotations

import argparse
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

TARBALL_ROOT = "sudokooler-linux-x86_64"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build sudokooler Linux release tarball (.tar.gz) and Debian (.deb) package."
    )
    parser.add_argument("--out-dir", default="dist", help="Output directory (default: dist)")
    parser.add_argument(
        "--skip-build", action="store_true", help="Skip cargo build --release --bin sudokooler"
    )
    parser.add_argument("--binary", help="Path to compiled Linux sudokooler binary")
    parser.add_argument("--version", help="Override package version (defaults to Cargo.toml)")
    parser.add_argument("--arch", default="amd64", help="Debian architecture (default: amd64)")
    parser.add_argument(
        "--validate-only",
        action="store_true",
        help="Build and inspect dummy .tar.gz and .deb offline to validate packaging in CI",
    )
    return parser.parse_args()


def read_cargo_version(repo_root: Path) -> str:
    """Return the crate version from Cargo.toml, defaulting to 0.1.0."""
    cargo_toml = (repo_root / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"', cargo_toml)
    return match.group(1) if match else "0.1.0"


def write_lf_text(path: Path, content: str, mode: int) -> None:
    """Write UTF-8 text normalized to Unix LF endings and apply POSIX permissions."""
    path.write_bytes(content.replace("\r\n", "\n").encode("utf-8"))
    os.chmod(path, mode)


def build_tarball(repo_root: Path, binary_path: Path, out_dir: Path) -> Path:
    """Create the portable `sudokooler-linux-x86_64.tar.gz` release archive."""
    out_dir.mkdir(parents=True, exist_ok=True)
    tar_path = out_dir / f"{TARBALL_ROOT}.tar.gz"
    if tar_path.exists():
        tar_path.unlink()

    with tempfile.TemporaryDirectory(prefix="sudokooler-tar-") as tmp:
        stage = Path(tmp) / TARBALL_ROOT
        stage.mkdir(parents=True, exist_ok=True)

        dst_bin = stage / "sudokooler"
        shutil.copy2(binary_path, dst_bin)
        os.chmod(dst_bin, 0o755)

        for name in ("99-sudokooler.rules", "sudokooler.service"):
            content = (repo_root / "packaging" / name).read_text(encoding="utf-8")
            write_lf_text(stage / name, content, 0o644)

        for name in ("LICENSE", "README.md"):
            content = (repo_root / name).read_text(encoding="utf-8")
            write_lf_text(stage / name, content, 0o644)

        with tarfile.open(tar_path, "w:gz") as tf:
            for file_path in sorted(stage.iterdir()):
                tf.add(file_path, arcname=f"{TARBALL_ROOT}/{file_path.name}")

    return tar_path


def build_deb_from_binary(
    repo_root: Path,
    binary_path: Path,
    out_dir: Path,
    version: str,
    arch: str,
) -> Path:
    """Assemble and build a `.deb` package with udev rules and a systemd unit via `dpkg-deb`."""
    if not shutil.which("dpkg-deb"):
        raise RuntimeError("dpkg-deb not found; run on Debian/Ubuntu with dpkg installed.")

    out_dir.mkdir(parents=True, exist_ok=True)
    deb_path = out_dir / f"sudokooler_{version}_{arch}.deb"
    if deb_path.exists():
        deb_path.unlink()

    service_src = (repo_root / "packaging" / "sudokooler.service").read_text(encoding="utf-8")
    if "ExecStart=/usr/local/bin/sudokooler" not in service_src:
        raise RuntimeError("Expected ExecStart=/usr/local/bin/sudokooler in packaging/sudokooler.service")
    service_deb = service_src.replace(
        "ExecStart=/usr/local/bin/sudokooler", "ExecStart=/usr/bin/sudokooler"
    )

    rules_src = (repo_root / "packaging" / "99-sudokooler.rules").read_text(encoding="utf-8")

    with tempfile.TemporaryDirectory(prefix="sudokooler-deb-") as tmp:
        root = Path(tmp) / "pkg"
        debian_dir = root / "DEBIAN"
        bin_dir = root / "usr" / "bin"
        udev_dir = root / "lib" / "udev" / "rules.d"
        systemd_dir = root / "lib" / "systemd" / "system"
        doc_dir = root / "usr" / "share" / "doc" / "sudokooler"

        for d in (debian_dir, bin_dir, udev_dir, systemd_dir, doc_dir):
            d.mkdir(parents=True, exist_ok=True)
        os.chmod(debian_dir, 0o755)

        dst_bin = bin_dir / "sudokooler"
        shutil.copy2(binary_path, dst_bin)
        os.chmod(dst_bin, 0o755)

        write_lf_text(udev_dir / "99-sudokooler.rules", rules_src, 0o644)
        write_lf_text(systemd_dir / "sudokooler.service", service_deb, 0o644)
        shutil.copy2(repo_root / "LICENSE", doc_dir / "copyright")
        os.chmod(doc_dir / "copyright", 0o644)
        shutil.copy2(repo_root / "README.md", doc_dir / "README.md")
        os.chmod(doc_dir / "README.md", 0o644)

        total_bytes = sum(p.stat().st_size for p in root.rglob("*") if p.is_file())
        installed_kib = max(1, math.ceil(total_bytes / 1024))

        control = (
            "Package: sudokooler\n"
            f"Version: {version}\n"
            "Section: utils\n"
            "Priority: optional\n"
            f"Architecture: {arch}\n"
            f"Installed-Size: {installed_kib}\n"
            "Maintainer: BGW-10 <BGW-10@users.noreply.github.com>\n"
            "Depends: libudev1\n"
            "Homepage: https://github.com/BGW-10/sudokooler\n"
            "Description: Lightweight USB HID daemon for Sudokoo CPU cooler displays\n"
            " Drives digital segmented displays on Sudokoo CPU coolers (such as the\n"
            " SK700V) via USB HID using Linux sysfs/procfs telemetry with udev rules\n"
            " and an optional systemd service.\n"
        )
        write_lf_text(debian_dir / "control", control, 0o644)

        postinst = (
            "#!/bin/sh\n"
            "set -e\n\n"
            "if command -v udevadm >/dev/null 2>&1; then\n"
            "    udevadm control --reload-rules >/dev/null 2>&1 || true\n"
            "    udevadm trigger --subsystem-match=hidraw >/dev/null 2>&1 || true\n"
            "fi\n\n"
            "if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then\n"
            "    systemctl daemon-reload >/dev/null 2>&1 || true\n"
            "    if [ \"$1\" = \"configure\" ] && [ -z \"$2\" ]; then\n"
            "        systemctl enable --now sudokooler.service >/dev/null 2>&1 || true\n"
            "    else\n"
            "        systemctl try-restart sudokooler.service >/dev/null 2>&1 || true\n"
            "    fi\n"
            "fi\n"
        )
        write_lf_text(debian_dir / "postinst", postinst, 0o755)

        prerm = (
            "#!/bin/sh\n"
            "set -e\n\n"
            "if [ \"$1\" = \"remove\" ] && [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then\n"
            "    systemctl stop sudokooler.service >/dev/null 2>&1 || true\n"
            "    systemctl disable sudokooler.service >/dev/null 2>&1 || true\n"
            "fi\n"
        )
        write_lf_text(debian_dir / "prerm", prerm, 0o755)

        postrm = (
            "#!/bin/sh\n"
            "set -e\n\n"
            "if [ \"$1\" = \"remove\" ] || [ \"$1\" = \"purge\" ]; then\n"
            "    if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then\n"
            "        systemctl daemon-reload >/dev/null 2>&1 || true\n"
            "    fi\n"
            "    if command -v udevadm >/dev/null 2>&1; then\n"
            "        udevadm control --reload-rules >/dev/null 2>&1 || true\n"
            "    fi\n"
            "fi\n"
        )
        write_lf_text(debian_dir / "postrm", postrm, 0o755)

        subprocess.run(
            ["dpkg-deb", "--build", "--root-owner-group", str(root), str(deb_path)],
            check=True,
        )

    return deb_path


def validate_offline(repo_root: Path, arch: str) -> None:
    """Validate `.tar.gz` and `.deb` packaging offline with a dummy executable."""
    with tempfile.TemporaryDirectory(prefix="sudokooler-linux-ci-") as tmp:
        tmp_path = Path(tmp)
        dummy_bin = tmp_path / "sudokooler"
        dummy_bin.write_bytes(b"#!/bin/sh\nexit 0\n")
        os.chmod(dummy_bin, 0o755)

        out_dir = tmp_path / "out"
        tar_path = build_tarball(repo_root, dummy_bin, out_dir)
        expected_members = {
            f"{TARBALL_ROOT}/sudokooler",
            f"{TARBALL_ROOT}/99-sudokooler.rules",
            f"{TARBALL_ROOT}/sudokooler.service",
            f"{TARBALL_ROOT}/LICENSE",
            f"{TARBALL_ROOT}/README.md",
        }
        with tarfile.open(tar_path, "r:gz") as tf:
            actual_members = {m.name for m in tf.getmembers()}
        missing = expected_members - actual_members
        if missing:
            raise RuntimeError(f"Tarball missing expected members: {sorted(missing)}")

        deb_path = build_deb_from_binary(repo_root, dummy_bin, out_dir, "0.0.0-ci", arch)
        subprocess.run(["dpkg-deb", "--info", str(deb_path)], check=True)
        subprocess.run(["dpkg-deb", "--contents", str(deb_path)], check=True)


def main() -> int:
    args = parse_args()
    repo_root = Path(__file__).resolve().parent.parent

    if args.validate_only:
        validate_offline(repo_root, args.arch)
        return 0

    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = repo_root / out_dir

    bin_path = Path(args.binary) if args.binary else repo_root / "target" / "release" / "sudokooler"

    if not args.skip_build:
        print("[1/3] Building sudokooler Linux release binary...")
        subprocess.run(["cargo", "build", "--release", "--bin", "sudokooler"], cwd=repo_root, check=True)
    else:
        print("[1/3] Skipping cargo build (--skip-build).")

    if not bin_path.is_file():
        raise FileNotFoundError(f"Release binary not found at '{bin_path}'.")

    version = args.version or read_cargo_version(repo_root)
    print(f"[2/3] Creating tarball ({TARBALL_ROOT}.tar.gz)...")
    tar_path = build_tarball(repo_root, bin_path, out_dir)
    print(f"Tarball ready: {tar_path}")

    print(f"[3/3] Packaging Debian archive (v{version}, {args.arch})...")
    deb_path = build_deb_from_binary(repo_root, bin_path, out_dir, version, args.arch)
    print(f"Debian package ready: {deb_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
