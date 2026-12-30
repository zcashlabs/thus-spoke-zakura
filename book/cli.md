# Appendix A: `ths` CLI reference

`ths` is the Thus Spoke Zakura launcher. It manages a Regtest environment of
native processes, or of Docker containers with `--docker`. Once an environment
is running, it talks to its dashboard API or Zakura JSON-RPC on your behalf.
This page documents every command in detail, with examples.

Read [Chapter 1](getting-started.md) for an instance's lifecycle, [Chapter
3](accounts-and-balances.md) for accounts and pools, and [Chapter
6](architecture/operations.md) before retrying a payment or mine request.
The examples below demonstrate individual commands; they are not one script
to run in order. If a send or faucet command cannot write its result, fix the
output destination and repeat the same arguments against the same instance.
Its saved payment identity remains available for that retry. For a worked
dashboard flow, see [Chapter 4](using-the-dashboard.md).

## Conventions used below

- All commands accept two **global options**, which can be placed before or
  after the subcommand:
  - `--name <NAME>` — target a named, isolated environment instead of the
    default one (default: `default`, or a fresh `run-<UUID>` for `run`). Names
    use 1–40 lowercase ASCII letters, digits, or internal hyphens.
  - `--json` — print machine-readable JSON instead of human-readable text,
    where the command supports it.
- Use `-h` / `--help` or `ths help <command>` for help; `-V` /
  `--version` prints the launcher version. `--json` does not convert logs,
  browser opening, builds, cleanup messages, or `rpc` results into JSON and is
  rejected for `run`. Use `rpc --raw` for the full JSON-RPC response.
- Accounts are referred to by **index**, `1` through `5`. Every environment
  starts with five disposable development accounts; there is no need to copy
  full Regtest addresses to use the commands on this page. (A hidden sixth
  account acts as the mining/faucet treasury and is not addressable from the
  CLI.)
- Amounts are ZEC decimal strings with up to 8 decimal places, e.g. `1`,
  `0.5`, `2.25000001`. These are disposable Regtest coins with no value.
- Commands that call the app (`tx`, `block`, `mine`, `reorg`, `rollback`, `faucet`, and `wallet`
  subcommands) or the node (`rpc`) require a running environment. Start one
  first with `ths` (or `ths --name <NAME>`).
  `stop` and `reset --force` can remove resources left by an interrupted run.
- Commands that only read (`list`, `status`, `endpoints`, `wait`, `doctor`,
  `tx`, `block`, and `wallet balances`, `activity`, `tx` and `quote`) stop
  quietly if the reader closes the pipe, as in `ths list | head -1`. Other
  commands are not ended by the signal and report the broken pipe as an error.

---

## Environment lifecycle

### `ths` / `ths start`

Starts a fresh environment in the foreground and opens the dashboard in your
browser. It runs the installed native runtime; `--docker` runs the same
services as Docker containers instead. Ctrl+C starts bounded, instance-scoped
deletion of its chain, wallet, keys, and, with Docker, its containers and
volumes. Incomplete or uncertain cleanup exits with an error and retains its
recovery state; see [Chapter 1](getting-started.md).

```console
ths
ths start --no-open      # don't open a browser tab
ths --name alice start --port-offset 10  # start a second, independent environment
ths start --free-ports   # take unused loopback ports instead of the defaults
ths start --docker       # run in Docker containers
ths --name ci start --detach  # return once ready; leave it running
```

`--detach` (`-d`) is for scripts, CI, and long sessions that need no terminal.
It runs the same `start` in the background, for the native runtime or Docker,
and returns once the environment is ready. Every other `start` option works
with it, and it implies `--no-open`. With `--json`, stdout is the same endpoint
object. Until it is ready, diagnostics go to stderr, a failure exits non-zero,
and Ctrl+C cancels the start and deletes it. After that, `ths wait`,
`ths status`, and every other command treat it like an environment started in
another terminal. It runs until `ths stop` or `ths reset --force`; nothing else
deletes it. The background launcher's later messages go to `.detached/<name>.log`
in the configuration directory, which `ths doctor --json` prints as `config_dir`.

```console
ths --name ci start --detach --free-ports
ths --name ci faucet <address> --amount 5
ths --name ci stop
```

The default loopback ports are dashboard `32805`, Zakura RPC `18232`, P2P
`18233`, and lightwalletd `9067`. `--port-offset` is the amount added to
each host port (default: `0`), and must be a multiple of 10. It is not multiplied
by 10; the result must fit a valid nonzero host port. Startup fails and names an occupied port
instead of selecting a random port.

`--free-ports` takes unused loopback ports instead, for both the native runtime
and Docker, and records them so later commands find the instance by name as
usual. Use `ths endpoints --json` to read them. It cannot be combined with
`--port-offset`. `ths run` always uses free ports.

`--runtime-dir <DIR>` selects a compatible local native bundle; otherwise
`THS_RUNTIME_DIR` or the installed `.ths-runtime/<version>` bundle is used.
When a release launcher finds no installed bundle of its own version, it
installs one with the verified installer before starting. A source build
reports the missing bundle instead. `--timeout <SECONDS>` is a positive
integer and defaults to 180. It bounds native initialization, readiness, and
settlement together. Native `--json start` writes exactly one endpoint object
after settlement, keeps running in the foreground, and writes diagnostics to
stderr. Both native-only options conflict with `--docker`.

Ctrl+C, SIGTERM, and terminal closure (SIGHUP) stop native services and delete
the instance after cleanup is verified, including during startup. The same name
can then be started again. Other startup failures retain logs for inspection;
failed or uncertain cleanup retains state.

`--docker` checks that Docker is reachable, then a release launcher pulls any
of its images that are missing, writing Docker's progress to stderr. `ths stop`
and Ctrl+C cancel a pull. A source build never pulls; see
[development](development.md).

If opening the browser fails, startup prints a warning and keeps the environment
running. Open the printed dashboard URL yourself, or use `--no-open` to skip
opening a browser.

```console
ths --name scripted --json start --no-open --no-auto-mine
ths start --runtime-dir /path/to/ths-runtime --timeout 240
```

`start` also selects the instance's **mining mode**. Exactly one mode is active
for the whole server lifetime, so the flags below are mutually exclusive:

