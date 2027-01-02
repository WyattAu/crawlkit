
## 2026-12-17 — eval-kit (ADR-0038 lane B edge, analyzer gate)

`eval-kit` 0.1.0: estate crate, published from WyattAu/eval-kit,
reviewed at source this repo pins (the edge is the verdict fold + gate
predicates in crawlkit-engine/src/eval_edge.rs). Exempted until
crates.io-audits imports are configurable here; prune then.

## 2027-01-02 — estate-data-kit 0.2.0 (crawlkit pages batch, SIG-2/3/7)

`estate-data-kit` 0.2.0 + `estate-data-derive` 0.2.0 (estate crates published
from WyattAu/estate-data-kit) and their transitive crates (`atomic-write-kit`
0.1.1, the `jiff` 1.2.0 tree, `portable-atomic-util` 0.2.8) are exempted at
the versions pinned in Cargo.lock for the crawlkit pages batch manifest
(`run_signal::write_pages_batch`). Prune when crates.io-audits imports cover
them.
