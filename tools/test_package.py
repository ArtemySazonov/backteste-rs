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
        package.git("init", "-q", "-b", "dev")
        package.git("config", "user.name", "test")
        package.git("config", "user.email", "test@example.invalid")
        package.git("commit", "-q", "--allow-empty", "-m", "release")
        for branch in ("dev", "master"):
            package.git("update-ref", "refs/remotes/origin/" + branch, "HEAD")
        package.git("tag", "-a", "v0.10.0", "-m", "release")

    def test_stable_and_candidate_tags(self):
        for value in ("0.10.0", "1.0.0", "99.10.23", "0.11.0rc0", "0.11.0rc12"):
            self.assertRegex(value, "^" + package.VERSION.pattern + "$")
        for value in (
            "dev",
            "1",
            "1.0",
            "1.00.0",
            "00.1.1",
            "v1.0.0",
            "1.0.1-rc.2",
            "1.0.1.rc2",
            "1.0.1rc02",
            "1.0.1rc",
            "1.1.0+build",
        ):
            self.assertIsNone(package.VERSION.fullmatch(value))

    def test_previous_release_and_out_of_order_tags_compare_numerically(self):
        order = ["0.9.9", "0.10.0rc2", "0.10.0rc10", "0.10.0"]
        keys = [package.version_key(package.VERSION.fullmatch(v)) for v in order]
        self.assertEqual(keys, sorted(keys))
        package.git("tag", "v0.9.9")
        package.check_release("v0.10.0", "0.10.0")
        package.git("tag", "v0.11.0")
        with self.assertRaisesRegex(ValueError, "newer"):
            package.check_release("v0.10.0", "0.10.0")

    def test_stable_tag_must_match_version_head_and_master(self):
        with self.assertRaisesRegex(ValueError, "match"):
            package.check_release("v0.10.0", "0.10.1")
        package.git("tag", "v0.10.1")
        with self.assertRaisesRegex(ValueError, "annotated"):
            package.check_release("v0.10.1", "0.10.1")
        package.git("commit", "-q", "--allow-empty", "-m", "unmerged")
        with self.assertRaisesRegex(ValueError, "annotated"):
            package.check_release("v0.10.0", "0.10.0")
        package.git("tag", "-a", "v0.11.0", "-m", "unmerged")
        package.git("update-ref", package.DEV, "HEAD")
        with self.assertRaisesRegex(ValueError, "origin/master"):
            package.check_release("v0.11.0", "0.11.0")

    def integrate(self, branch, subject):
        package.git("switch", "-q", "-C", branch)
        package.git("commit", "-q", "--allow-empty", "-m", "work", "-m", "Feature: nested")
        package.git("switch", "-q", "dev")
        package.git("merge", "-q", "--no-ff", branch, "-m", subject)
        package.git("update-ref", package.DEV, "HEAD")

    def test_count_features_once_and_reset_after_promotion(self):
        self.integrate("feature/straml", "Merge pull request #2 from owner/feature/straml")
        self.integrate("feature/straml", "Merge branch 'feature/straml' into dev")
        self.integrate("fix/errors", "Merge pull request #9 from owner/fix/errors")
        package.git(
            "commit", "-q", "--allow-empty", "-m", "squash", "-m",
            "Feature: feature/straml\nFeature: fees",
        )
        self.assertEqual(package.features(), {"straml", "fees"})
        self.assertEqual(package.candidate("0.11.0"), "0.11.0rc2")
        package.git("update-ref", package.MASTER, "HEAD")
        package.git("commit", "-q", "--allow-empty", "-m", "docs")
        self.assertEqual(package.candidate("0.12.0"), "0.12.0rc0")

    def test_sync_from_master_starts_a_new_count(self):
        package.git("branch", "master")
        self.integrate("feature/old", "Merge branch 'feature/old' into dev")
        package.git("switch", "-q", "master")
        package.git("commit", "-q", "--allow-empty", "-m", "upstream")
        package.git("update-ref", package.MASTER, "HEAD")
        package.git("switch", "-q", "dev")
        package.git("merge", "-q", "master", "-m", "Sync master")
        self.integrate("feature/new", "Merge branch 'feature/new' into dev")
        self.assertEqual(package.features(), {"new"})

    def test_rc_checks_dev_lineage_feature_count_and_numeric_order(self):
        self.integrate("feature/straml", "Merge pull request #2 from owner/feature/straml")
        package.git("tag", "-a", "v0.11.0rc1", "-m", "first")
        package.check_release("v0.11.0rc1", "0.11.0rc1")
        package.git("tag", "-a", "v0.11.0rc10", "-m", "wrong count")
        with self.assertRaisesRegex(ValueError, "requires v0.11.0rc1"):
            package.check_release("v0.11.0rc10", "0.11.0rc10")
        with self.assertRaisesRegex(ValueError, "newer"):
            package.check_release("v0.11.0rc1", "0.11.0rc1")
        package.git("switch", "-q", "feature/straml")
        package.git("tag", "-a", "v0.12.0rc1", "-m", "side branch")
        with self.assertRaisesRegex(ValueError, "origin/dev"):
            package.check_release("v0.12.0rc1", "0.12.0rc1")

    def test_candidate_cannot_be_cut_after_promotion_to_master(self):
        self.integrate("feature/straml", "Merge branch 'feature/straml'")
        package.git("update-ref", package.MASTER, "HEAD")
        package.git("tag", "-a", "v0.11.0rc1", "-m", "already promoted")
        with self.assertRaisesRegex(ValueError, "already on master"):
            package.check_release("v0.11.0rc1", "0.11.0rc1")

    def test_python_version_is_the_release_version(self):
        project = package.ROOT / "pyproject.toml"
        for value in ("0.5.0rc1", "0.11.0rc12", "0.11.0"):
            project.write_text(f'[project]\nversion = "{value}"\n')
            self.assertEqual(package.version(), value)
        project.write_text('[project]\nversion = "0.5.0.rc1"\n')
        with self.assertRaisesRegex(ValueError, "PATCHrcN"):
            package.version()

    def test_dotted_tags_are_only_used_for_historical_ordering(self):
        package.git("tag", "-a", "v0.11.0.rc1", "-m", "historical candidate")
        with self.assertRaisesRegex(ValueError, "match"):
            package.check_release("v0.11.0.rc1", "0.11.0.rc1")
        with self.assertRaisesRegex(ValueError, "newer"):
            package.check_release("v0.10.0", "0.10.0")

    def test_candidate_cannot_replace_the_final_release(self):
        self.integrate("feature/straml", "Merge branch 'feature/straml'")
        package.git("tag", "-a", "v0.10.0rc1", "-m", "late")
        with self.assertRaisesRegex(ValueError, "newer"):
            package.check_release("v0.10.0rc1", "0.10.0rc1")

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
