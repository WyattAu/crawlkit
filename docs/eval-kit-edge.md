# The eval-kit edge (Round 47, item 2) — design note, to verify

> Status: DRAFT design-to-verify. The implementer reads the two seam
> files listed below before coding; this note is the pointer, not the
> proof.

## What lands

Crawlkit analyzer gates consume `eval-kit` (crates.io 0.1.0): analyzer
results fold into `Verdict`s via `eval_kit::verdict::{summarize,
all_passed, failed_case_ids}`, and the engine's gate call returns the
same predicates clawdius's promote path uses. Reference
implementation: clawdius `feat/load-gate`
`crates/clawdius-core/src/evolution/eval_kit_bridge.rs`.

## The seam, located 2026-12-17

- `crates/crawlkit-plugin-sdk` — where analyzers register; the SDK
  gains the verdict-folding types (or the engine does, keeping the SDK
  dependency-free).
- `crates/crawlkit-engine` — where registered analyzers gate a run;
  this is the call site that converts analyzer outcomes into
  `eval_kit::verdict::Verdict` sets and applies `all_passed` /
  `failed_case_ids`.

## Rules carried from the ratified canon

- ADR-0040: crawlkit is the named consumer; no new kit is created for
  this edge.
- ADR-0041: dependency lands as `eval-kit = "0.1"`, caret; breaking
  changes are MINOR bumps.
- Supply chain: estate crate, exemption + TRIAGE.md note per the
  bootstrap pattern (see llm-kit/eval-kit/model-router TRIAGE files).
- Determinism: verdicts replay byte-identically; failed case ids are
  the fix line in gate failures.

## First implementation step

One gate call site, one test: an analyzer that fails maps to
`Verdict.passed == false` with its id in `failed_case_ids`. Fuzz or
golden fixture optional at this tier; the predicate tests are the
gate.
