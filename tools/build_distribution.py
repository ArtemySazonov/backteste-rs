"""Build the distribution from the checkout and exercise a clean sdist build."""

import argparse
import ctypes
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

from verify_distribution import ROOT, check_source, check_wheel


def _rename_new(source, destination):
    """Use a single no-replace operation even for empty destination directories."""
    if os.name == "nt":
        return os.rename(source, destination)
    library = ctypes.CDLL(None, use_errno=True)
    src, dst = os.fsencode(source), os.fsencode(destination)
    if sys.platform.startswith("linux") and hasattr(library, "renameat2"):
        # AT_FDCWD and RENAME_NOREPLACE
        result = library.renameat2(-100, src, -100, dst, 1)
    elif sys.platform == "darwin" and hasattr(library, "renamex_np"):
        result = library.renamex_np(src, dst, 4)  # RENAME_EXCL
    else:
        raise OSError("no exclusive directory rename on this build host")
    if result:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), str(destination))


def _sync_directory(path):
    if os.name == "posix":
        fd = os.open(path, os.O_DIRECTORY | os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def publish(source, wheel, destination):
    """Never expose a partial pair, including across build and release volumes."""
    parent = destination.parent
    new_entries = []
    for path in (parent, *parent.parents):
        if path.exists():
            break
        new_entries.append(path.parent)
    parent.mkdir(parents=True, exist_ok=True)
    for path in new_entries:
        _sync_directory(path)

    with tempfile.TemporaryDirectory(dir=parent, prefix=".distribution-") as work:
        stage = Path(work) / "dist"
        stage.mkdir()
        for path in (source, wheel):
            with path.open("rb") as src, (stage / path.name).open("xb") as target:
                shutil.copyfileobj(src, target)
                target.flush()
                os.fsync(target.fileno())
        _sync_directory(stage)
        _rename_new(stage, destination)
        try:
            _sync_directory(parent)
            _sync_directory(work)
        except OSError as error:
            raise OSError(f"{destination} already published, directory durability uncertain") from error


def build(destination, offline=False, source_dir=None):
    destination = destination.absolute()
    if os.path.lexists(destination):
        raise FileExistsError("Choose a new distribution directory")
    if subprocess.check_output(
        ["git", "--no-optional-locks", "status", "--porcelain", "--untracked-files=normal"],
        cwd=ROOT,
    ):
        raise ValueError("Build a release from a clean Git checkout")

    # The archive has reproducible timestamps. A shared Cargo target can
    # silently supply an older extension even if every input source changed.
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        dist = root / "dist"
        env = dict(
            os.environ,
            CARGO_TARGET_DIR=str(root / "target"),
            CARGO_BUILD_BUILD_DIR=str(root / "build"),
        )
        if offline:
            env["CARGO_NET_OFFLINE"] = "true"
        if source_dir is None:
            subprocess.run(["maturin", "sdist", "--out", dist], cwd=ROOT, env=env, check=True)
            source_dir = dist
        (source,) = source_dir.glob("backteste_rs-*.tar.gz")
        with tarfile.open(source) as archive:
            prefix = check_source(archive)
            archive.extractall(root, filter="data")
        subprocess.run(
            [
                "maturin",
                "build",
                "--release",
                "--locked",
                *(["--offline"] if offline else []),
                "--interpreter",
                sys.executable,
                "--out",
                dist,
            ],
            cwd=root / prefix,
            env=env,
            check=True,
        )
        (wheel,) = dist.glob("backteste_rs-*.whl")
        check_wheel(wheel)
        publish(source, wheel, destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--source-dir", type=Path, help="build from one existing sdist")
    args = parser.parse_args()
    build(args.destination, args.offline, args.source_dir)
