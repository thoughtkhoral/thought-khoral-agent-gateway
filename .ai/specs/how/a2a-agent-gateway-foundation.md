# A2A agent gateway foundation — design

## Status

Approved for the local deterministic reference integration under the root
implementation plan. Production workload identity and remote admission remain
separate work.

## Governing specifications

- Root [Decision 007 — A2A agent gateway foundation](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/decisions/007-a2a-agent-gateway-foundation.md)
- Local [What: A2A agent gateway foundation](../what/a2a-agent-gateway-foundation.md)
- Root [Decision 005 — Room-scoped POC memory](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/decisions/005-room-scoped-poc-memory.md)
- Root [Decision 006 — Initial room agent task dispatch](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/decisions/006-agent-task-dispatch.md)

## Architecture

The implementation has four isolated responsibilities:

| Component | Responsibility | Authority it does not have |
| --- | --- | --- |
| Room gateway | Authorize room operations, assemble authorized context, persist and deliver governed events. | External-agent transport or execution. |
| Agent gateway | Pin/register the local agent, mediate A2A, validate incoming A2A updates, and translate them to room-gateway submissions. | Direct database access, room authorization decisions, or active-context mutation. |
| Reference agent | Execute two deterministic A2A skills from one supplied context packet. | Room credentials, room APIs, database/filesystem/shell access, unrestricted egress. |
| Workspace UI | Render normalized task progress, terminal results, citations, and an optional external-handoff link. | A2A invocation, event synthesis, or auto-navigation. |

The agent gateway uses the official `a2aproject/a2a-rs` core types and client.
It should use A2A's Agent Card, Task, status-update, artifact, and protocol
negotiation semantics rather than duplicate a parallel external-agent wire
format. A2A library types are transport adapters, not domain types: local
domain records remain independent of the dependency.

## Invocation and context flow

### Controlled multi-agent room v2

