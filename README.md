# ThoughtKhoral agent gateway

## Implementation status

The canonical gateway provides the deterministic Reference Agent path and the
opt-in Codex mediator. The standalone Pi mediator claims room tasks with its
dedicated workload identity, dispatches them to the SDK worker, and recovers
bound receipts after uncertain delivery. Its two-human mock fixture passed on
candidate commit `b7e1377`.
[Project specifications](.ai/specs/README.md#current-applicability) · [Documentation index](docs/README.md)

The agent gateway provides the opt-in room v2 dispatcher for the standalone
Brief Agent and the Reference Agent A2A brief summary path. Both workers
use task-bound durable receipts and authenticate before the gateway polls
for room v2 tasks. The December 8 packaged rehearsal exercised both paths.
See the [agent gateway How](.ai/specs/how/a2a-agent-gateway-foundation.md) for configuration.
[Room v2 rehearsal](https://github.com/thoughtkhoral/thought-khoral-platform/blob/595fd84201a0a17b3097884db346a4406386a516/docs/room-v2-rehearsal-2026-12-08.md)

[Project documentation](docs/README.md) · [Documentation requirements](.ai/specs/what/public-documentation.md)

<a id="current-workspace-context--2026-11-20"></a>

## Codex workspace checkpoint — 2026-11-20

Conversation v1.1 is published and the released broker/UI consumers and packaged profile are verified on local branches. At this checkpoint the Codex mediator retained its compatible published-v1.0 pin and runtime baseline `48a72bc`. Native/package/synthetic preparation evidence does not close assembled-stack/private-DNS/browser/live-provider gates. The deterministic reference-agent path and deferred remote/MCP boundary remain unchanged.

Exact clean snapshots preserved the runtime source and contract pins for this
Codex checkpoint.

Derived from the [local specification index](.ai/specs/README.md) and
[root workspace authority](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/how/workspace-state.md).
The cited tests retain their original source identities; this documentation
refresh adds no activation, publication or runtime acceptance.

`thought-khoral-agent-gateway` is the mediated boundary between governed rooms
and admitted local A2A agents. It uses the Room
Context Broker and is intentionally not a general remote-agent or MCP runtime.

## Status

The local foundation is runnable only through the sibling ThoughtKhoral
platform's rootless development stack. See [the verification
procedure](docs/verification/a2a-foundation.md). It accepts exactly the pinned
Reference Agent and its two deterministic skills by default. The approved
[Codex mediation extension](.ai/specs/how/codex-mediation.md) is merged and
pushed to GitHub `main` at `efb29b3f9afa3ed51ddad409a66cd48cf8bf59dd`.
Provider-free mediator tests passed. Codex remains opt-in; packaged-stack and
separately authorized live-provider verification remain open. See the [shared
status guide](https://github.com/thoughtkhoral/thought-khoral/blob/main/docs/codex-conversation-status.md) for the cross-project state and remaining gates.

The gateway pins a reviewed retained-v1 room contract revision in
[`contracts/lock.json`](contracts/lock.json). Its authenticated internal task
interface and local A2A transport are separate from the browser room protocol;
neither grants direct room storage or active-decision authority.

With rootless Podman and sibling platform, room-gateway, memory-engine, and UI
checkouts available, run the integration gate from the platform directory:

```sh
podman-compose up --build -d
bash scripts/smoke.sh
```

For the gateway's own tests, run `cargo fmt --check` and `cargo test` here.
Verify the independently published conversation artifact with
`python3 scripts/check_conversation_pin.py`. Codex routing uses its own exact
profile validators and private transport records; the deterministic validator
retains its existing contract. The broker owns room authorization and storage.

Read the [local specification index](.ai/specs/README.md), the
[deferred capability specification](.ai/specs/what/deferred-agent-gateway.md),
[approved local A2A foundation](.ai/specs/what/a2a-agent-gateway-foundation.md),
and the [ThoughtKhoral repository map](https://github.com/thoughtkhoral/thought-khoral/blob/main/docs/repository-map.md).

## Contributing

Use an issue to propose scope, contracts, security boundaries, or evidence for
an implementation plan. Changes remain governed by the approved What, How,
and implementation plan. See the
[organization contribution guide](https://github.com/thoughtkhoral/.github/blob/main/CONTRIBUTING.md).
