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
        self.strategy = checkout / "crates/core/examples/twap.straml"
        self.strategy.parent.mkdir(parents=True)
        self.strategy.write_text("strategy twap")
        self.clock = self.strategy.with_name("clock.straml")
        self.clock.write_text("strategy clock")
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

    def test_build_uses_one_verified_shared_archive(self):
        destination = self.root / "dist"

        def build_wheel(args, *, cwd, env, check):
            self.assertEqual(args[:2], ["maturin", "build"])
            self.assertEqual((cwd / "crates/core/src/lib.rs").read_bytes(), self.src.read_bytes())
            output = args[args.index("--out") + 1]
            output.mkdir()
            (output / "backteste_rs-fixture.whl").write_bytes(b"wheel")

        with (
            patch("subprocess.check_output", return_value=b""),
            patch("subprocess.run", side_effect=build_wheel) as run,
            patch("build_distribution.check_wheel"),
        ):
            build_distribution.build(destination, source_dir=self.root)
            run.assert_called_once()
            self.assertEqual((destination / self.source.name).read_bytes(), self.source.read_bytes())
            self.src.write_text("changed")
            with self.assertRaisesRegex(ValueError, "lib.rs"):
                build_distribution.build(self.root / "second", source_dir=self.root)
            run.assert_called_once()

    def test_wheel_matrix_requires_every_platform_and_interpreter_once(self):
        wheels = [
            Path(f"backteste_rs-fixture-{py}-{py}-{platform}.whl")
            for py in ("cp312", "cp313", "cp314")
            for platform in ("manylinux_2_34_x86_64", "win_amd64", "macosx_11_0_arm64")
        ]
        verify_distribution.check_matrix(self.source, wheels)
        with self.assertRaisesRegex(ValueError, "Missing wheels"):
            verify_distribution.check_matrix(self.source, wheels[:-1])
        for last in [
            wheels[0],
            Path("backteste_rs-other-cp314-cp314-macosx_11_0_arm64.whl"),
            Path("backteste_rs-fixture-cp314-cp313-macosx_11_0_arm64.whl"),
        ]:
            with self.subTest(wheel=last), self.assertRaisesRegex(ValueError, "Unexpected"):
                verify_distribution.check_matrix(self.source, [*wheels[:-1], last])

    def test_clock_program_is_part_of_the_distribution_contract(self):
        self.clock.write_text("strategy changed")
        with tarfile.open(self.source) as archive, self.assertRaisesRegex(
            ValueError, "Different source file: crates/core/examples/clock.straml"
        ):
            verify_distribution.check_source(archive)

    def test_strategy_source_must_match_the_checkout(self):
        self.strategy.write_text("strategy different")
        with tarfile.open(self.source) as archive, self.assertRaisesRegex(
            ValueError, "Different source file: crates/core/examples/twap.straml"
        ):
            verify_distribution.check_source(archive)

    def test_extra_non_source_files_cannot_enter_the_distribution(self):
        with tarfile.open(self.source, "w:gz") as archive:
            for path in verify_distribution.ROOT.rglob("*"):
                if path.is_file():
                    archive.add(path, "backteste_rs-fixture/" + str(path.relative_to(verify_distribution.ROOT)))
            archive.add(self.src, "backteste_rs-fixture/orders.csv")
        with tarfile.open(self.source) as archive, self.assertRaisesRegex(ValueError, "orders.csv"):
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

    def test_release_is_never_visible_as_one_of_two_packages(self):
        wheel = self.root / "dummy.whl"
        wheel.write_bytes(b"fixture")
        dest = self.root / "new" / "release"
        with (
            patch("os.fsync", side_effect=OSError("interrupted")),
            self.assertRaisesRegex(OSError, "interrupted"),
        ):
            build_distribution.publish(self.source, wheel, dest)
        self.assertFalse(dest.exists())
        with self.assertRaises(FileNotFoundError):
            build_distribution.publish(self.source, self.root / "missing.whl", dest)
        self.assertEqual(list(dest.parent.iterdir()), [])
        build_distribution.publish(self.source, wheel, dest)
        for path in (self.source, wheel):
            self.assertEqual(path.read_bytes(), (dest / path.name).read_bytes())

    def test_concurrent_writer_owns_even_an_empty_destination(self):
        wheel = self.root / "dummy.whl"
        wheel.write_bytes(b"fixture")
        dest = self.root / "release"
        dest.mkdir()
        original = dest.stat().st_ino
        with self.assertRaises(FileExistsError):
            build_distribution.publish(self.source, wheel, dest)
        self.assertEqual(dest.stat().st_ino, original)
        self.assertEqual(list(dest.iterdir()), [])

    def test_published_distribution_survives_parent_sync_error(self):
        wheel = self.root / "dummy.whl"
        wheel.write_bytes(b"fixture")
        dest = self.root / "release"
        with (
            patch.object(build_distribution, "_sync_directory", side_effect=[None, OSError()]),
            self.assertRaisesRegex(OSError, "already published"),
        ):
            build_distribution.publish(self.source, wheel, dest)
        self.assertEqual((dest / wheel.name).read_bytes(), b"fixture")
        self.assertEqual((dest / self.source.name).read_bytes(), self.source.read_bytes())

    def test_notices_keep_reviewed_version_on_write_failure(self):
        import notices

        out = self.root / "notices"
        out.write_bytes(b"reviewed")
        with patch.object(notices, "OUT", out):
            with patch("os.fsync", side_effect=OSError("full")), self.assertRaises(OSError):
                notices.write_notices("unpublished")
            self.assertEqual(out.read_bytes(), b"reviewed")
            notices.write_notices("new")
        self.assertEqual(out.read_bytes(), b"new")