| Mode | Flag | Behavior |
| --- | --- | --- |
| `auto` (default) | none | Each payment, faucet, and treasury operation mines its own confirming block. |
| `interval` | `--block-time <SECONDS>` | A background task mines an empty block every `<SECONDS>` seconds. The value must be a positive integer. |
| `mempool` | `--mine-on-mempool` | A background task mines a block when the mempool holds a new, nonempty transaction set. |
| `manual` | `--no-auto-mine` | Nothing is mined automatically; unresolved work waits for [`ths mine`](#ths-mine-blocks). |

Funding the accounts during startup completes in **every** mode. Afterward, the
mode decides who mines: in `auto`, a payment mines its own block; in `interval`
and `mempool`, a background task produces blocks outside any manual job, so
those blocks never count toward a `ths mine` request; in `manual`, a payment
stays pending until you run `ths mine`. The selected mode is reported verbatim
as `mining_mode` in `GET /api/v1/status` (with `block_time` for `interval`), and
the dashboard's Network page names it. `ths run` always uses `auto`.

```console
ths start --block-time 2        # mine an empty block every 2 seconds
ths start --mine-on-mempool     # mine whenever a transaction arrives
ths start --no-auto-mine        # mine only when you run `ths mine`
```

`start --nu7-height <HEIGHT>` chooses the block at which **NU7** activates
(default: `1`). Every earlier upgrade, including NU6.3 and therefore Ironwood,
still activates at height 1, so startup funds Account 1 in Ironwood as usual.
With a height above the roughly 105 blocks startup mines, the instance becomes
ready under NU6.3 rules, and NU7 activates when you mine up to the chosen
height. Payments built before then use the NU6.3 branch ID; the block at the
chosen height is the first NU7 block, and rollbacks and reorgs may cross it in
either direction.

`start --nu8-height <HEIGHT>` chooses the block at which **NU8** activates
(default: the NU7 height, so `1` unless `--nu7-height` moves it). It cannot be
below the NU7 height. NU8 brings version 7 transactions (ZIP 248),
post-quantum transparent outputs signed with Bonsai (ZIPs 273 and 274), ZIP
317 revision 3 fees, and stops new value entering Sapling (ZIP 219). From NU8
the node builds a version 7 coinbase; the wallet keeps payments that need no
version 7 feature on version 6, now signed for the NU8 branch. Before the chosen height the instance
runs under NU7 rules, so a later height lets you test the upgrade boundary.

The heights are fixed for the life of the instance: they are stored with the
instance's wallet data, kept when the app restarts, and reported as
`nu7_activation_height` and `nu8_activation_height` in `GET /api/v1/status`.
To use other heights, start a new instance. This applies to both backends.
`ths run` always activates NU7 and NU8 at height 1.

```console
ths start --nu7-height 150      # ready under NU6.3; mine to 150 to activate NU7 and NU8
ths start --nu8-height 150      # NU7 at 1; mine to 150 to activate NU8
ths start --docker --nu7-height 150 --nu8-height 200
```

### `ths wait [--timeout <SECONDS>]`

Waits for an instance's node, lightwalletd index, and wallet to be settled at
the same canonical tip, and for the `ths start` or `ths run` that owns it to
report ready. It also waits for an instance that is still being created in
another shell, and fails after a few seconds if no command is creating it or
if its launcher has exited and left only its containers behind. It creates
no instance and makes no chain changes. The timeout defaults to **120 seconds**, and status reads are bounded
by the remaining budget. Timeout or interruption exits nonzero and leaves the
instance running. On timeout, the error reports the last observed heights and
settlement blocker. `--json` emits the settlement object on success:
`node_height`, `lightwalletd_height`, `wallet_scanned_height`,
`wallet_sync_state`, `settled`, and nullable `settlement_blocker`.

```console
ths --name alice wait --timeout 180 --json
```

### `ths run [--docker] [--timeout <SECONDS>] -- <COMMAND> [ARGUMENTS...]`

Starts a fresh instance, waits for readiness and full settlement, runs a child
command in your current directory, then attempts bounded instance cleanup.
The **120-second** default timeout covers startup and settlement; it does not
limit child execution. No browser opens. Without `--name`, the name is
`run-<32 UUID hex digits>`; an explicit name must be fresh. Existing metadata
or resources cause a collision error rather than reuse. Each run uses free
loopback ports, so concurrent runs do not collide. Cleanup removes the run's
per-instance lock file; failures are reported.

Options for `ths` go before the command. An unrecognized option there is
rejected rather than run as the program; a program whose name starts with `-`
must follow `--`. Everything after the program name passes to it unchanged.
`--native` was removed when native became the default, and is rejected with
that explanation.

```console
ths run --timeout 180 -- sh -c 'curl -fsS "$THS_API_URL/api/v1/accounts"'
```

`run` uses the native runtime, or Docker containers with `--docker`, with the
same runner environment, automatic mining, timeout, and exit-code contract.
`--runtime-dir <DIR>` selects a native bundle as for `start`. Native `run`
also stops remaining application descendants on normal exit. Native failures
retain logs, except requested interruption after verified cleanup. If the
owner was killed before verifying cleanup, `stop` retains state and refuses to
signal stale PIDs. `run --docker` pulls missing images first; its timeout
starts once Docker is reachable and the images are present.

The child inherits standard streams and the calling directory, but `run`
supports non-interactive commands: it creates a separate process group without
transferring control of the terminal. Commands that read from the controlling
terminal are unsupported. No persistent environment is provided. Seeds and
spending keys are not exported. `--json` is rejected
because the child owns stdout; launcher progress, Docker output, and the
init container's secrets banner go to stderr. The child receives:

| Variable | Value |
| --- | --- |
| `THS_INSTANCE` | Selected/generated name |
| `THS_NETWORK` | `regtest` |
| `THS_API_URL` | Dashboard/API base URL |
| `THS_ZAKURA_RPC_URL` | Zakura JSON-RPC URL |
| `THS_LIGHTWALLETD_URL` | Plaintext compact-block endpoint |
| `THS_LIGHTWALLETD_TLS` | `false` |
| `THS_P2P_ADDR` | Loopback peer `host:port` |

A normal child exit preserves its exit code. A signaled child exits 1. On Unix,
launcher interruption forwards the signal to the child process group, with
bounded grace before forced termination. Cleanup failure after a successful
child makes `run` fail; after a nonzero child exit its code is preserved and
cleanup errors are reported separately. Recovery metadata remains when deletion
cannot be verified. Settlement is an observation before the child starts,
not a lock against later chain changes. `ths --name <name> stop` or
`reset --force` from another shell stops the child as Ctrl+C would, cleans
up, and exits with status 1.

### `ths build [--dev]`

Builds the runtime Docker images from the current source checkout (for
development from a clone, not needed for the installed release).

```console
ths build             # release-optimized images
ths build --dev       # keep workspace Rust code unoptimized for faster rebuilds
```

### `ths pull`

Pulls the exact runtime images that match this launcher's version, instead of
building them locally.

```console
ths pull
```

### `ths status [--json]`

Shows the named environment's service state and endpoints. Like `ths list`, it
checks the app and Zakura (`ztreamer`) containers and reports `running`,
`paused`, `degraded`, `stopped`, `conflict`, or `unknown`; the one-shot `init`
container does not decide the overall state. An instance started by an
earlier release also lists its separate `lightwalletd` container, which counts
towards the state, so a stopped one makes the instance `degraded`. It exits
nonzero unless the state is `running`. It is not `/health` or a wallet-settlement check; use `ths wait`
when a script needs the node, index, and wallet settled at one tip. JSON keeps
the existing `name`, `running`, and `endpoints` fields and adds `state` and
`containers`.

```console
ths status
ths status --name alice --json
```

### `ths open`

Opens the running dashboard in your default browser.

```console
ths open
```

### `ths endpoints [--json | --env]`

Prints the dashboard, Zakura RPC, lightwalletd, and P2P endpoints, useful for
scripts and other developer tooling. `--env` prints `export` lines for the
same variables `ths run` passes to its child, so
`eval "$(ths endpoints --env)"` can set them for an environment that is
already running. `--env` cannot be combined with `--json`.

```console
ths endpoints
ths endpoints --json
ths endpoints --env
```

JSON output includes `"network": "regtest"` and `"tls": false`; lightwalletd
uses plaintext HTTP on loopback.

### `ths rpc [--raw] [--yes] <METHOD> [PARAMS...]`

Calls one method on the named instance's Zakura JSON-RPC endpoint and prints
the result. The endpoint is the loopback URL stored for that instance. The
call is sent only when the Zakura container recorded for the instance is still
that container, is owned by the instance, and still publishes that URL. A
container that only reuses the name is refused.

```console
ths rpc getblockcount
ths rpc getblockhash 0
ths rpc --raw getblockchaininfo
ths --name alice rpc getblockcount
```

`getblockcount` prints the current height. A string result, such as a block
hash, is printed without quotes. Objects and arrays are pretty-printed JSON.
`--raw` prints the full JSON-RPC response instead of only `result`. The global
`--json` flag does not change this output.

Parameters are parsed as JSON when they are numbers, `true`, `false`, `null`,
objects, or arrays. Any other argument is sent as a string.

An RPC error prints the node's error message and exits nonzero. `stop` shuts
the node down, so it is refused unless `--yes` is set:

```console
ths rpc --yes stop
```

### `ths logs [app|zakura|lightwalletd] [-f|--follow] [--tail N | --head N]`

Prints or streams logs for a service in the named environment. Defaults to the
`app` (dashboard/server) service; `lightwalletd` aliases the embedded `zakura`
(`ztreamer`) service, except on an instance started by an earlier release,
where it shows that instance's own `lightwalletd` container or log. Without `--tail` or `--head`, it prints
all available Docker logs. Counts must be positive. `--head` conflicts with
`--tail` and `--follow`; `--tail` can be combined with `--follow`. Output remains
log text even with the global `--json` flag. App and node lines are plain text,
without terminal color codes. If the reader closes the pipe, the command stops
without an error. If the service's container does not exist or Docker is
unreachable, the command fails before printing any log text.

```console
ths logs                       # available logs from the app service
ths logs zakura -f             # follow node logs
ths logs lightwalletd --follow # follow lightwalletd logs
ths logs --tail 200 -f         # last 200 app lines, then follow
ths logs zakura --head 200     # first 200 node lines
```

### `ths stop`

Stops the named environment and deletes its containers, volumes, and network.
If a `ths start` or `ths run` for it is still running, even while starting,
`stop` asks that launcher to shut down as Ctrl+C would, waits for its cleanup,
and succeeds only once the deletion is verified.

```console
ths stop
```

`stop` uses verified, instance-scoped cleanup. A foreground `start` observes
external deletion and exits; you do not need to interrupt it separately.
Cleanup errors retain `lifecycle-recovery.json` for this instance. A successful
message requires verified deletion; neither stop nor reset removes another
instance's resources. If the name has no instance metadata, recovery state, or
owned Docker resources, both commands report that the environment does not
exist and exit nonzero.

### `ths reset --force`

Same as `stop`, but named explicitly as a destructive action; requires
`--force` since it permanently deletes chain, wallet, and seed data.

```console
ths reset --force
```

### `ths list [--json]`

Lists known environments in sections by state, with each one's dashboard URL,
state (running, paused, degraded or stopped), and containers' status and
creation and start times. `--json` gives the same data with unix-second
timestamps. The JSON array contains `name`, metadata `version`, `endpoints`,
nullable `created_at`, `state`, and `containers`. Each container has `service`,
`state`, and nullable `created_at` / `started_at`; the one-shot `init` service
may already be exited. An environment whose container names are held by containers it
doesn't own is listed as a conflict, and if Docker can't be reached,
environments are still listed with their state as unknown.

```console
ths list
```

### `ths doctor [--docker | --runtime-dir <DIR>] [--json]`

`doctor` validates the installed native bundle, or the one `--runtime-dir`
selects, and the local listener-inspection prerequisite without starting
services or contacting Docker. It does not install a missing bundle. `--json`
prints `ok`, `backend`, `config_dir`, `bin_dir`, and `web_dir`.

`doctor --docker` checks that Docker is reachable and prints the launcher's
configuration directory. If Docker is unreachable, the command exits nonzero
in both output modes. With `--json`, stdout still contains one diagnostic JSON
object with `ok: false` and `docker: null`; the error is written to stderr.

```console
ths doctor
ths doctor --docker
```

### `ths update [VERSION] [--check]` / `ths uninstall`

Checks for, installs, or rolls back a released launcher version, or removes
the installed `ths` executable.

```console
ths update --check     # only report whether a newer release exists
ths update              # install the latest verified release
ths update v0.3.0       # install (or roll back to) an exact version
ths uninstall
```

`ths --version` prints the installed version. The recorded source baseline uses package version `0.3.0`;
the installer downloads a published release, not a build of recorded main.
An explicit VERSION conflicts with `--check`.

`update` uses the verified installer. By default it installs the matching
immutable native runtime before replacing the launcher; releases up to 0.4.1
have none, so updating or rolling back to one pulls its Docker images
instead. `THS_INSTALL_RUNTIME=docker` pulls images instead of installing the
runtime, and `none` installs only the launcher. Older bundles remain available
to already-running instances. A missing or invalid native archive aborts the
update and leaves the current launcher unchanged; it never silently switches
to Docker. Launchers released before native support update with their own
older installer, which pulls images only; the new launcher's first `ths start`
or `ths run` then installs its runtime.

`uninstall` removes only the installed executable. Native runtime bundles,
images, and launcher configuration remain. Stop running instances before
manually removing unused bundles under `.ths-runtime/`. Capture the real directory **before** uninstalling.
The image tags below match this book's source baseline; inspect your selected
launcher's tags before removing shared images used by other instances.

```console
THS_CONFIG_DIR="$(ths doctor --json | python3 -c 'import json,sys; print(json.load(sys.stdin)["config_dir"])')"
ths list
ths stop                 # repeat with --name for each instance you intend to delete
ths uninstall
docker image rm ghcr.io/zcashlabs/thus-spoke-zakura-app:0.5.0 \
                ghcr.io/zcashlabs/ztreamer:sha-1213606@sha256:ad249e695d765d0253d79fc3141435b2021fe1b50d6423d3a6bd4616e8d63c0e
```

Inspect `$THS_CONFIG_DIR` separately before deleting configuration. Retained
recovery records should be resolved before removing that directory. Executable,
shared image, and configuration removal are separate decisions.

### `ths mine <BLOCKS>`

Mines blocks on the running environment and synchronizes its wallet — useful
for testing confirmations, expiry, or coinbase maturity.

```console
ths mine 1
ths mine 10 --json
```

Counts must be **1–10,000**. Mining POSTs return 503 until startup finishes.
The command submits to the mining-job API (`POST /api/v1/mining/jobs` with
`{blocks, idempotency_key}`; acceptance returns HTTP 202) and polls
`GET /api/v1/mining/jobs/{id}` until the job completes or fails, printing
progress as it goes in human-readable mode (including the mined tip hash on
completion and the job ID on failure) and the final job as JSON with
`--json`. Each poll is capped at 2 seconds, so a single stalled or dropped
connection cannot delay Ctrl+C or the overall 300-second deadline; a poll
that fails to get a response is retried within that deadline rather than
ending the command, since the job may still be running on the server. The
idempotency key for a given block count is saved to the instance directory
before the request is sent and only cleared once the job reaches a terminal
state, so a submission whose response is lost or fails to decode, or a
command interrupted or timed out mid-poll, does not lose track of the job:
the next `ths mine` with the same block count reuses the saved key and picks
the same job back up instead of starting a second one. Once a job completes
or fails, its key is forgotten, so repeating that command afterward starts a
fresh job. A different manual request during mining or wallet synchronization
is rejected with HTTP 409.

`--json` output keeps the legacy endpoint's `blocks` (the confirmed count)
and `hashes` fields, alongside the job's `id`, `requested_blocks`, `state`,
`error`, and `progress_uncertain`. A failed job after partial progress still
reports what it mined rather than only the error.

Dashboard jobs use `POST /api/v1/mining/jobs` with `{blocks, idempotency_key}`;
acceptance returns HTTP 202. Replaying an accepted key with the same count returns
the same job, including after completion or failure. Reusing that key with a
different count returns HTTP 409. The latest-job GET returns `{job}` or
`{job:null}`; `GET /api/v1/mining/jobs/{id}` returns the job directly or 404.
The dashboard restores latest-job progress after refresh, navigation, modal
dismissal, or closing and reopening a tab. Its accepted response clears the
session admission key; a cached completed or failed job also clears a prior
key before another attempt. See [Chapter 5](mining-and-sync.md#follow-mining-progress-in-the-dashboard)
for the UI retry boundary.

Progress counts only acknowledged hashes from that job, excluding interleaved
payment or faucet mining. A failed mining RPC may have committed extra blocks;
its acknowledged count is a lower bound and the server never automatically retries
the uncertain RPC. A wallet synchronization failure after mining retains the
full mined count but leaves the job `failed`, with the synchronization error;
it does not mark the job `completed`.

Job history and keys last only for the server process lifetime, with a limit of
1,024 jobs and no key eviction. At capacity, new admissions return HTTP 503;
existing-key replays and reads continue. Stopping the server cancels running work
and discards this history. Jobs and deduplication do not survive a restart.

### `ths reorg --depth <N> [--keep-txs]` / `ths rollback --depth <N>`

`reorg` removes the last N blocks and mines N replacements, keeping the tip
height but changing those block hashes. `rollback` removes them without
replacements. Both reconcile the wallet and support `--name` and `--json`.
Depth must be 1–1,000, within Zakura's non-finalized window, and leave at least
block 1 for wallet reconciliation. Active mining, payment execution, or another
chain operation causes HTTP 409.

```console
ths reorg --depth 3
ths reorg --depth 3 --keep-txs --json
ths rollback --depth 3
ths wait
```

Without `--keep-txs`, ths does not rebroadcast dropped transactions; replacement
mining still uses the node's mempool. Zakura can independently requeue a prior
RPC submission, so neither rollback nor reorg guarantees an empty mempool or
prevents later inclusion of a dropped transaction. With `--keep-txs`, ths
attempts to reinclude the original non-coinbase transactions and verifies their
replacement-block inclusion.
Invalid anchors or other admission failures may prevent reinclusion. Failures
are reported in both output modes; `--json` also lists `retained_txids` and
`failed_transactions`. The CLI exits nonzero if any transaction was not retained,
even though the chain changed.

Affected payment records become `unconfirmed`, keeping their txids and keys.
The server observes them but does not automatically rebroadcast, replace, or
mine them. Later canonical inclusion can restore `confirmed`. This is not a
wallet snapshot restore: unexpired local transactions can still reserve inputs.
The server owns admitted work after client disconnection. An error or lost
response can follow a partial chain change; inspect the current tip before
retrying. Neither invalidation nor replacement mining is automatically retried.
Transient lightwalletd read failures during reorg repair, and an index tip that
briefly lags Zakura or still reports a removed block, are retried within the
wallet synchronization deadline, without repeating the chain mutation.

---

## Explorer: `ths tx <TXID>` / `ths block [ID]`

Read the same transaction or block data as the dashboard explorer. Block IDs
can be heights or hashes; omitting the ID shows the chain tip.
Human output lists every returned field; `--json` prints the complete API object.
Unknown transactions or blocks exit nonzero with the server's 404 message.

```console
ths tx "$TXID" --json  # Set TXID to a transaction ID first.
ths block
ths block 100 --json
```

## Funding an address: `ths faucet <ADDRESS> [--amount <ZEC>]`

Sends disposable Regtest ZEC from the treasury directly to any Regtest unified
or transparent address, not necessarily one of the five development accounts.
Limited to 5 ZEC per request; defaults to 1 ZEC. It takes no memo. For the
development accounts, use
[`ths wallet`](#ths-wallet-the-development-wallet).

```console
RECIPIENT="$(ths wallet balances --json | python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["unified_address"])')"
ths faucet "$RECIPIENT" --amount 2.5
```

The address API requires an idempotency key, which the CLI saves in its
instance-local faucet journal. Pending results or errors retain the key; rerun
the same command with the same address, amount, and instance name to resume.
Confirmation with a block hash or a stored terminal failure clears it, so the
next identical command can fund again. Each invocation submits once then polls
read-only keyed status within a 30-second payment budget. Pending/unknown results
exit nonzero; JSON includes the retained `idempotency_key`. A recognized
user-account address produces account activity; an external
address has a separate persisted faucet record and is absent from the activity
list. Preserve the returned txid and status for observation.

## `ths wallet`: the development wallet

Everything under `ths wallet` acts on the wallet held by the running `ths`
server: the five development accounts (index `1`-`5`) and the hidden treasury
that funds them. Its subcommands do the same things as the dashboard's Faucet
and Send dialogs, from a script or terminal:

| Subcommand | What it does |
| --- | --- |
| `ths wallet balances` | Print each account's balances and addresses |
| `ths wallet activity` | Print canonical incoming and outgoing wallet history, plus pending or failed payments |
| `ths wallet tx` | Show one transaction's outputs, change, memos, spent notes, and fee as the local wallet recorded them |
| `ths wallet quote` | Show the spendable funds, fee, and maximum send for one account and pool route, without sending |
| `ths wallet faucet` | Fund one or more accounts from the treasury |
| `ths wallet send` | Send funds between accounts or pools or to a Regtest address, with an optional memo, or pay a `zcash:` URI |
| `ths wallet shield` | Spend transparent funds into the same or another account's Ironwood balance |
| `ths wallet unshield` | Spend Ironwood funds into the same or another account's transparent balance |

The mutating subcommands attempt to mine a confirming block and
print the resulting transaction ID. If auto-mining fails, activity may remain
in `broadcast` state; `send`, `shield`, and `unshield` print a confirming block
hash when one is available. In `interval`, `mempool`, and `manual` modes the
command submits the payment, then waits up to 30 seconds for a confirming
block. In `interval` and `mempool` modes the background task usually produces
that block within the wait; in `manual` mode no block is produced automatically,
so the wait expires and the command exits with status 1 and a pending-payment
message that includes the idempotency key. Running the same command again with
the same arguments resumes the retained payment identity and waits for another
30 seconds; `ths mine` in a separate terminal produces the confirming block.
Pass `--json` for machine-readable output.

### `ths wallet balances`

Prints accounts 1–5 with their transparent and Ironwood balances in ZEC and the
addresses that receive them, and, once NU8 is active, a `PQ (Bonsai)` line with
the post-quantum transparent balance and `turegtest` address. With `--json`,
balances are integer zatoshi and the array contains `id`, the addresses,
`transparent_zatoshi`, `ironwood_zatoshi`, `pq_transparent_address` (absent
before NU8), and `pq_transparent_zatoshi`. The command first requires `wallet_sync.state: ready`;
syncing or failed scans exit nonzero instead of printing stale balances.
This is not a full settlement test: use `ths wait` if node/index/wallet
alignment is required.

```console
ths wallet balances
ths wallet balances --json
```

### `ths wallet activity [--limit <N>] [--account <N>] [--kind <KIND>] [--status <STATUS>] [--before <ACTIVITY_ID>] [--watch]`

Prints recent canonical activity for the five development accounts, newest
first, together with pending or failed payment-journal entries. The output
includes external incoming payments. Each transaction appears once; internal
transfers retain both their source and destination accounts. It distinguishes
receives, sends, shields, unshields, and faucet payments, and shows their
status, route, amount,
transaction ID and confirmation block (when available), creation time, and any
retained payment error. External Regtest recipients are shown by their full
address. Faucet routes are labeled `faucet`; the hidden treasury account is
never exposed as a user account.

Without `--limit`, the server's default of 30 entries is used. An explicit
limit must be between 1 and 100. An environment with no activity prints a
short empty-state message.

`--account` keeps only activity involving one of accounts 1–5, as either a
source or a destination. `--kind` accepts the server values `send`, `faucet`,
and `transaction`; these are not the derived labels used in human-readable
output, so a shield, for example, is still a `transaction`. `--status` accepts
`preparing`, `prepared`, `broadcast`, `pending`, `confirmed`, `unconfirmed`,
and `failed`. Filters combine and are applied before the limit.

`--before <ACTIVITY_ID>` asks for the page of entries older than that activity
ID, with the same filters and limit. Use `--json` to read the `id` of the last
entry on a page and pass that exact value as the next page's `--before`. An ID
from a different filter set is stale and the server rejects the request;
propagate that error instead of restarting from the first page. `--before`
cannot be combined with `--watch`, which always follows the latest matching
entries.

```console
ths wallet activity
ths wallet activity --limit 20
ths wallet activity --account 2 --kind send --status confirmed
ths wallet activity --limit 30 --account 2 --json
ths wallet activity --limit 30 --account 2 --before wallet:send:abc123 --json
ths wallet activity --watch --kind transaction --status pending
ths wallet activity --watch
ths wallet activity --json
ths wallet activity --limit 20 --json
```

JSON output is the unmodified activity schema returned by
`GET /api/v1/activity`, including transaction direction, pools, decoded text
memos, mining metadata, `created_at`, and nullable `block_hash`. The
`from_accounts` and `to_accounts` arrays retain every development account
affected by a transaction. Their singular counterparts are populated only
when exactly one account is affected. Outputs to the hidden treasury are not
included in the displayed amount, recipients, or account lists. Detecting a
transparent source for an external incoming transaction is best effort and
uses one short, shared lookup budget, so an unavailable Zakura node does not
hold up the activity response.

`--watch` keeps the recent-activity view updated. The watch reads
`GET /api/v1/activity` every two seconds and never submits, retries, or
resumes payments. Any `--account`, `--kind`, and `--status` filters are sent on
every poll, so the view follows only matching entries; `--before` is rejected.
On a terminal it redraws in place under a header with the
last update time; on a pipe it prints only snapshots that changed. With
`--json`, each changed snapshot prints as one newline-delimited JSON array
and status messages go to stderr. `Ctrl+C` stops only the watcher and leaves
the environment running. When a read fails the watch re-checks the
environment: a restarting environment keeps polling with the last snapshot
marked unreachable, a stopped environment is reported while polling
continues so a restart resumes the view, and a deleted environment exits
with an error.

Native watches use the recorded launcher owner and instance state for these
checks; they do not call Docker. Recreating the same name starts a new instance
and ends the original watch, even if it reuses the old ports.

### `ths wallet tx <TXID> [--account <N>]`

Shows what the local wallet recorded about one transaction for accounts 1–5:
each output with its pool, index, value, sender, recipient, recipient address,
change flag, and memo, then the notes the accounts spent and the fee the wallet
stored. `--account` keeps only the outputs that account sent or received and
the notes it spent. Outputs the faucet paid show `faucet` as the sender; the
faucet's own change is never shown.

This reads the local wallet, not public chain data. A transaction no account is
involved in prints `No local account is involved in this transaction.` The
`Details` line says whether memos and change flags are final; see
[Read what the wallet recorded about a
transaction](connect-an-app.md#read-what-the-wallet-recorded-about-a-transaction).
A transaction ID the node doesn't know exits nonzero with the server's 404
message.

```console
ths wallet tx "$TXID"  # Set TXID to a transaction ID first.
ths wallet tx "$TXID" --account 2
ths wallet tx "$TXID" --json
```

`--json` prints the response of `GET /api/v1/transactions/{txid}/wallet`
unchanged.

### `ths wallet quote --from <N> --source-pool <POOL> --destination-pool <POOL>`

Shows how much one account could send along one pool route, and the network
fee for that route, without sending anything. It asks the same dry-run quote
the dashboard's **Send ZEC** dialog uses for its **Max** button
(`POST /api/v1/send/quote`); see
[quoting a send](accounts-and-balances.md#zec-zatoshi-and-spendability).

- `--from <N>` (required): account index, 1–5. The treasury account cannot be
  quoted.
- `--source-pool <ironwood|transparent|pq_transparent>` (required): pool the
  send would spend from.
- `--destination-pool <ironwood|transparent|pq_transparent>` (required): pool
  the send would pay into. Both pools are required because the fee depends on
  the route. See [post-quantum transparent payments](accounts-and-balances.md#post-quantum-transparent-payments-nu8).

```console
ths wallet quote --from 1 --source-pool ironwood --destination-pool ironwood
ths --name demo --json wallet quote --from 1 --source-pool ironwood --destination-pool transparent
```

The text output shows ZEC; `--json` keeps the server's integer zatoshi fields
and adds the route they answer:

```json
{
  "from_account": 1,
  "source_pool": "ironwood",
  "destination_pool": "transparent",
  "available_zatoshi": 500000000,
  "fee_zatoshi": 15000,
  "max_zatoshi": 499985000,
  "pending_zatoshi": 0,
  "anchor_height": null
}
```

- `available_zatoshi`: funds the quote's proposal could spend from the source
  pool. This can be lower than the pool's balance in `ths wallet balances`,
  for example while change is not yet spendable.
- `fee_zatoshi`: the fee for spending them along this route.
- `max_zatoshi`: the largest amount `ths wallet send` could send along this
  route. `--max` on `send`, `shield`, and `unshield` asks for its own quote
  when it runs, so it can submit a different amount if the wallet has changed.
- `pending_zatoshi` and `anchor_height`: Ironwood received in the latest
  block, which `max_zatoshi` leaves out until the chain reaches
  `anchor_height`. They are `0` and `null` when nothing is waiting. The text
  output adds a line naming the amount and the block.

The quote is a **snapshot** for the selected route, not a reservation: a later
payment, faucet, or mined block can change it, and it does not simulate one
particular amount. The fee depends on the destination pool rather than which
account receives, so the quote applies to a send to any development account
in that pool. Like `balances`, the command first requires
`wallet_sync.state: ready`.

The command never submits a payment and never saves an idempotency key. An
empty pool is a valid answer: `max_zatoshi` is `0` and the command exits 0.
Invalid arguments, a syncing or failed wallet, and server errors exit nonzero.

### `ths wallet faucet --accounts <LIST> [--amount <ZEC>] [--pool <POOL>]`

Funds one or more accounts from the treasury faucet in a single command.

- `--accounts <LIST>` (required): comma-separated account indices, e.g.
  `1,2,3,5`. Each listed account receives its own independent faucet
  transaction for the full `--amount`.
- `--amount <ZEC>`: amount to send to **each** account (default `1`, maximum
  `5`, matching the dashboard faucet's per-request limit).
- `--pool <ironwood|transparent|pq_transparent>`: which balance to fund
  (default `ironwood`). `pq_transparent` pays the account's post-quantum
  address from the treasury's Ironwood funds.

```console
# Fund accounts 1, 2, 3, and 5 with 3 ZEC each (shielded)
ths wallet faucet --accounts 1,2,3,5 --amount 3

# Fund a single account's transparent balance
ths wallet faucet --accounts 4 --amount 1 --pool transparent

# Machine-readable output, e.g. for a setup script
ths --json wallet faucet --accounts 1,2,3,4,5 --amount 5
```

The command attempts each selected account and reports confirmed, pending,
and failed results. Pending, unknown, or rejected work exits nonzero and keeps
the batch's journaled keys, including keys for accounts already terminal. It
submits each key once, then polls local keyed status within a shared 30-second
budget. Retry the same
amount, pool, account selection, and instance name to resume that batch; an
overlapping changed selection for the same amount and pool is rejected while
it remains unfinished. Changing the amount or pool selects a different intent.
Only a fully terminal batch (`confirmed` or stored `failed` for every member)
clears all its keys. Terminal failures still exit nonzero. After that,
rerunning the same command requests a new set of payments. JSON returns
`{funded:[confirmed operations],pending:[operations with retained keys],
failed:[diagnostic strings]}`; unknown pending members include `error`.

### `ths wallet send --from <N> (--to <N> | --to-address <ADDRESS>) (--amount <ZEC> | --max) [--source-pool <POOL>] [--destination-pool <POOL>] [--memo <TEXT>]`

Sends funds between development accounts or pools. It does the same thing as
the dashboard's **Send ZEC** dialog and uses the same endpoint
(`POST /api/v1/send`).

- `--from <N>` / `--to <N>` (required): two account indices,
  1–5. They may match when the source and destination pools differ. The treasury
  account cannot be used.
- `--to-address <ADDRESS>`: pay a Regtest unified or transparent address
  instead of `--to`, like the dashboard's **Other address** destination. The
  destination pool follows the address, so `--destination-pool` is not
  accepted; a unified address must include an Ironwood receiver.
- `--amount <ZEC>` / `--max` (exactly one required): send an explicit amount,
  or ask `POST /api/v1/send/quote` for the maximum spendable amount after the
  network fee. The CLI submits the server's quoted `max_zatoshi`; it does not
  calculate the fee itself. If the quote reports Ironwood waiting for its
  anchor block (`pending_zatoshi`), `--max` mines that block in auto mode and
  quotes again, so it sends everything; in the other mining modes it exits
  nonzero and names the block instead of sending less. See
  [spending newly confirmed Ironwood](architecture/operations.md#spending-newly-confirmed-ironwood).
  Spendable source funds must cover an explicit
  amount plus the fee; use the quote's `max_zatoshi` as the ceiling, rather
  than the displayed balance. See [`ths wallet quote`](#ths-wallet-quote---from-n---source-pool-pool---destination-pool-pool).
- `--source-pool <ironwood|transparent|pq_transparent>`: pool to spend from
  (default `ironwood`).
- `--destination-pool <ironwood|transparent|pq_transparent>`: pool the
  destination account receives into (default `ironwood`). A `--to-address`
  that starts with `tu` is paid as a post-quantum transparent address.
- `--memo <TEXT>`: optional memo for the recipient. See [Memos](#memos).

```console
# Move 1 ZEC from account 2's Ironwood balance to account 3's Ironwood balance
ths wallet send --from 2 --to 3 --amount 1

# Empty account 2's spendable Ironwood balance into account 3
ths wallet send --from 2 --to 3 --max

# Spend account 1's transparent balance into account 4's Ironwood balance
ths wallet send --from 1 --to 4 --amount 0.5 --source-pool transparent

# Move funds between pools within account 1
ths wallet send --from 1 --to 1 --amount 0.01 --destination-pool transparent
ths wallet send --from 1 --to 1 --amount 0.005 --source-pool transparent

# Attach a memo for the recipient
ths wallet send --from 2 --to 3 --amount 1 --memo "rent for October"

# Pay an app's own Regtest address from account 2
ths wallet send --from 2 --to-address uregtest1… --amount 0.1 --memo "order 42"
ths wallet send --from 2 --to-address tmXzrDnkD3c38xn8CRzSqg8azgK24iuvzFZ --amount 0.1

# Rejected: transparent outputs cannot carry a memo
ths wallet send --from 2 --to 3 --amount 1 --destination-pool transparent --memo "hi"
```

Same-account transfers require sufficient spendable funds for the amount and
fee; using the same account and pool is rejected. CLI `send`, `shield`, and
`unshield` journal a key for the resolved request body, including memo. Each
invocation submits once, then polls read-only keyed activity within a 30-second
budget. Pending, unknown, or rejected results retain the key; rerun unchanged
arguments and the same instance to resume. A stdout write error also retains
that identity, including the resolved amount for `--max`. Successfully reporting
`confirmed` or terminal `failed` clears it, so an identical command afterward can
create another payment.
Pending/unknown output includes the key (also in JSON) and exits nonzero;
see the [caller table](architecture/operations.md#which-caller-are-you-retrying).

### `ths wallet send --from <N> --uri <URI> [--amount <ZEC> | --max] [--source-pool <POOL>]`

Pays a ZIP-321 `zcash:` URI. The URI sets each destination (any Regtest unified
or transparent address), its pool, and any memo, so `--to`,
`--destination-pool`, and `--memo` can't be combined with `--uri`. The server
parses the URI, so the CLI and the API accept exactly the same URIs: payments
to supported Regtest addresses, with a text memo only for Ironwood.
Wrong-network, unsupported receiver, and nontext-memo requests are rejected.

A single-payment URI works like the **Payment request** field in the
dashboard's **Send ZEC** dialog (`POST /api/v1/zip321/parse`):

- `--amount <ZEC>` or `--max`: required when the URI has no amount, and rejected
  when it sets one. `--max` quotes against the destination pool parsed from the
  URI.

A multi-recipient URI (one with more than one payment, such as `address` and
`address.1`) pays every recipient in **one transaction**, recorded as one
payment with one idempotency key, txid, and status. An indexed address alone,
as in `zcash:?address.1=...`, is still a single payment. The CLI submits the
whole URI to `POST /api/v1/send`:

- Every payment must set a positive amount, so `--amount` and `--max` are
  rejected. Transparent outputs must be at least 54 zatoshi.
- An invalid payment rejects the whole URI before anything is recorded; there
  is no partial payout.
- No payment may return to the source account in the source pool.
- The retained idempotency key covers the payments, not the URI text: reordering
  or renumbering them resumes the pending payment, while changing a recipient,
  amount, memo, source account, or source pool starts a new one.
- Output shows the total, then each recipient with its amount, pool, and memo.

```console
DASHBOARD_URL="$(ths endpoints --json | python3 -c 'import json,sys; print(json.load(sys.stdin)["dashboard"])')"
URI="$(curl -fsS "$DASHBOARD_URL/api/v1/zip321/request" -H 'content-type: application/json' --data '{"account_id":2,"amount_zatoshi":1000000,"memo":"coffee"}' | python3 -c 'import json,sys; print(json.load(sys.stdin)["uri"])')"
ths wallet send --from 1 --uri "$URI"
# Pay a request for 0.01 ZEC with the memo "coffee"
ths wallet send --from 1 --uri "zcash:uregtest1...?amount=0.01&memo=Y29mZmVl"

# A URI without an amount needs --amount
ths wallet send --from 1 --uri "zcash:tm..." --amount 0.5

# Or send the maximum available after fees
ths wallet send --from 1 --uri "zcash:tm..." --max

# Pay two recipients in one transaction
ths wallet send --from 1 --uri "zcash:?address=uregtest1...&amount=0.1&address.1=tm...&amount.1=0.2"
```

### `ths wallet shield --from <N> --to <N> (--amount <ZEC> | --max) [--memo <TEXT>]`

Shorthand for `ths wallet send` with `--source-pool transparent
--destination-pool ironwood`: spends one account's transparent balance into
the same or another account's Ironwood balance.

- `--from <N>` (required): account to spend transparent funds from.
- `--to <N>` (required): account to receive them as Ironwood funds; may match
  `--from`.
- `--amount <ZEC>` / `--max` (exactly one required).
- `--memo <TEXT>`: optional memo on the Ironwood output (up to 512 bytes).

```console
# Shield 0.5 ZEC of account 4's transparent balance into account 2's Ironwood balance
ths wallet shield --from 4 --to 2 --amount 0.5

# Shield within account 1
ths wallet shield --from 1 --to 1 --amount 0.005

# Shield the maximum spendable transparent balance after fees
ths wallet shield --from 1 --to 1 --max

# The same, with a memo
ths wallet shield --from 4 --to 2 --amount 0.5 --memo "welcome to the shielded pool"
```

These transfers require sufficient spendable funds for the amount and fee.

> Note: wallet input selection may route leftover transparent change into
> the shielded pool as well. Shielding "0.5 ZEC" from an account holding
> 1 transparent ZEC can leave that account with its change in Ironwood
> rather than transparent.

### `ths wallet unshield --from <N> --to <N> (--amount <ZEC> | --max)`

Shorthand for `ths wallet send` with `--source-pool ironwood
--destination-pool transparent`: spends one account's Ironwood balance into
the same or another account's transparent balance. It takes no memo, because
transparent outputs cannot carry one.

- `--from <N>` (required): account to spend Ironwood funds from.
- `--to <N>` (required): account to receive them as transparent funds; may match
  `--from`.
- `--amount <ZEC>` / `--max` (exactly one required).

```console
# Unshield 0.2 ZEC from account 1's Ironwood balance into account 3's transparent balance
ths wallet unshield --from 1 --to 3 --amount 0.2

# Unshield within account 1
ths wallet unshield --from 1 --to 1 --amount 0.01

# Unshield the maximum spendable Ironwood balance after fees
ths wallet unshield --from 1 --to 1 --max
```

### Memos

Zcash lets the sender attach a memo of up to 512 bytes to an Ironwood output
(ZIP 302). The memo is encrypted to the recipient. Only holders of that
account's keys can read it.

- A memo is only allowed when the destination pool is `ironwood`. With a
  `transparent` destination, `ths`, the dashboard, and the API all reject it.
  Transparent outputs have no memo field, and none is invented.
- `ths wallet send`, `ths wallet shield`, and the dashboard's **Send ZEC**
  dialog accept a memo. `ths faucet`, `ths wallet faucet`, and
  `ths wallet unshield` do not.
- The limit is 512 **bytes**, not characters. Non-ASCII text, such as emoji or
  CJK characters, takes several bytes per character.
- Leaving out `--memo` sends no memo. `--memo ""` sends an explicit empty
  text memo.
- A memo can't end with a NUL (U+0000) character. Memos are padded with zero
  bytes, so a trailing NUL would be lost when the memo is read.
- The memo is attached to the recipient's output only. Change returned to the
  sender has no memo.
- The block explorer's public transaction data never shows memo plaintext.
  `ths wallet tx` and the Explorer's **Decrypt actions** button show the memos
  the local wallet recorded for accounts 1–5.
- All five accounts and the treasury come from one seed as separate ZIP-32
  accounts. A viewing-only wallet imported with one account's viewing key can
  decrypt only the memos sent to that account.

The server stores the supplied memo separately in its idempotency record.
An omitted memo and a `null` memo are equivalent; explicitly empty text is a
different payment intent. Changing the memo under an existing direct API key
returns HTTP 409. Activity's `memos` lists the text memos the wallet can
decrypt; the dashboard shows memos on the Explorer transaction page instead of
on activity rows. ZIP-321 parsing can
return a supplied URI memo without reading one from a transaction.

`GET /api/v1/accounts` returns a `unified_full_viewing_key` for each user
account. Import it into an external wallet that can decrypt memos to read
those sent to that account's Ironwood outputs.

### Putting it together: seeding a fresh environment

A typical setup starts the environment in one terminal:

```console
ths --name demo start --no-open
```

Wait for `demo is ready`, then run these commands in a second terminal:

```console
ths --name demo wallet faucet --accounts 1,2,3,4,5 --amount 5
ths --name demo wallet faucet --accounts 2 --amount 1 --pool transparent
ths --name demo wallet shield --from 2 --to 4 --amount 0.5
ths --name demo wallet send --from 1 --to 3 --amount 1 --memo "welcome"
```

This funds all five accounts, gives account 2 some transparent balance,
shields part of it into account 4, and sends shielded funds with a memo from
account 1 to account 3, all without opening the dashboard.

---

## `ths completions bash|zsh|fish`

Prints a completion script for bash, zsh, or fish. The script covers every
`ths` command and flag, including `wallet` subcommands. It does not start an
environment or contact Docker. Save it where your shell loads completions,
then open a new terminal.

```console
# bash (requires the bash-completion package)
mkdir -p ~/.local/share/bash-completion/completions
ths completions bash > ~/.local/share/bash-completion/completions/ths

# zsh
mkdir -p ~/.zsh/completions
ths completions zsh > ~/.zsh/completions/_ths

# fish
mkdir -p ~/.config/fish/completions
ths completions fish > ~/.config/fish/completions/ths.fish
```

Zsh loads `~/.zsh/completions` only when that directory is on `fpath` before
`compinit`:

```zsh
fpath=(~/.zsh/completions $fpath)
autoload -U compinit
compinit
```

---

## Command summary

| Command | What it does |
| --- | --- |
| `ths` | Start a fresh native environment and open the dashboard |
| `ths start --docker` | Start the environment in Docker containers |
| `ths start --no-open` | Start without opening a browser |
| `ths start --detach` | Return once ready and leave the environment running until `ths stop` |
| `ths start --port-offset <N>` | Shift loopback host ports by a multiple of 10 for another instance |
| `ths start --free-ports` | Take unused loopback ports instead of the fixed defaults |
| `ths start --block-time <SECONDS>` | Interval mining: mine an empty block every `SECONDS` seconds |
| `ths start --mine-on-mempool` | Mempool mining: mine when the mempool holds new transactions |
| `ths start --no-auto-mine` | Manual mining: nothing is mined until `ths mine` |
| `ths start --nu7-height <HEIGHT>` | Activate NU7 at `HEIGHT` instead of block 1, fixed for the instance |
| `ths start --nu8-height <HEIGHT>` | Activate NU8 at `HEIGHT` instead of the NU7 height, fixed for the instance |
| `ths wait [--timeout]` | Wait for existing node/index/wallet settlement |
| `ths run [--docker] [--timeout] -- <command>` | Run a child in a fresh settled instance, then clean up |
| `ths build [--dev]` | Build runtime images from source |
| `ths pull` | Pull the exact images for this launcher version |
| `ths status [--json]` | Show environment service state and endpoints |
| `ths open` | Open the running dashboard |
| `ths endpoints [--json \| --env]` | Print endpoints, or `export` lines for the variables `ths run` passes to its child |
| `ths rpc [--raw] [--yes] <METHOD> [PARAMS...]` | Call the instance's Zakura JSON-RPC and print the result |
| `ths tx <TXID> [--json]` | Show explorer transaction data |
| `ths block [ID] [--json]` | Show a block by height or hash, or the chain tip when omitted |
| `ths mine <N>` | Mine blocks and synchronize the wallet |
| `ths reorg --depth N [--keep-txs]` | Replace recent blocks, optionally attempting transaction reinclusion |
| `ths rollback --depth N` | Remove recent blocks without replacements |
| `ths faucet <ADDRESS> [--amount]` | Send disposable ZEC to any Regtest address |
| `ths wallet balances [--json]` | Print the five accounts' balances and addresses |
| `ths wallet activity [--limit N] [--account N] [--kind KIND] [--status STATUS] [--before ID] [--watch] [--json]` | Print recent development-wallet activity, with filters and older pages |
| `ths wallet quote --from --source-pool --destination-pool [--json]` | Show an account's maximum send and fee for one pool route without sending |
| `ths wallet faucet --accounts <LIST> [--amount] [--pool]` | Fund one or more of the five accounts by index |
| `ths wallet send --from --to (--amount \| --max) [--source-pool] [--destination-pool] [--memo]` | Send between accounts or pools, optionally with an Ironwood memo |
| `ths wallet send --from --uri [--amount \| --max] [--source-pool]` | Pay a ZIP-321 `zcash:` URI to any Regtest addresses, several recipients in one transaction |
| `ths wallet shield --from --to (--amount \| --max) [--memo]` | Spend transparent funds into the same or another account's Ironwood balance |
| `ths wallet unshield --from --to (--amount \| --max)` | Spend Ironwood funds into the same or another account's transparent balance |
| `ths logs [service] [-f] [--tail N \| --head N]` | Stream or print service logs |
| `ths list` | List environments and their container status |
| `ths stop` | Stop and delete the environment |
| `ths reset --force` | Force-delete one environment and all its data |
| `ths doctor [--docker]` | Check the native runtime, or Docker |
| `ths update [--check]` | Check for or install a newer release |
| `ths uninstall` | Remove the installed launcher executable |
| `ths completions bash\|zsh\|fish` | Print a shell completion script for every command and flag |

Every command accepts `--name` for isolated environments. For more on running
them side by side, see [Chapter
1](getting-started.md#give-another-experiment-its-own-name).

The [troubleshooting appendix](troubleshooting.md) starts from observable
symptoms; [Chapter 7](connect-an-app.md) shows how to use the same live
endpoints from your own code.
