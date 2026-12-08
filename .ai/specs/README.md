# ThoughtKhoral agent gateway specifications

## Current applicability

The canonical gateway provides the deterministic Reference Agent path and the
pinned Codex mediator. This source tree also includes the standalone Pi
dispatcher for the opt-in room text-turn profile.
[Workspace source and acceptance map](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/how/workspace-state.md)

## Controlled room v2

The agent gateway provides the opt-in room v2 dispatcher for the standalone
Brief Agent and the Reference Agent A2A brief summary path. Both workers
use task-bound durable receipts and authenticate before the gateway polls
for room v2 tasks. The December 8 packaged rehearsal exercised both paths.
The [agent gateway How](how/a2a-agent-gateway-foundation.md) describes startup and receipt recovery.
[Room v2 rehearsal](https://github.com/thoughtkhoral/thought-khoral-platform/blob/595fd84201a0a17b3097884db346a4406386a516/docs/room-v2-rehearsal-2026-12-08.md)

## Pi room text-turn candidate

The Pi dispatcher claims authenticated broker tasks and invokes the pinned
Pi SDK worker. It recovers a durable worker receipt after uncertain delivery
and retries broker acknowledgements. Nine unit tests and the disposable
platform fixture passed on candidate commit `b7e1377`.

The dispatcher binds the task ID, room, agent and context digest to the
durable worker receipt. Workload authorization uses a dedicated broker
audience and a separate worker credential. Recovery after uncertain delivery
reads the receipt before submitting a terminal result.
[Dispatcher source](../../src/pi_mediator.rs)

<a id="current-workspace-state--2026-11-20"></a>

## Codex workspace checkpoint — 2026-11-20

Conversation v1.1 is published and the released broker/UI consumers and packaged profile are verified on local branches. At this checkpoint the Codex mediator retained its compatible published-v1.0 pin and runtime baseline `48a72bc`. Native/package/synthetic preparation evidence does not close assembled-stack/private-DNS/browser/live-provider gates. The deterministic reference-agent path and deferred remote/MCP boundary remain unchanged.

Exact clean snapshots preserved the runtime source and contract pins for this
Codex checkpoint.

See the [root workspace authority](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/how/workspace-state.md) for exact source/release
identities, preserved source snapshots and remaining gates. Documentation-only
HEADs are not substitutions for frozen acceptance commits. Earlier dated
checkpoints retain their historical evidence; no runtime suite was rerun for
this prose refresh.

Parent requirements in the ThoughtKhoral root `.ai/specs/` apply here. The
approved A2A foundation authorizes one locally controlled deterministic
reference integration. This repository is in active development, not a general
remote-agent admission or production service.

See the [root specification index](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/README.md).

For the coordinated Codex conversation status across all projects, see the [shared status guide](https://github.com/thoughtkhoral/thought-khoral/blob/main/docs/codex-conversation-status.md).

<a id="current-verification-boundary--2026-11-19"></a>

## Historical verification boundary — 2026-11-19

The reviewed conversation mediator is on GitHub `main` and remains compatible
with the published v1.0 profile. The defaults amendment required no mediator
runtime change. The October provider-free mediator and composed synthetic
results retain their exact source attribution.

The [owning conversation design](how/codex-mediation.md) and
[coordinated plan](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/how/codex-room-conversations-implementation-plan.md)
are authoritative for implementation and evidence. The later native Linux CI
closes only the worker's tested build/runtime/package-policy gates. It does not
retest this repository or close Task 9 packaged room-stack, rendered-browser,
live-provider, v1.1 publication or production/release acceptance. Earlier dated
checkpoints below preserve the state at their recording time; their local-only,
unmerged and pending-push wording is historical.

## Local areas

- [What: deferred agent gateway (superseded for the local foundation)](what/deferred-agent-gateway.md)
- [What: A2A agent gateway foundation](what/a2a-agent-gateway-foundation.md)
- [What: public documentation](what/public-documentation.md)
- [How: historical specification-only boundary](how/specification-only.md)
- [How: A2A agent gateway foundation design](how/a2a-agent-gateway-foundation.md)
- [Implementation plan](https://github.com/thoughtkhoral/thought-khoral/blob/main/docs/superpowers/plans/2026-09-21-a2a-agent-gateway-foundation.md)
- [Decision 002: ThoughtKhoral project identity](decisions/002-thoughtkhoral-identity.md)

## Approved Codex room-participation extension

- [What: codex mediation](what/codex-mediation.md)
- [How: codex mediation](how/codex-mediation.md)
- [Coordinated implementation plan](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/how/codex-room-conversations-implementation-plan.md)

Approved by the maintainer on 2026-10-05 under [issue 1](https://github.com/thoughtkhoral/thought-khoral-agent-gateway/issues/1).
Implementation follows the coordinated plan and its artifact/dependency gates.
Existing runtime behavior is unchanged until the relevant tasks pass verification.

## Task 9 synthetic verification and correction checkpoint — 2026-10-07

The pre-amendment review snapshot and local mediation evidence are recorded in
the [owning checkpoint](how/codex-mediation.md). The approved defaults amendment
and its reviewed synthetic candidate resolve the UI finding F1 for that
candidate; the mediator itself remains unchanged and v1.0-compatible at reviewed
revision `6c3d96b4763871b9addc9bc7223e71ee7d38abd9`. The candidate run does not
merge this repository's runtime or authorize publication, packaged-stack
activation, or live provider use. Those gates remain pending.

## Approved defaults-discovery amendment — 2026-10-07

The amendment is governed by the [approved Codex design](https://github.com/thoughtkhoral/thought-khoral-codex-agent/blob/main/.ai/specs/how/default-settings-discovery-proposal.md)
and the [coordinated candidate checkpoint](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/how/codex-room-conversations-implementation-plan.md).
It adds behavior in the broker, contracts, UI and platform candidate branches.
This mediator remains on the published v1.0 profile and required no runtime
change for defaults discovery.

## Local main integration checkpoint — 2026-10-07

After explicit user authorization, the reviewed mediator source at
`6c3d96b4763871b9addc9bc7223e71ee7d38abd9` was merged into local `main`.
The mediator continues to consume the published v1.0 profile; publication,
provider use, service activation, packaged-stack verification, and push remain
separate gates. Verification is recorded in the owning How.

## Current POC publication checkpoint — 2026-10-07

The reviewed Codex conversation mediator is pushed to GitHub `main` at
`efb29b3f9afa3ed51ddad409a66cd48cf8bf59dd`. Provider-free mediator tests passed
in the reviewed source. Packaged-stack, identity/browser, and separately
authorized live verification remain open; this experimental POC is not claimed
production-ready.
