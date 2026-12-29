"""The release job must build from clean source even with a warm Cargo cache."""

import os
import shutil
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import build_distribution
import verify_distribution


class DistributionTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.source = self.root / "backteste_rs-fixture.tar.gz"
        checkout = self.root / "checkout"
        checkout.mkdir()
        root_patch = patch.object(verify_distribution, "ROOT", checkout)
        root_patch.start()
        self.addCleanup(root_patch.stop)
        (checkout / "PKG-INFO").write_text(
            "Author: Artemy Sazonov\n"
            f"License-Expression: {verify_distribution.LICENSE_ID}\n"
            "License-File: LICENSE\nLicense-File: THIRD_PARTY_NOTICES\n"
        )
        self.src = checkout / "crates/core/src/lib.rs"
        self.src.parent.mkdir(parents=True)
        self.src.write_text("fn sample() {}")
        for name in (*verify_distribution.FILES, "Cargo.lock", "backteste_rs.pyi"):
            (checkout / name).write_text(name)
        with tarfile.open(self.source, "w:gz") as archive:
            for path in checkout.rglob("*"):
                if path.is_file():
                    archive.add(path, f"backteste_rs-fixture/{path.relative_to(checkout)}")

    def test_changed_sources_are_detected_before_build(self):
        self.src.write_text("fn different() {}")
        with tarfile.open(self.source) as archive, self.assertRaisesRegex(ValueError, "lib.rs"):
            verify_distribution.check_source(archive)

    def test_dirty_checkout_cannot_supply_release_inputs(self):
        with (
            patch("subprocess.check_output", return_value=b" M Cargo.lock"),
            self.assertRaisesRegex(ValueError, "clean Git"),
        ):
            build_distribution.build(self.root / "dist")

    def test_stale_destination_is_never_reused(self):
        with self.assertRaises(FileExistsError):
            build_distribution.build(self.root)

    def test_build_ignores_shared_targets_and_never_publishes_failed_builds(self):
        destination = self.root / "dist"
        stale = {"CARGO_TARGET_DIR": "stale", "CARGO_BUILD_BUILD_DIR": "stale"}

        def run(args, *, cwd, env, check):
            self.assertTrue(check)
            self.assertEqual(env["CARGO_NET_OFFLINE"], "true")
            for key in stale:
                self.assertTrue(Path(env[key]).is_absolute())
                self.assertFalse(Path(env[key]).exists())
            if args[1] == "sdist":
                dist = args[args.index("--out") + 1]
                dist.mkdir()
                shutil.copy(self.source, dist)
                return
            self.assertIn("--locked", args)
            self.assertIn("--release", args)
            self.assertEqual(cwd.name, "backteste_rs-fixture")
            self.assertTrue((cwd / "crates/core/src/lib.rs").is_file())
            raise RuntimeError("interrupted")

        with (
            patch.dict(os.environ, stale),
            patch("subprocess.check_output", return_value=b""),
            patch("subprocess.run", side_effect=run),
            self.assertRaisesRegex(RuntimeError, "interrupted"),
        ):
            build_distribution.build(destination, offline=True)
        self.assertFalse(destination.exists())
