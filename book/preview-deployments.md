# Appendix D: Pull request previews

A **preview** is a throwaway Regtest environment for one pull request. It
lets a reviewer open the dashboard of a branch, mine a block, fund an
account, and send test ZEC without installing anything.

The preview is disposable. It runs on its own throwaway machine, it
holds no value, and the machine is deleted when the pull request closes
(or 24 hours after it was provisioned, whichever comes first).

This appendix describes how a preview is reached, how it is isolated, what it
is named, who may approve it, and how it is removed. The workflow that
implements it is `.github/workflows/preview.yml`, and the rules it follows
live in `tools/preview/preview.py`.

## The access path

Every host-published service of a `ths` instance stays on `127.0.0.1`. A
preview keeps that rule: the launcher publishes the dashboard, the Zakura RPC
endpoint, the P2P port, and lightwalletd on the loopback interface of the
preview host, and on nothing else.

Reviewers reach it through **Caddy** on the preview machine itself:

```
reviewer ──http──▶ preview machine :80 (Caddy) ──▶ 127.0.0.1:<dashboard port>
```

Caddy listens on the machine's port 80 and forwards to the dashboard on
loopback. A firewall on the machine leaves only SSH and HTTP open, so the
Zakura RPC, P2P and lightwalletd ports stay unreachable from outside. There is
no separate ingress host or DNS record to run: the address a reviewer opens is
the machine's own, `http://<machine IP>`, and the workflow posts it only after
a request to it from the runner succeeds.

Anyone with the link can open the dashboard. A preview is disposable Regtest
with no value, so it is not a place for anything private, and it is not a
security boundary.

## The isolation

A preview is its own `ths` instance, so it is isolated in the same way a
developer's instance is:

| Part | Preview |
| --- | --- |
| Chain | Its own Regtest chain in its own volume. |
| Wallet | Its own wallet volume with its own development accounts. |
| Network | Its own Docker network. |
| Ports | Its own loopback ports, offset from the defaults. |
| Host | Its own throwaway machine, provisioned for this pull request and deleted when the pull request closes or after 24 hours. |
| Secrets | None. A preview machine holds no key, no token, and no production setting. |

Nothing is shared with production, and nothing is shared with another
preview. Two previews of two pull requests run on two machines, with two
instances, two networks, two sets of volumes, and two port blocks. The
machine is provisioned with Docker, Caddy and a firewall, receives only the
built artifact, and is deleted whole — there is no reused preview host
for pull request code to persist on between previews.

The pull request code does run on the preview machine, because that is
what a preview is for. Treat the machine as untrusted: it gets no
credentials, no access to production networks, and no cloud metadata
service beyond what the provider gives every customer. The provider
token and the SSH key that manages the machine live only in the
GitHub-hosted jobs that provision and delete it; they are never copied
to the machine.

## The names

Every resource of a preview is named after the pull request, so a reviewer
can tell whose preview it is and a cleanup can never touch another
instance's data.

| Thing | Name for pull request 412 |
| --- | --- |
| Preview machine | `ths-preview-pr-412` |
| Launcher instance | `preview-pr-412` |
| Containers | `ths-preview-pr-412-app`, `-zakura`, `-init` |
| Volumes | `ths-preview-pr-412-chain`, `-wallet`, `-lightwalletd`, `-config` |
| Docker network | `ths-preview-pr-412` |
| Docker label | `com.zakura.ths.instance=preview-pr-412` |
| Host state | `pr-412.json` |

The instance name fits the launcher's rules: one to forty lowercase letters,
digits, or internal hyphens.

The ports are the launcher's default ports plus a **port offset** that is a
multiple of ten. The offset is chosen from the pull request number and then
recorded on the preview host, so a later commit reuses it and the address a
reviewer already has keeps working. When the recorded ports are busy, the
workflow picks the next free block and says so in the status comment.

## The approval

The build runs before any approval, as a plain `pull_request` job with no
secret. Deploying the built output needs a maintainer.

1. A pull request is opened, or a commit is pushed to it. The plain
   `pull_request` build runs with no secret and keeps its artifact for a
   day. The trusted `pull_request_target` run posts a status comment that
   says the preview waits for approval.
2. A maintainer comments `/preview approve` on the pull request. The
   workflow checks the comment author's actual permission on this
   repository through the GitHub API — organization membership alone is
   not enough — so only `write`, `maintain`, or `admin` can approve.
3. The approval is bound to the head commit at the moment of the comment.
   The trusted run never builds: it downloads the artifact of the plain
   `pull_request` build of that commit, provisions a fresh machine, and runs
   the artifact only there. If that build has not passed yet, the deploy
   says so, and the maintainer approves again once it has.
4. A later commit needs a later approval. The recorded approval names one
   commit, and a new commit does not inherit it.

Other commands on the same pull request:

| Command | Effect |
| --- | --- |
| `/preview approve` | Approve the current head commit and deploy it. |
| `/preview deny` | Withdraw the approval. |
| `/preview teardown` | Remove the preview now. |
| `/preview status` | Repeat the current state of the preview. |

A comment from somebody without write access to this repository is
ignored, and the workflow says so in its log.

No GitHub environment holds preview secrets, and no job names one. The
cloud provider token is a repository secret that only the
GitHub-hosted provision, teardown, and sweep steps read; the SSH key
that reaches a cloud machine exists only in the deploy job's step on
the runner. Neither is copied to the preview machine.

