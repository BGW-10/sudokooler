"""Offline regression tests for release versioning and bundled downloads."""

import hashlib
from pathlib import Path
import tempfile
import unittest

from bundle_windows import download_verified
from version import read_cargo_version, sync_version


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.manifest = self.root / "Cargo.toml"
        self.lock = self.root / "Cargo.lock"
        self.manifest.write_text('[package]\nname = "sudokooler"\nversion = "1.0.0"\n')

    def test_sync_changes_only_the_local_package(self):
        dependency = '[[package]]\nname = "other"\nversion = "1.0.0"\n'
        local = '[[package]]\nname = "sudokooler"\nversion = "1.0.0"\n'
        self.lock.write_text(dependency + local)

        sync_version(self.root, "v1.2.3")

        self.assertEqual(read_cargo_version(self.root), "1.2.3")
        self.assertEqual(self.lock.read_text(), dependency + local.replace("1.0.0", "1.2.3"))

    def test_stale_lockfile_leaves_manifest_unchanged(self):
        self.lock.write_text('[[package]]\nname = "sudokooler"\nversion = "0.9.0"\n')
        with self.assertRaisesRegex(ValueError, "Cargo.lock"):
            sync_version(self.root, "v1.2.3")
        self.assertEqual(read_cargo_version(self.root), "1.0.0")

    def test_only_verified_downloads_are_staged(self):
        asset = self.root / "asset"
        staged = self.root / "staged"
        asset.write_bytes(b"original")
        digest = hashlib.sha256(asset.read_bytes()).hexdigest()
        download_verified(asset.as_uri(), staged, digest)
        self.assertEqual(staged.read_bytes(), b"original")

        asset.write_bytes(b"modified")
        with self.assertRaisesRegex(RuntimeError, "SHA-256 mismatch"):
            download_verified(asset.as_uri(), staged, digest)
        self.assertEqual(staged.read_bytes(), b"original")
