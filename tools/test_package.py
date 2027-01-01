"""Release checks use disposable repositories and never contact GHCR."""

import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import package


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        root = Path(work.name)
        self.enterContext(patch.object(package, "ROOT", root))
        package.git("init", "-q")
        package.git("config", "user.name", "test")
        package.git("config", "user.email", "test@example.invalid")
        package.git("commit", "-q", "--allow-empty", "-m", "release")
        self.branch = "refs/remotes/origin/dev/backteste-rs"
        package.git("update-ref", self.branch, "HEAD")
        package.git("tag", "-a", "v0.10.0", "-m", "release")

    def test_only_stable_versions(self):
        for value in ("0.10.0", "1.0.0", "99.10.23"):
            self.assertRegex(value, "^" + package.VERSION.pattern + "$")
        for value in (
            "dev",
            "1",
            "1.0",
            "1.00.0",
            "00.1.1",
            "v1.0.0",
            "1.0.1-rc.2",
            "1.1.0+build",
        ):
            self.assertIsNone(package.VERSION.fullmatch(value))

    def test_previous_release_and_out_of_order_tags_compare_numerically(self):
        package.git("tag", "v0.9.9")
        package.check_release("v0.10.0", "0.10.0")
        package.git("tag", "v0.11.0")
        with self.assertRaisesRegex(ValueError, "newer"):
            package.check_release("v0.10.0", "0.10.0")

    def test_tag_must_match_version_head_and_development_line(self):
        with self.assertRaisesRegex(ValueError, "match"):
            package.check_release("v0.10.0", "0.10.1")
        package.git("tag", "v0.10.1")
        with self.assertRaisesRegex(ValueError, "annotated"):
            package.check_release("v0.10.1", "0.10.1")
        package.git("commit", "-q", "--allow-empty", "-m", "unmerged")
        with self.assertRaisesRegex(ValueError, "annotated"):
            package.check_release("v0.10.0", "0.10.0")
        package.git("tag", "-a", "v0.11.0", "-m", "unmerged")
        with self.assertRaises(subprocess.CalledProcessError):
            package.check_release("v0.11.0", "0.11.0")

    def test_never_replace_an_existing_package_or_ignore_registry_failure(self):
        for code, output, error, expected in (
            (0, b"other", b"", ValueError),
            (1, b"", b"401 Unauthorized", RuntimeError),
            (1, b"", b"network timeout", RuntimeError),
        ):
            with patch.object(subprocess, "run") as run:
                run.return_value = subprocess.CompletedProcess([], code, output, error)
                with self.assertRaises(expected):
                    package.publish("layout", "0.10.0", b"manifest")
                run.assert_called_once()

    def test_verified_retry_and_first_publication(self):
        for code, error, calls in (
            (0, b"", 1),
            (1, b"manifest unknown", 2),
            (1, b"404 not found", 2),
        ):
            with patch.object(subprocess, "run") as run:
                run.return_value = subprocess.CompletedProcess(
                    [], code, b"manifest", error
                )
                package.publish("layout", "0.10.0", b"manifest")
                self.assertEqual(run.call_count, calls)

    def test_a_registry_rewrite_fails_readback(self):
        with (
            patch.object(subprocess, "check_output", return_value=b"different"),
            self.assertRaisesRegex(ValueError, "different manifest"),
        ):
            package.readback("repo:0.10.0", b"manifest", b"archive", local=False)
