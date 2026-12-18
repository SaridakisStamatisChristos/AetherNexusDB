# Gate ledger

Generated from `LEDGER.yaml` by `cargo run -p nexus-ledger`. Do not edit by hand.

| State | Gates |
|---|---|
| NOT_STARTED | 66 |
| IN_PROGRESS | 9 |
| IMPLEMENTED | 25 |
| BLOCKED | 0 |
| VERIFIED | 0 |
| **Total** | 100 |

VERIFIED needs tests and evidence with no open gaps. IMPLEMENTED means code and tests exist but qualification is pending.

## By campaign

| Campaign | NOT_STARTED | IN_PROGRESS | IMPLEMENTED | BLOCKED | VERIFIED |
|---|---|---|---|---|---|
| A | 0 | 1 | 4 | 0 | 0 |
| B | 0 | 2 | 3 | 0 | 0 |
| C | 0 | 0 | 5 | 0 | 0 |
| D | 0 | 4 | 1 | 0 | 0 |
| E | 1 | 1 | 3 | 0 | 0 |
| F | 0 | 1 | 4 | 0 | 0 |
| G | 0 | 0 | 5 | 0 | 0 |
| H | 5 | 0 | 0 | 0 | 0 |
| I | 5 | 0 | 0 | 0 | 0 |
| J | 5 | 0 | 0 | 0 | 0 |
| K | 5 | 0 | 0 | 0 | 0 |
| L | 5 | 0 | 0 | 0 | 0 |
| M | 5 | 0 | 0 | 0 | 0 |
| N | 5 | 0 | 0 | 0 | 0 |
| O | 5 | 0 | 0 | 0 | 0 |
| P | 5 | 0 | 0 | 0 | 0 |
| Q | 5 | 0 | 0 | 0 | 0 |
| R | 5 | 0 | 0 | 0 | 0 |
| S | 5 | 0 | 0 | 0 | 0 |
| T | 5 | 0 | 0 | 0 | 0 |

## Gates

