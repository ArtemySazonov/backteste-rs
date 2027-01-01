# Install a versioned release

GitHub Packages carries one portable OCI artifact at `ghcr.io/artemysazonov/backteste-rs`. It contains the same source distribution that produced the tested Python wheel. Its Rust crates use exact local dependencies. Keep the Cargo workspace, license and notices together. ORAS downloads the artifact without starting a container.

Use ORAS 1.5, stable Rust, Python and an empty destination directory. Find the immutable package digest and archive SHA-256 in `package.txt` on the [corresponding release](https://github.com/ArtemySazonov/backteste-rs/releases). Set `DIGEST` and `ARCHIVE_SHA256` to those 64 hexadecimal characters, excluding the `sha256:` prefixes. For a restricted package, first sign in with `oras login ghcr.io` using read-only package access.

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

Before 1.0, bump the minor for new interfaces and breaking changes. Reserve patches for compatible fixes. From 1.0, bump the major for incompatible changes, minor for compatible additions and patch for fixes. Release only stable `vMAJOR.MINOR.PATCH` tags. Bump all crate versions, exact internal requirements, the lockfile and `pyproject.toml` together. Document any migration.

1. Push the reviewed commit to `dev/backteste-rs` and check CI. Check the source and artifact names for private material.
2. On that exact commit, create an annotated tag, for example `git tag -a v0.4.1 -m "backteste-rs 0.4.1"`. Push just that tag with `git push origin refs/tags/v0.4.1`.
3. CI checks the version, tag, branch lineage, tests, audit and verified wheel. It publishes the tested source package, reads it back through its version tag and compares the bytes. A different manifest under the same tag stops the job. Inspect the package digest and downloaded release assets before updating a client.
4. A newly created GitHub package can be private even for a public repository. Grant consuming repositories **Read** in **Manage Actions access**, or explicitly select public package visibility if appropriate. Both operations are independent of Git visibility.

Keep prior tags and digests for rollback. Never repoint a released version. A failed transfer can be retried on the same tag and artifact. A content change requires a new release.

## Release validation

Use a single version for the four Rust crates, exact internal version constraints and the Python distribution. Commit the workspace lockfile. Rust applications that depend on the crates should pin the release or Git revision and keep their own lockfile.

The Python package declares CPython 3.9 or newer. CI exercises Python 3.12 on Linux. An extension wheel targets the interpreter and platform named in its filename. Build and verify another wheel for each additional target.

## Checks

- Run [the contributor checks](../CONTRIBUTING.md) and review the [coverage scope](coverage.md).
- Build a source distribution and then a wheel from that archive. Verify that the stub is packaged and the native extension reports the same version as the installed distribution. Follow the [installed-wheel procedure](python-testing.md).
- Run both examples and the small benchmark smoke test in [CI](../.github/workflows/ci.yml). Keep benchmark results separate from correctness claims.
- Verify that the distribution contains no source market data, credentials, private strategies or generated research output.

PyO3 0.29 uses `Python::detach` for native replay. Maturin 1.12 or newer configures extension builds separately from Rust test executables. When testing Rust locally, use a Python installation with development libraries and set `PYO3_PYTHON` to the intended interpreter.

Store the exact source revision, lockfile, tested wheels and interpreter details together. To roll back, reinstall a verified matching wheel and restore the consuming application's previous Rust dependency pin. Re-run a known study before using a new release on a larger archive.