The opt-in mediator follows the
[approved workspace design](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/how/controlled-multi-agent-mvp.md)
and pins the [room v2 contracts release](https://github.com/thoughtkhoral/thought-khoral-contracts/releases/tag/n2n-room-v2.0.0).
Its room-gateway client uses the existing workload credential and fixed
origin for v2 claim, context reread and completion. A claim owns its lease
token and binds to its issuing origin. The client checks that binding
before sending any credential or task result.

Before passing context to a worker, the mediator checks the assigned agent,
lease lifetime, room and event bindings, and the canonical packet digest.
A brief publisher receives invocation input alone. A summary skill receives
one validated room-wide brief at or before the issued context revision.
Context reread must preserve the original task, token and digest.
Completion derives its binding from that claim and carries only the typed
result and optional pinned delegation object. The mediator can save a
prepared terminal submission in protected state and restore it after restart.
Completion retries can use that record to recover the original receipt after
the lease expires. The record carries the issuer, lease token and submission.
Only the submission fields enter the request body.

Each v2 dispatcher serves one admitted worker and exclusively locks a
separate private checkpoint directory owned by the mediator UID. The durable
task ID and a digest of the execution input bind worker receipts across
lease renewals. Before starting work, the dispatcher rechecks the lease and
saves its intent. An uncertain
start only triggers receipt lookup. If a renewed lease still finds no
worker receipt after the original attempt expired, the dispatcher closes
the task with a content-free failure.

The dispatcher saves a terminal submission before calling the room gateway.
It rotates through active checkpoints and gives one recovery attempt a turn
before polling for fresh work. A task-local conflict or corrupt checkpoint
blocks further worker starts for that task. When an old lease is rejected,
the dispatcher removes its credential and saved result. A fresh claim
recovers the worker receipt only when the execution input is identical.
The worker adapter must deduplicate the task ID before execution and keep
the bound receipt available for recovery.

The Brief Agent runs as a separate executable on `127.0.0.1:9094`. Its
`/internal/v1/brief-agent/start` and `/internal/v1/brief-agent/receipt` routes
require a dedicated inbound bearer and bind to the configured agent ID,
durable task ID and execution input digest. The mediator sends the admitted
packet without a room-gateway lease token. The worker saves a reservation
before computing the result and persists the terminal receipt before replying.
If recovery finds a reservation without a terminal receipt, it records a
content-free failure. The worker has no room API credentials.

The worker reads `THOUGHT_KHORAL_BRIEF_AGENT_ID`,
`THOUGHT_KHORAL_BRIEF_AGENT_SUMMARY_TARGET_ID`, its dedicated
`THOUGHT_KHORAL_BRIEF_AGENT_INBOUND_SECRET`, and
`THOUGHT_KHORAL_BRIEF_AGENT_STATE_DIR`. Build its image from the gateway
repository root with `containers/brief-agent.Containerfile` and Podman's
`--format docker` to retain the embedded health check. Mount private
persistent state owned by UID 10026 and keep the worker on the mediator's
loopback network namespace. The authenticated `/healthz` route reports
readiness once the worker holds the state directory lock.

The Reference Agent serves the v2 `summarize-context` skill through A2A on
`127.0.0.1:9090/room-v2/jsonrpc` when its deployment sets
`THOUGHT_KHORAL_REFERENCE_AGENT_ROOM_SKILLS_STATE_DIR` to an absolute private
directory. The v2 executor reads the single authorized `publish-brief` event,
returns a bounded text summary with that event's citation, and saves one
terminal receipt per durable task ID. The adapter checks the A2A task ID,
execution input digest, and receipt binding. The dispatcher also checks
the summary text and citation against the authorized packet on recovery.
The same Reference Agent inbound bearer protects the v2 A2A endpoint,
`/internal/v1/reference-agent/receipt`, and
`/internal/v1/reference-agent/healthz`. The retained Agent Card and JSON-RPC
route continue to serve the v1 skills.

On the agent gateway, set `THOUGHT_KHORAL_ROOM_SKILLS_ENABLED=true` and
provide `THOUGHT_KHORAL_BRIEF_AGENT_ID`,
`THOUGHT_KHORAL_BRIEF_AGENT_INBOUND_SECRET`,
`THOUGHT_KHORAL_BRIEF_DISPATCH_STATE_DIR`, and
`THOUGHT_KHORAL_REFERENCE_DISPATCH_STATE_DIR`. The two dispatcher directories
are absolute, private, and owned by the gateway UID. The gateway checks
both ready responses for their configured worker IDs before polling. The
Brief Agent's `THOUGHT_KHORAL_BRIEF_AGENT_SUMMARY_TARGET_ID` must match the
Reference Agent's pinned ID `74686f75-6768-746b-686f-72616c000003`. Each
dispatcher keeps its own checkpoint lock and uses the gateway's existing
room workload credential. The workers use only their inbound credentials.

### Retained local reference integration

1. A human requests one of the registered agent's allowed skills through an
   additive room contract.
2. The room gateway authenticates and authorizes the human, persists the task
   request, and allocates a ThoughtKhoral task ID.
3. The agent gateway requests a context snapshot with the task ID, room ID,
   requester identity, agent identity, selected skill, and expiry.
4. The room gateway applies normal room-delivery visibility rules before
   assembling `RoomContextPacket`; targeted events invisible to the requester
   or agent are absent.
5. The packet contains ordered normalized events, active decisions, event and
   decision source identifiers, high-water sequence (`contextRevision`),
   generation time, expiry, and integrity binding. It is serialized as
   structured JSON in an A2A data part.
6. The agent gateway invokes the matching skill on the pinned local A2A agent
   and records a mapping between ThoughtKhoral and A2A task/context IDs.
7. The local worker validates streamed A2A status/artifact updates and submits
   a normalized update to the room gateway. Push callbacks are a later
   capability, not part of the local reference path. The room gateway
   persists it before delivery.
8. The UI renders only room-gateway events. It displays source citations by
   their persisted identifiers and presents external-handoff URLs only after a
   human click.

## Packet and task invariants

`RoomContextPacket` is an immutable input snapshot, not a grant of standing
access. Its binding covers `taskId`, `roomId`, requester, registered agent,
selected skill, context revision, issue time, and expiry. An agent result must
cite zero or more event/decision IDs present in that packet; a result cannot
claim citation to unseen or out-of-room sources.

The initial full-authorized-history packet is intentional. A later compact or
delta packet must preserve the same packet identity, authorization filtering,
revision semantics, and reconstructable provenance. It may not silently turn
an agent cache into the source of truth.

## A2A update mapping

The A2A task lifecycle is canonical across the agent boundary. The room
contract gets additive normalized events for task acceptance, meaningful
progress, external-input waiting, terminal success/failure, and result
artifacts. Progress is durable only for meaningful state changes and is
coalesced/rate-limited. Terminal events are never coalesced.

An external handoff may expose a plain-language instruction, HTTPS URL,
destination host, task ID, and expiry. It cannot carry credentials, form
responses, or opaque sensitive payloads. The agent owns the external UX and
signals a later task update after that UX completes.

## Zero-trust controls

- Use short-lived, audience-bound service credentials for every room-gateway ↔
  agent-gateway call; the local reference uses a distinct inbound bearer secret
  for A2A. Production requires mutual TLS and workload identity.
- Pin the local Agent Card URL, card identity, allowed skills, endpoint,
  transport/protocol version, and permitted handoff origins. Treat discovery
  as untrusted metadata, not admission.
- Verify signatures when cards are signed. Reject identity, endpoint,
  capability, or protocol-version drift until an explicit administrator action
  accepts it.
- Validate A2A schema and content size before parsing; bind every update to the
  expected A2A task, ThoughtKhoral task, agent, and context revision.
- Apply per-agent/task rate limits, update ordering/idempotency rules, timeouts,
  and terminal-state immutability.
- Do not dereference artifact URLs, callback URLs, or handoff URLs in the
  gateway. Validate them as data; only the user may open a rendered handoff.
- Keep secrets out of packets, event payloads, logs, progress messages, and
  artifacts. Record only safe identifiers and failure codes in audit logs.

## Deterministic reference-agent behavior

`summarize-context` produces a deterministic summary from the supplied packet
and an ordered list of source event IDs it used. `extract-action-items` uses
the existing explicit-line grammar (`- text`, optional `owner:` and `due:`
fields) against the invocation message and emits a structured result that
cites that message event. Neither skill calls a model, tools, shell commands,
the filesystem, a database, or external network resources.

## Verification

- Unit tests prove packet filtering, ordering, binding, expiry, and citation
  validation.
- A2A adapter tests use the official SDK against the deterministic local
  reference agent and cover Agent Card pinning, task creation, streaming
  status, artifacts, and terminal errors.
- Contract fixtures cover additive task invocation, progress, handoff, and
  result event shapes without breaking retained room-protocol consumers.
- Integration tests reject forged, duplicate, stale, expired, oversized,
  out-of-order, wrong-agent, wrong-task, wrong-revision, and rate-excessive
  updates before persistence.
- End-to-end tests invoke both skills from a human room client, observe durable
  progress and source-cited results, and prove hidden targeted messages are
  absent from the reference agent packet.
