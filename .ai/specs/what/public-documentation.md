# Agent gateway documentation requirements

## Status and authority

Approved documentation scope, refreshed by the maintainer's 2026-11-20 request
to update documentation specifications before derived pages at workspace and
individual-project level. This supersedes stale scaffold/MVP-only documentation
criteria, without changing approved runtime requirements or acceptance gates.

Read the [local specification index](../README.md), [component requirements](codex-mediation.md)
and [implementation design](../how/codex-mediation.md) first. Root
[documentation requirements](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/what/open-source-documentation.md)
and [current workspace authority](https://github.com/thoughtkhoral/thought-khoral/blob/main/.ai/specs/how/workspace-state.md)
apply. Documentation cannot approve implementation, publication or activation.

## Maintained documentation set

| Page | Required role |
| --- | --- |
| [Repository README](../../../README.md) | Purpose, maturity, prerequisites, valid commands, compatibility and source links. |
| [Project documentation index](../../../docs/README.md) | Local documentation entrypoint mapping maintained pages to their governing specs and checkout applicability. |
| [Deterministic reference verification](../../../docs/verification/a2a-foundation.md) | Existing local A2A reference-agent proof. |
| [Codex mediation verification](../../../docs/verification/codex-mediation.md) | Opt-in mediation and compatible pinned profile boundary. |

## Acceptance criteria

- Describe the Pi dispatcher on its local candidate, including workload
  authentication, worker receipt recovery and its separate text-turn
  protocol. Keep its fixture evidence distinct from the deterministic
  reference agent and Codex mediation.
- Update applicable documentation specs and accepted evidence first, then
  maintain these authored Markdown pages. CI validates; it does not generate
  prose or rewrite specifications.
- Map each maintained page to its governing local What/How, and link from the
  repository README to this documentation specification and the project index.
- Identify canonical runtime versus prepared-branch applicability. Documentation
  HEADs, published artifacts and frozen runtime acceptance inputs are distinct;
  do not repin a tested source because a prose-only followup advanced HEAD.
- Describe both the runnable deterministic local reference path and the implemented opt-in Codex mediation; do not describe all model participation as deferred.
- Keep deterministic reference-agent skills/tools separate from the independently operated provider-facing worker.
- Explain reviewed registration, authenticated transport, task context/citations and recipient/egress boundaries without direct room database access.
- Keep arbitrary remote admission, MCP, broader endpoint registration and production identity/trust controls explicitly deferred.
- Preserve historical evidence and existing anchors. Attribute results to exact
  source/image/contract inputs and distinguish implemented, verified, published,
  enabled and production-ready states.
- Keep private configuration, provider keys, human tokens, native sessions and
  room contents outside docs and fixtures. Preserve licenses and legal notices.
- Direct contributions through the issue/specification workflow and private
  security-reporting policy. Validate links, source references and whitespace;
  run any additional checks required by this project's agent instructions.

## Verification boundary

Documentation checks establish discoverability and consistency, not runtime,
network, browser or provider acceptance. Fresh verification must name what was
actually run; retained results keep their original source identity. Current
state comes from approved component/root evidence, not the age of this file.
