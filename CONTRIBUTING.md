# Contributing

Thanks for helping improve Thus Spoke Zakura!

## Getting help

For questions about setup or contributing, join the [Zypherpunks Discord](https://discord.gg/2ZV4r2J9n) and ask in the [#dev-help](https://discord.com/channels/1552177825874714667/1552189956963700807) channel.

## Before you start

- Check the [open issues](https://github.com/zcashlabs/thus-spoke-zakura/issues) and pull requests to avoid duplicate work.
- Comment on an issue before you start working on it.
- For larger changes, open an issue first, so the approach can be agreed on.

## Development setup

You need Rust 1.98 and Node 24. Installed launchers start native processes by
default, but a source checkout has no native bundle, so the instructions below
use Docker. For native processes, follow
[native development](book/development.md#native-runtime-no-docker) and the
[bundle build instructions](RELEASING.md#native-runtime-contract).

Install the web dependencies and build development runtime images:

```console
cd web
npm ci
cd ..
cargo run -p thus-spoke-zakura -- build --dev
```

Run the launcher from the checkout:

```console
cargo run -p thus-spoke-zakura -- start --docker
```

After changing the server or web app, rerun `build --dev` before starting again.

## TigerStyle in THS

Apply [TigerStyle](https://tigerstyle.dev/) in this order: safety, performance,
then developer experience. Use the repository's Rust, TypeScript, and shell
idioms. Change a surface when it enforces a contract or removes measured work.

- Put bounds at the owner of the work. Name limits in their actual units, such
  as bytes for a process record or seconds for a startup deadline. Stream logs
  and keep recovery work resumable instead of silently dropping it at a cap.
- Validate data from callers, subprocesses, and the network with recoverable
  errors. Use assertions for internal invariants whose failure is a code bug.
  Keep every listener on loopback at the host boundary and keep cleanup scoped
  to the instance that owns the resources.
- Preserve the source of truth. Keep claim, prepare, and broadcast in order;
  use the same idempotency key on replay. Refetch server wallet snapshots
  rather than calculating balances in the browser.
- Remove repeated reads or scans at their source. Measure the relevant cost,
  and check the affected boundary plus a case that must stay unchanged.
  Identify fixture checks separately from tests on a real Regtest instance
  built from the changed sources.

## Checks

CI runs the following. Run them locally before opening a pull request:

```console
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo test -p thus-spoke-zakura --features release-distribution
npm run lint --prefix web
npm run format:check --prefix web
npm test --prefix web
npm run build --prefix web
```

Rust tests are grouped in `crates/ths-cli/tests/` and `crates/ths-server/tests/`.
Unit tests under `unit/` mirror production owners and remain their child modules
through gated `#[path]` declarations. Fixtures live under `support/`, and server
activity scenarios under `scenarios/activity_recovery/`. The existing integration
roots and Cargo commands above still apply.

For the standalone JavaScript testing package, run `npm ci --prefix packages/thsjs`
and `npm test --prefix packages/thsjs`. See its README for the optional live
ZcashJS integration test. These checks do not require Docker or a wallet SDK.

## Pull requests

- Branch from `main` and keep each pull request focused on one change.
- Use [Conventional Commits](https://www.conventionalcommits.org/) for commit messages, for example `fix(cli): ...` or `feat(web): ...`.
- Add or update tests for behavior changes.
- Fill in the pull request template, and include screenshots for dashboard changes.

## Reporting bugs and requesting features

Use the issue form. Describe one concrete problem, include an example or reproduction steps when possible, and explain your proposed solution or what you have tried. If you do not know the solution, say so.

Report security vulnerabilities privately to the maintainers, not in a public issue.
