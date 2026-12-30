# Releasing Thus Spoke Zakura

## One-time repository setup

The canonical `zcashlabs/thus-spoke-zakura` repository must be public. In the
repository Actions settings, permit GitHub Actions to create releases and write
packages. After its first publication, make the GHCR package public:

- `ghcr.io/zcashlabs/thus-spoke-zakura-app`

Keep tag protection or a ruleset for `v*`, and require the normal CI checks on
`main`. These visibility and protection settings are intentionally manual;
workflows must not weaken repository policy.

## Prepare a release

1. Update `[workspace.package].version` in `Cargo.toml` and commit it through a
   reviewed pull request. In the same pull request, add the `CHANGELOG.md`
   section and change the version on the `VERSION` line of
   `docs/images/release.svg`, the artwork every release shares. Link the new
   section to it with a relative path, and pin the previous section's link to
   its own tag so those notes keep their version. For example, when adding
   `v0.7.0`:

   ```markdown
   ![Thus Spoke Zakura v0.7.0 release artwork](docs/images/release.svg)
   ![Thus Spoke Zakura v0.6.0 release artwork](https://raw.githubusercontent.com/zcashlabs/thus-spoke-zakura/v0.6.0/docs/images/release.svg)
   ```

2. Run the `Release candidate` workflow manually. This is a dry run: it tests
   and builds every launcher, native runtime, and image target but pushes nothing.
3. From the final commit on `main`, create and push the matching signed or
   annotated tag, for example `v0.1.0`. The workflow rejects a tag that does not
   exactly match the Cargo version.
4. Inspect the generated draft release. Confirm all four launcher archives,
   all four `ths-runtime-<target>.tar.gz` archives, and the installer are listed
   in `SHA256SUMS`, and inspect the versioned multi-architecture app image
   manifest.
5. Verify an artifact attestation when desired:

   ```console
   gh attestation verify ths-x86_64-unknown-linux-gnu.tar.gz \
     --repo zcashlabs/thus-spoke-zakura
   ```

6. Publish the draft. The publish workflow promotes the immutable versioned
   manifests to the convenience `latest` tags without rebuilding them, then
   tests the public installer without GHCR credentials.

### Multi-platform image builds

Release images are built as independent native-platform jobs. AMD64 builds run
on `ubuntu-24.04`, while ARM64 builds run on `ubuntu-24.04-arm`; release-mode
Rust compilation must not run through QEMU. Each job pushes an immutable image
digest, and the workflow creates the versioned multi-platform manifest only
after both architecture jobs succeed. Architecture tags use the form
`<version>-amd64` and `<version>-arm64`; the assembly job resolves these to
immutable digests before creating the public `<version>` tag. The combined manifest is then verified
for `linux/amd64` and `linux/arm64` and receives a build-provenance attestation.

BuildKit layers are persisted with the GitHub Actions cache, scoped by image
and architecture. This keeps incompatible architectures isolated while letting
later release candidates reuse unchanged dependency and build layers. A manual
workflow dispatch follows the same native build matrix and populates the cache,
but does not push digests or create manifests.

For comparison, the `v0.2.0` app-image job took 75 minutes 12 seconds when its
ARM64 Rust release build ran under QEMU. The first uncached native dry run took
7 minutes 40 seconds for AMD64 and 7 minutes 34 seconds for ARM64, reducing the
app-image critical path by about 90%. Cached runs should be recorded in issue
#29 as further releases exercise the persistent caches.

Do not delete and recreate a released tag. A correction gets a new patch
version so the binary and its exact-version runtime images remain an auditable
set.

### Linux launcher compatibility

Build Linux launchers natively on Ubuntu 22.04 to keep their glibc requirement
compatible with Ubuntu 22.04 and Debian 12. Before upload, the release workflow
smoke-runs each Linux architecture's launcher in both distro containers. Keep
this compatibility check in place when updating the Linux build runners.

Official launcher artifacts are compiled with the `release-distribution`
feature. That feature authorizes self-replacement; ordinary Cargo builds expose
non-mutating update checks but cannot overwrite themselves.

## Native runtime contract

Native bundles require macOS 12 or newer, or Linux with glibc 2.35 or newer.
macOS artifacts are not Developer ID signed or notarized. Checksums and GitHub
build attestations do not establish Gatekeeper acceptance; distribution signing
and clean-Mac download testing remain separate release work.

`native/runtime.json` pins the `ztreamer` source commit (which embeds Zakura).
`tools/build_native.sh NEW_OUTPUT_DIR` builds `ztreamerd`, `ths-server`, and the
web dashboard, then packages a native runtime for the host architecture. Builds
need Rust 1.98, Node 24, a C/C++ toolchain, CMake, and protobuf tools (`protoc`).
The release matrix builds and smoke-tests real wallet operations on Intel and
ARM macOS and Linux. `tools/package_native.mjs` can also package existing local
binaries; it requires a new output directory and includes upstream licenses.

Each archive has one `ths-runtime/` directory containing `bin/ztreamerd`,
`bin/ths-server`, `web/`, `licenses/`, and `manifest.json`.
The launcher rejects a different THS version, target, or component pin. The
installer verifies checksums and archive paths, installs the immutable runtime
beside `ths`, and replaces the launcher last. A modified same-version runtime
is never overwritten; publish a new patch version for corrections.

Native assets must be attached to the draft before publishing. `ths start` and
`ths run` use the native runtime unless `--docker` is given, and the installer
installs it by default for every release after 0.4.1; a release without it
fails installation and updates without replacing the launcher. Releases up to
0.4.1 predate native support, so installing or rolling back to one pulls its
Docker images by default. `THS_INSTALL_RUNTIME=docker` pulls images instead of
installing the runtime, and `none` installs only the launcher; neither deletes
older native bundles.

Launchers released before native support update with the installer compiled
into them, which installs only the new launcher and pulls images. The new
release launcher's first native `start` or `run` notices that its own bundle is
missing and installs it with its embedded installer, so `ths update` needs no
manual step.

## Image contract

The launcher always selects these exact tags using its compiled Cargo version:

```text
ghcr.io/zcashlabs/thus-spoke-zakura-app:<version>
ghcr.io/zcashlabs/ztreamer:sha-1213606@sha256:ad249e695d765d0253d79fc3141435b2021fe1b50d6423d3a6bd4616e8d63c0e
```

`ths pull` fetches that set. `start` has no network-side image
resolution and never consumes `latest`. Contributor builds deliberately use
the same exact local tags, allowing a source build to replace the matching
images without changing runtime behavior.
