# Install a versioned release

GitHub Packages carries one portable OCI artifact at `ghcr.io/artemysazonov/backteste-rs`. It contains the same source distribution that produced the tested Python wheel. Its Rust crates use exact local dependencies. Keep the Cargo workspace, license and notices together. ORAS downloads the artifact without starting a container.

Use ORAS 1.5, stable Rust, Python and an empty destination directory. Find the immutable package digest and archive SHA-256 in `package.txt` on the [corresponding release](https://github.com/ArtemySazonov/backteste-rs/releases). Set `DIGEST` and `ARCHIVE_SHA256` to those 64 hexadecimal characters, excluding the `sha256:` prefixes. For a restricted package, first sign in with `oras login ghcr.io` using read-only package access.

The examples below use the historical stable release 0.4.1, which predates StraML. The first StraML candidate is `0.5.0rc1`. Its source archive is `backteste_rs-0.5.0rc1.tar.gz`. The [original prerelease](https://github.com/ArtemySazonov/backteste-rs/releases/tag/v0.5.0.rc1) retains its historical Git and OCI tags. Use its recorded digest for installation.

```sh
set -eu
version=0.4.1
oras pull "ghcr.io/artemysazonov/backteste-rs@sha256:${DIGEST:?}" -o engine
archive="engine/backteste_rs-$version.tar.gz"
echo "${ARCHIVE_SHA256:?}  $archive" | sha256sum --check
tar -xzf "$archive" -C engine
cargo check --locked --manifest-path "engine/backteste_rs-$version/Cargo.toml" -p backteste-rs-core
python -m pip install "$archive"
python -I -c 'import backteste_rs as bt; print(bt.__version__)'
```

For a disconnected build, download `backteste-rs.oci.tar` from the same GitHub release. CI copies this layout back from GHCR after publication. Replace the pull command with `oras pull --oci-layout "backteste-rs.oci.tar@sha256:${DIGEST:?}" -o engine`. Verify the archive hash before use.

For Rust, keep the extracted workspace outside your own workspace members. Pin each native library you use. A client with the `engine` directory next to its manifest can declare the dependency as follows.

```toml
[dependencies]
backteste-rs-core = { version = "=0.4.1", path = "engine/backteste_rs-0.4.1/crates/core" }
```

## Publish with Semantic Versioning

Before 1.0, bump the minor for new interfaces and breaking changes. Reserve patches for compatible fixes. From 1.0, bump the major for incompatible changes, minor for compatible additions and patch for fixes. The first StraML candidate targets 0.5.0.

Use the version in `pyproject.toml` for the release, OCI tag and archive names. Prefix that version with `v` for Git. Cargo requires a hyphen before a prerelease, so use `-rc.N` in the Rust manifests to keep the candidate number numeric.

| Branch | Annotated Git tag | OCI version | Cargo version | Python version |
| --- | --- | --- | --- | --- |
| `dev` example | `v0.5.0rc1` | `0.5.0rc1` | `0.5.0-rc.1` | `0.5.0rc1` |
| `master` example | `v0.5.0` | `0.5.0` | `0.5.0` | `0.5.0` |

1. Coordinate publication in the tracking issue. Fetch both branches and tags with full history. On `dev`, run `python tools/package.py --candidate 0.5.0` with the intended base version. The [feature count](../CONTRIBUTING.md#release-policy) determines the suffix. This command only prints the expected tag.
2. Update the four Cargo versions, exact internal requirements, lockfile and `pyproject.toml` together. Document the migration. For a stable release, remove the candidate suffix and ensure the reviewed stable commit is on the first-parent history of `master`.
3. Check CI, review the distribution and verify the tag is unused. On the reviewed commit, create an annotated tag with `git tag -a "$tag" -m "backteste-rs $tag"` and push only that tag with `git push origin "refs/tags/$tag"`. Set `tag` to the exact Git tag from the selected branch.
4. CI checks the version, tag, branch history, feature count for candidates, tests, audit and wheel. It publishes the tested source package, reads it back and compares the bytes. GitHub marks candidates as prereleases and leaves the latest stable release in place. Inspect the digest and downloaded assets before updating a client.
5. A newly created GitHub package can be private even for a public repository. Grant consuming repositories **Read** in **Manage Actions access**, or explicitly select public package visibility if appropriate. Both operations are independent of Git visibility.

Keep prior tags and digests for rollback. Never repoint a released version. A failed transfer can be retried on the same tag and artifact. A content change requires a new release.

## Release validation

Use a single version for the four Rust crates, exact internal version constraints and the Python distribution. Commit the workspace lockfile. Rust applications that depend on the crates should pin the release or Git revision and keep their own lockfile.

The Python package declares CPython 3.9 or newer. CI builds and tests CPython 3.12, 3.13 and 3.14 wheels on Linux, Windows and macOS (Darwin). All nine builds use the same source archive. The distribution job runs `python tools/verify_distribution.py dist --matrix` to reject missing, duplicate or mismatched wheels. Tag publication requires the complete set. GitHub Releases carries the wheels and source archive. The OCI package continues to carry the shared source archive.

## Checks

- Run [the contributor checks](../CONTRIBUTING.md) and review the [coverage scope](coverage.md).
- Build a source distribution and then a wheel from that archive. Verify that the stub is packaged and the native extension reports the same version as the installed distribution. Follow the [installed-wheel procedure](python-testing.md).
- Run both examples and the small benchmark smoke test in [CI](../.github/workflows/ci.yml). Keep benchmark results separate from correctness claims.
- Verify that the distribution contains no source market data, credentials, private strategies or generated research output.

PyO3 0.29 uses `Python::detach` for native replay. Maturin 1.12 or newer configures extension builds separately from Rust test executables. When testing Rust locally, use a Python installation with development libraries and set `PYO3_PYTHON` to the intended interpreter.

Store the exact source revision, lockfile, tested wheels and interpreter details together. To roll back, reinstall a verified matching wheel and restore the consuming application's previous Rust dependency pin. Re-run a known study before using a new release on a larger archive.
