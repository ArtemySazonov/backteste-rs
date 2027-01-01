"""Build the tested source package as an OCI artifact. Publish only annotated releases."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path

import tomllib
import verify_distribution

ROOT = Path(__file__).resolve().parents[1]
REPO = "https://github.com/ArtemySazonov/backteste-rs"
REGISTRY = "ghcr.io/artemysazonov/backteste-rs"
ARTIFACT = "application/vnd.backteste-rs.source.v1"
LAYER = ARTIFACT + "+gzip"
VERSION = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def version():
    value = tomllib.loads((ROOT / "pyproject.toml").read_text())["project"]["version"]
    if not VERSION.fullmatch(value):
        raise ValueError("Expected stable MAJOR.MINOR.PATCH")
    return value


def check_release(tag, expected):
    if tag != "v" + expected:
        raise ValueError("Tag must match the package version")
    ref = "refs/tags/" + tag
    if git("cat-file", "-t", ref) != "tag" or git("rev-parse", ref + "^{}") != git(
        "rev-parse", "HEAD"
    ):
        raise ValueError("Expected an annotated tag on this commit")
    git("merge-base", "--is-ancestor", "HEAD", "refs/remotes/origin/dev/backteste-rs")
    for previous in git("tag", "--list", "v*").splitlines():
        if VERSION.fullmatch(previous[1:]) and tuple(
            map(int, previous[1:].split("."))
        ) > tuple(map(int, expected.split("."))):
            raise ValueError(f"A newer release exists at {previous}")


def digest(content):
    return "sha256:" + hashlib.sha256(content).hexdigest()


def readback(target, manifest, archive, *, local):
    """Read through the tag and verify both manifest and archive bytes."""
    flags = ["--oci-layout"] if local else []
    actual = subprocess.check_output(["oras", "manifest", "fetch", *flags, target])
    if actual != manifest:
        raise ValueError("Registry returned a different manifest")
    layer = json.loads(actual)["layers"][0]
    if layer["digest"] != digest(archive) or layer["size"] != len(archive):
        raise ValueError("Incorrect source layer")
    pinned = target.rsplit(":", 1)[0] + "@" + layer["digest"]
    payload = subprocess.check_output(
        ["oras", "blob", "fetch", *flags, "-o", "-", pinned]
    )
    if payload != archive:
        raise ValueError("Registry returned different source bytes")


def publish(layout, release, manifest):
    # A retry may verify an existing package, but must never move its tag.
    target = f"{REGISTRY}:{release}"
    existing = subprocess.run(
        ["oras", "manifest", "fetch", target], capture_output=True, check=False
    )
    if existing.returncode == 0:
        if existing.stdout != manifest:
            raise ValueError(
                "Version already points to different contents. Bump the version."
            )
        return
    absent = (
        b"not found",
        b"manifest_unknown",
        b"manifest unknown",
        b"name unknown",
        b"404 page",
    )
    if not any(reason in existing.stderr.lower() for reason in absent):
        raise RuntimeError("Could not establish whether the release already exists")
    subprocess.run(["oras", "cp", "--from-oci-layout", layout, target], check=True)


def build(dist, layout, tag=None):
    release = version()
    if tag:
        check_release(tag, release)
    verify_distribution.main(dist)
    archive = dist / f"backteste_rs-{release}.tar.gz"
    revision = git("rev-parse", "HEAD")
    local = f"{layout.resolve()}:{release}"
    with tempfile.TemporaryDirectory() as work:
        path = Path(work) / "manifest.json"
        subprocess.run(
            [
                "oras",
                "push",
                "--oci-layout",
                "--export-manifest",
                path,
                "--artifact-type",
                ARTIFACT,
                "-a",
                f"org.opencontainers.image.source={REPO}",
                "-a",
                f"org.opencontainers.image.revision={revision}",
                "-a",
                f"org.opencontainers.image.version={release}",
                "-a",
                "org.opencontainers.image.created=" + git("show", "-s", "--format=%cI"),
                local,
                f"{archive.name}:{LAYER}",
            ],
            cwd=dist,
            check=True,
        )
        manifest = path.read_bytes()
    source = archive.read_bytes()
    readback(local, manifest, source, local=True)
    if tag:
        publish(local, release, manifest)
        readback(f"{REGISTRY}:{release}", manifest, source, local=False)
    print(f"Source {revision} v{release}")
    print(f"Package {REGISTRY}@{digest(manifest)}")
    print(f"Archive {digest(source)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dist", type=Path)
    parser.add_argument("layout", type=Path)
    parser.add_argument("--publish-tag")
    args = parser.parse_args()
    build(args.dist, args.layout, args.publish_tag)
