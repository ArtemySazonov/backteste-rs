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
NUMBER = r"(?:0|[1-9][0-9]*)"
BASE = rf"{NUMBER}\.{NUMBER}\.{NUMBER}"
VERSION = re.compile(rf"({BASE})(?:\.rc({NUMBER}))?")
MASTER = "refs/remotes/origin/master"
DEV = "refs/remotes/origin/dev"
FEATURE_MERGE = re.compile(
    r"Merge pull request #\d+ from [^/\s]+/feature/(\S+)"
    r"|Merge branch 'feature/([^']+)'(?: into dev)?"
)


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def version():
    # PEP 440 normalizes 0.5.0.rc1 to 0.5.0rc1 in distribution filenames.
    value = tomllib.loads((ROOT / "pyproject.toml").read_text())["project"]["version"]
    if not re.fullmatch(rf"{BASE}(?:rc{NUMBER})?", value):
        raise ValueError("Expected a stable or normalized Python RC version")
    return value.replace("rc", ".rc")


def features():
    """Return distinct integrations on the candidate's first-parent history."""
    if git("rev-parse", "--is-shallow-repository") == "true":
        raise ValueError("Fetch full history before calculating a release candidate")
    sync = git("merge-base", MASTER, "HEAD")
    # A sync can bring master in as a second parent. Only take descendants
    # of that sync point, excluding the inner history of merged branches.
    history = git(
        "log",
        "--first-parent",
        "--ancestry-path",
        f"{sync}..HEAD",
        "--format=%P%x00%s%x00%(trailers:key=Feature,valueonly,separator=%x1f)",
    )
    names = set()
    for line in history.splitlines():
        parents, subject, trailers = line.split("\0")
        if trailers:
            for name in trailers.split("\x1f"):
                name = name.strip().removeprefix("feature/")
                if not name or any(c.isspace() for c in name):
                    raise ValueError(f"Expected a feature identifier in {subject}")
                names.add(name)
        elif len(parents.split()) > 1 and (merge := FEATURE_MERGE.fullmatch(subject)):
            names.add(merge[1] or merge[2])
    return names


def candidate(base):
    if not re.fullmatch(BASE, base):
        raise ValueError("Expected MAJOR.MINOR.PATCH")
    return f"{base}.rc{len(features())}"


def version_key(match):
    base, rc = match.groups()
    # A final release follows all candidates of the same numeric version.
    return (*map(int, base.split(".")), rc is None, int(rc or 0))


def check_release(tag, expected):
    parsed = VERSION.fullmatch(expected)
    if not parsed or tag != "v" + expected:
        raise ValueError("Tag must match the package version")
    ref = "refs/tags/" + tag
    head = git("rev-parse", "HEAD")
    if git("cat-file", "-t", ref) != "tag" or git("rev-parse", ref + "^{}") != head:
        raise ValueError("Expected an annotated tag on this commit")
    base, rc = parsed.groups()
    branch = MASTER if rc is None else DEV
    if head not in git("rev-list", "--first-parent", branch).splitlines():
        raise ValueError(f"Release commit must be on the first-parent history of {branch}")
    if rc is not None:
        if git("merge-base", MASTER, "HEAD") == head:
            raise ValueError("Release candidate is already on master")
        required = candidate(base)
        if expected != required:
            raise ValueError(f"Feature count requires v{required}")
    for previous in git("tag", "--list", "v*").splitlines():
        prior = VERSION.fullmatch(previous[1:])
        if prior and version_key(prior) > version_key(parsed):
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
    python_version = release.replace(".rc", "rc")
    archive = dist / f"backteste_rs-{python_version}.tar.gz"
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
    parser.add_argument("dist", type=Path, nargs="?")
    parser.add_argument("layout", type=Path, nargs="?")
    parser.add_argument(
        "--candidate",
        metavar="MAJOR.MINOR.PATCH",
        help="print the expected dev tag for HEAD without publishing",
    )
    parser.add_argument("--publish-tag")
    args = parser.parse_args()
    if args.candidate is not None:
        if args.dist or args.layout or args.publish_tag:
            parser.error("--candidate takes only the base version")
        print("v" + candidate(args.candidate))
    elif args.dist and args.layout:
        build(args.dist, args.layout, args.publish_tag)
    else:
        parser.error("provide both dist and layout")