## The permissions

Every job asks for the least it needs, and the workflow starts with read
access to the repository only.

| Job | Runs | Permissions | Sees a secret |
| --- | --- | --- | --- |
| `plan` | The workflow's own code. | `contents: read`, `pull-requests: write` | No |
| `build` | The pull request code, on a plain `pull_request` job. | `contents: read` | No |
| `deploy` | The workflow's own code on a GitHub-hosted runner. It copies the built artifact to a fresh machine and runs it only there. | `contents: read`, `pull-requests: write`, `actions: read` (to download the build) | The provider token only in its provision step; the SSH key only in its deploy step |
| `teardown` | The workflow's own code. | `contents: read`, `pull-requests: write` | The provider token, to delete the machine |
| `status` | The workflow's own code. | `contents: read`, `pull-requests: write` | No |
| `sweep` | The workflow's own code. | `contents: read` | The provider token, to delete expired machines |

The `plan`, `deploy`, `teardown`, and `status` jobs check out the base
branch in their trusted runs, so the code that decides and that cleans up is
never the code of the pull request. The `build` job is the only job that
checks out the pull request, and it runs only in the plain `pull_request` run,
with no secret and no write scope. So the pull request's code never runs where
it could reach the base branch's token or Actions cache.

The credentials are short-lived: the workflow uses the automatic
`GITHUB_TOKEN` of the run, which expires with the run.

## The settings

These repository variables describe the preview host. They are not secrets,
and a maintainer sets them once.

| Variable | Meaning |
| --- | --- |
| `PREVIEW_SERVER_TYPE` | The cloud server type. Defaults to `cx33` (4 vCPU, 8 GB). |
| `PREVIEW_MACHINE_IMAGE` | The base image of a preview machine. Defaults to `ubuntu-24.04`; cloud-init installs Docker, Caddy and the firewall. |
| `PREVIEW_SSH_PUBLIC_KEY` | The public key installed for `root` on a cloud machine, so the deploy job can reach it. The matching private key is the `PREVIEW_SSH_KEY` secret. The machine's own host key is generated at provisioning and checked on every connection. |

Two repository secrets exist, and neither reaches a preview machine:
`PREVIEW_CLOUD_TOKEN` (the provider token, read only by the
GitHub-hosted provision, teardown, and sweep jobs) and
`PREVIEW_SSH_KEY` (the private key matching `PREVIEW_SSH_PUBLIC_KEY`,
read only by the deploy job's step on the runner).

`THS_PREVIEW_STATE_DIR` on the preview host names the directory that holds
one state file per preview. It defaults to
`~/.local/state/ths-preview`.

## The cleanup

A preview machine is deleted when the pull request closes or is merged,
and in any case 24 hours after it was provisioned. Deleting the machine
deletes everything on it: containers, volumes, network, chain, and
wallet. The teardown job runs on a GitHub-hosted runner and asks the
provider to delete the machine by its `ths.preview.pr` label, so it
never waits for a preview environment approval, and it can be run again
by hand. Because the state that names the preview is only forgotten
after a removal succeeds, a failed teardown keeps everything a retry
needs.

An hourly sweep deletes every labelled cloud machine whose TTL has
passed, so a missed close event cannot leak a machine that bills by
the hour.

When the automatic removal fails, run it again by hand from the
**Actions** tab: run the **Pull request preview** workflow with the pull
request number and the action `teardown`. The same workflow deploys a preview
again with the action `deploy`, which needs the approval of the current head
commit.

## The cost

Costs are dominated by the preview machines. GitHub-hosted runners are
free in a public repository: the plain build, the planning, the
provisioning, and the teardown jobs cost no compute minutes, and the
build artifact expires after a day.

Per preview, the cost is the machine's hourly rate times the hours it
lives, which the 24-hour TTL bounds. With Hetzner Cloud in the EU
(prices checked December 2026, excluding VAT, hourly billing up to the
monthly cap, deleted machines billed only for their hours):

| Machine | €/hour | 6 hours | 24 hours (TTL) |
| --- | --- | --- | --- |
| CX23 (2 vCPU, 4 GB) | €0.0088 | €0.05 | €0.21 |
| CX33 (4 vCPU, 8 GB) | €0.0136 | €0.08 | €0.33 |
| CPX22 (2 vCPU, 4 GB) | €0.0272 | €0.16 | €0.65 |

There is no always-on host: Caddy runs on each preview machine. At an
average lifetime of 12 hours on a CX33, 10 previews cost about €1.60 a
month, 50 previews about €8, and 100 previews about €16.
The TTL and a concurrency cap on provisioned machines bound the worst
case. Before enabling previews, confirm the machine size with one real
run that records peak memory and CPU, and re-check the provider's
current prices: they change, and other providers price differently.

## What a preview is not

- It is not a security boundary. The pull request code runs on the preview
  host.
- It is not a production environment. It is Regtest, it is disposable, and
  it holds no value.
- It is not a replacement for the checks in [Appendix B](development.md). A
  green preview does not mean the branch is correct.
- It does not show a change to the launcher itself unless the launcher is
  built from the branch, which the workflow does.

**Next:** [troubleshoot a preview](troubleshooting.md), or go back to
[Appendix B](development.md).