| Gate | State | Title | Tests | Open gaps |
|---|---|---|---|---|
| A1 | IMPLEMENTED | Workspace, typed IDs and error contracts | 5 | Awaiting a green CI run on Linux, macOS and Windows for the qualifying commit, recorded as evidence |
| A2 | IMPLEMENTED | Versioned page codec | 7 | Awaiting a green CI run on Linux, macOS and Windows for the qualifying commit, recorded as evidence |
| A3 | IN_PROGRESS | File I/O abstraction | 1 | No I/O abstraction: PageFile uses std::fs::File directly; No test injects short reads or short writes |
| A4 | IMPLEMENTED | Heap records and stable IDs | 1 | Heap is one record per page and is not used by the paged engine, which has its own record layout |
| A5 | IMPLEMENTED | Storage integrity scanner | 3 | No standalone scanner that checks WAL, pages, index and manifest together and reports every fault; open stops at the first |
| B1 | IMPLEMENTED | Page allocator and free list | 1 | Allocator is in memory only and not used by the paged engine (it keeps its own free set) |
| B2 | IMPLEMENTED | Pinned page guards | 1 | Guards copy page bytes on read; no borrowed access; Pinning at full capacity fails instead of waiting |
| B3 | IMPLEMENTED | Dirty tracking and eviction | 3 | Awaiting a green CI run on Linux, macOS and Windows for the qualifying commit, recorded as evidence |
| B4 | IN_PROGRESS | Bounded cache and replacement policy | 1 | Hit and miss counters exist but no hit-rate or memory measurement is recorded; Victim selection scans every frame (O(capacity)) |
| B5 | IN_PROGRESS | Concurrent buffer stress | 1 | Stress uses one page; no concurrent eviction across many pages; No assertion that pins are not leaked; Single global mutex |
| C1 | IMPLEMENTED | Packed B+ tree | 2 | On-disk packed tree is bulk-built and immutable; splits and merges exist only in the in-memory tree |
| C2 | IMPLEMENTED | Hash and radix indexes | 1 | Hash and radix are compared with each other, not with an independent oracle; In memory only |
| C3 | IMPLEMENTED | Bitmap indexes | 1 | Set algebra checked on fixed modular patterns, not randomized inputs |
| C4 | IMPLEMENTED | Index cursor and range semantics | 2 | Only half-open [lo, hi) ranges; no inclusive or unbounded variants |
| C5 | IMPLEMENTED | Transactional index hooks and integrity checker | 2 | Index hooks are not wired into the paged engine |
| D1 | IN_PROGRESS | Transaction state machine and undo staging | 1 | No explicit state machine or undo staging; misuse is prevented only by commit/rollback consuming the value; No invalid-transition tests |
| D2 | IMPLEMENTED | Atomic multi-record write sets | 3 | Transactional API (transaction::Database) is in memory; the durable path takes pre-built batches |
| D3 | IN_PROGRESS | Catalog and constraints | 2 | Catalog and constraints live in the SQL crate in memory; not durable and not part of storage transactions |
| D4 | IN_PROGRESS | Conservative serializable locking | 1 | Uses global commit-epoch validation instead of locking; this deviation needs an ADR; No lock order, deadlock or cancellation tests (no locks exist) |
| D5 | IN_PROGRESS | Transaction API and history checker | 1 | No history checker that validates schedules against a serial order |
| E1 | IMPLEMENTED | Version chains and timestamps | 3 | Version chains are held in memory, not on pages |
| E2 | IMPLEMENTED | Write conflict detection | 2 | Conflicts are global (any concurrent commit aborts), not per key; No dedicated lost-update test |
| E3 | IN_PROGRESS | Serializable validation or locking integration | 1 | No explicit write-skew test; Validation and locking are not integrated with the paged engine |
| E4 | IMPLEMENTED | Epoch/version garbage collection | 3 | Awaiting a green CI run on Linux, macOS and Windows for the qualifying commit, recorded as evidence |
| E5 | NOT_STARTED | Concurrent histories and model checking | 0 | Only a retry stress test exists; no concurrent-history generator, reference semantics or model checker |
| F1 | IMPLEMENTED | Framed WAL codec and LSNs | 3 | A complete final frame with a bad checksum is reported rather than truncated; behaviour under real torn sector writes is unqualified |
| F2 | IMPLEMENTED | Commit protocol and flush barriers | 2 | Process kill is not power loss; fsync per commit; no group commit |
| F3 | IMPLEMENTED | Redo/undo or committed-only replay | 3 | Awaiting a green CI run on Linux, macOS and Windows for the qualifying commit, recorded as evidence |
| F4 | IMPLEMENTED | Checkpoint and manifest publication | 4 | Awaiting a green CI run on Linux, macOS and Windows for the qualifying commit, recorded as evidence |
| F5 | IN_PROGRESS | Crash injection across all persistence boundaries | 3 | Kills happen at named stages, not at every write and fsync; No power-loss or fault-injecting filesystem runs (see docs/f-qualification.md) |
| G1 | IMPLEMENTED | Lexer/parser and AST | 4 | Fuzzing is deterministic random input, not coverage-guided |
| G2 | IMPLEMENTED | Binder, types and catalog resolution | 2 | - |
| G3 | IMPLEMENTED | DDL/DML and constraints | 3 | Tables are in memory; not stored on the paged engine |
| G4 | IMPLEMENTED | Relational algebra and null semantics | 3 | - |
| G5 | IMPLEMENTED | Prepared statements and parameter binding | 1 | - |
| H1 | NOT_STARTED | Statistics and histograms | 0 | - |
| H2 | NOT_STARTED | Logical rewrites | 0 | - |
| H3 | NOT_STARTED | Join ordering and physical plan enumeration | 0 | - |
| H4 | NOT_STARTED | Cost calibration and explain | 0 | - |
| H5 | NOT_STARTED | Safe runtime reoptimization | 0 | - |
| I1 | NOT_STARTED | Batch format and scalar reference executor | 0 | - |
| I2 | NOT_STARTED | Vectorized filters/projections | 0 | - |
| I3 | NOT_STARTED | Hash/merge joins | 0 | - |
| I4 | NOT_STARTED | Aggregation, sorting and spilling | 0 | - |
| I5 | NOT_STARTED | SIMD dispatch with portable fallback | 0 | - |
| J1 | NOT_STARTED | Immutable segment codec and metadata | 0 | - |
| J2 | NOT_STARTED | Dictionary/RLE/delta/bitpack codecs | 0 | - |
| J3 | NOT_STARTED | Zone maps and predicate pushdown | 0 | - |
| J4 | NOT_STARTED | Columnar scans and transactional delta overlay | 0 | - |
| J5 | NOT_STARTED | Compaction and segment reclamation | 0 | - |
| K1 | NOT_STARTED | Workload telemetry and calibrated cost model | 0 | - |
| K2 | NOT_STARTED | Representation adapters including LSM | 0 | - |
| K3 | NOT_STARTED | Migration snapshot and delta capture | 0 | - |
| K4 | NOT_STARTED | Atomic cutover, recovery and reclamation | 0 | - |
| K5 | NOT_STARTED | Hysteresis and budgets | 0 | - |
| L1 | NOT_STARTED | Typed vectors and distance kernels | 0 | - |
| L2 | NOT_STARTED | Exact kNN | 0 | - |
| L3 | NOT_STARTED | HNSW construction/search | 0 | - |
| L4 | NOT_STARTED | Transactional vector updates/deletes | 0 | - |
| L5 | NOT_STARTED | Persistence, rebuild and recall qualification | 0 | - |
| M1 | NOT_STARTED | Vertex/edge schema and adjacency indexes | 0 | - |
| M2 | NOT_STARTED | Traversal and path operators | 0 | - |
| M3 | NOT_STARTED | Recursive query integration | 0 | - |
| M4 | NOT_STARTED | Transactional edge/vertex changes | 0 | - |
| M5 | NOT_STARTED | Graph benchmarks and adversarial high-degree workloads | 0 | - |
| N1 | NOT_STARTED | Canonical document encoding and path semantics | 0 | - |
| N2 | NOT_STARTED | Document query and update operators | 0 | - |
| N3 | NOT_STARTED | Secondary path indexes | 0 | - |
| N4 | NOT_STARTED | KV API, range scans and conditional writes | 0 | - |
| N5 | NOT_STARTED | Cross-model atomic transactions | 0 | - |
| O1 | NOT_STARTED | Bounded worker pool and cancellation | 0 | - |
| O2 | NOT_STARTED | Parallel scans and partitioning | 0 | - |
| O3 | NOT_STARTED | Parallel joins and aggregates | 0 | - |
| O4 | NOT_STARTED | Backpressure and spill coordination | 0 | - |
| O5 | NOT_STARTED | Scaling benchmarks and race/deadlock stress | 0 | - |
| P1 | NOT_STARTED | Global and per-query accounting | 0 | - |
| P2 | NOT_STARTED | Arena/slab allocation | 0 | - |
| P3 | NOT_STARTED | Adaptive cache allocation | 0 | - |
| P4 | NOT_STARTED | Prefetch and admission policies | 0 | - |
| P5 | NOT_STARTED | Pressure and OOM handling | 0 | - |
| Q1 | NOT_STARTED | Embedded public API and compatibility tests | 0 | - |
| Q2 | NOT_STARTED | CLI and import/export | 0 | - |
| Q3 | NOT_STARTED | Optional network protocol and bounded framing | 0 | - |
| Q4 | NOT_STARTED | Authentication/TLS and authorization for network mode | 0 | - |
| Q5 | NOT_STARTED | Packaging and cross-platform integration | 0 | - |
| R1 | NOT_STARTED | Specify failure model and replicated log | 0 | - |
| R2 | NOT_STARTED | Consensus and durable quorum commits | 0 | - |
| R3 | NOT_STARTED | Snapshot transfer and catch-up | 0 | - |
| R4 | NOT_STARTED | Shard routing and cross-shard transaction protocol | 0 | - |
| R5 | NOT_STARTED | Distributed fault qualification | 0 | - |
| S1 | NOT_STARTED | Formalize page, transaction and recovery invariants | 0 | - |
| S2 | NOT_STARTED | Differential and property test expansion | 0 | - |
| S3 | NOT_STARTED | Fuzz parsers, codecs and network boundaries | 0 | - |
| S4 | NOT_STARTED | Adversarial concurrency and crash campaigns | 0 | - |
| S5 | NOT_STARTED | Evidence audit and confidence propagation | 0 | - |
| T1 | NOT_STARTED | Reproducible benchmark harness and pinned baselines | 0 | - |
| T2 | NOT_STARTED | OLTP and analytical comparisons | 0 | - |
| T3 | NOT_STARTED | Graph/vector and adaptive workload comparisons | 0 | - |
| T4 | NOT_STARTED | Cross-platform release qualification, upgrade and recovery tests | 0 | - |
| T5 | NOT_STARTED | Release candidate audit, documentation and approval handoff | 0 | - |
