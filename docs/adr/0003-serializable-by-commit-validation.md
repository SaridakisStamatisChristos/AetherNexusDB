# ADR 0003: Serializable isolation by commit-time validation, not by locks

Status: accepted (2026-12-18). Covers gates D4 and E3.

## Context
The handoff requires serializable mode that prevents write skew and predicate anomalies "using
a validated mechanism (initially conservative locking or validation)", and asks for lock order,
cancellation and transaction state transitions to be defined. Gate D4 is titled "conservative
serializable locking"; gate E3 is "serializable validation or locking integration". The engines
(`transaction::Database`, `mvcc::Mvcc`, `paged_txn::PagedDatabase`) have no lock manager. They
validate at commit.

## Decision
A transaction reads one snapshot taken at `begin` and buffers its writes. Commit, under one
short critical section, accepts it only if the commit epoch is unchanged since `begin`, that is,
no other write transaction committed in between. Otherwise it fails with `Conflict` and applied
nothing; the caller retries on a new snapshot.

- Committed writers form one total order and each saw every earlier one, so the history is
  serial. Write skew, phantoms (insert into, delete from, or update into or out of a scanned
  range) and any read-write dependency are refused because they all require a concurrent
  committer.
- A transaction that wrote nothing is never refused: it saw one committed state, which is a
  valid point in the serial order.
- The epoch of `PagedDatabase` is the WAL sequence number of the last committed batch, so it is
  durable and survives restarts; the transaction's rows are one `PagedStore::commit` batch.

This is a deliberate deviation from the title of D4: no lock is taken on rows, ranges or tables.
The handoff text permits validation as the initial mechanism; this ADR records that it was
chosen, and why it satisfies D4's acceptance ("test deadlocks and predicate conflicts") without
locks (below).

## Lock order, deadlock freedom, cancellation
- Each engine guards its state with plain mutexes held only inside a single method call, never
  across a return to the caller and never while calling caller code.
- `Database` and `Mvcc` have one mutex each, so there is no second lock to wait for.
- `PagedDatabase` has a fixed order: `state` mutex, then the `PagedStore` mutex, then the buffer
  pool mutex. The store and pool never call back into the transaction layer, so the order cannot
  be reversed. A transaction that is open holds none of them.
- Hence a caller can hold any number of open transactions, in any order, and no transaction ever
  waits for another: there is no wait-for edge, so no deadlock. The price is that conflicts
  abort instead of waiting.
- Cancellation: a transaction is a plain value. Dropping it, rolling it back or panicking while
  holding it applies nothing and releases nothing because nothing was held. A panic inside a
  critical section would poison a mutex and make every later call return `Corrupt`; no critical
  section calls caller code, so only an internal bug can cause that.
- State transitions are enforced by ownership: `commit(self)` and `rollback(self)` consume the
  transaction, so use after the end is a compile error. Outcomes: `Committed(epoch)`,
  `Conflict` (nothing applied, retry), `Storage(error)` (nothing applied before the durable
  write; after a post-sync I/O error the store is failed and reopening recovers the batch),
  rolled back, or dropped.

## Consequences (measured or stated, nothing assumed)
- Any two overlapping write transactions conflict even if they touch disjoint rows. This is
  pinned by `disjoint_writers_are_refused_by_design`; refining it must change that test and this
  ADR. Under contention the system always makes progress (one writer of each overlapping group
  commits) but an individual writer can be starved; the retry loops in the tests are unbounded.
- Throughput under write contention has NOT been measured and no performance claim is made.
- `begin` copies every row (O(rows) time and memory) in all three engines. Bounded snapshot
  memory is future work (tracked under the MVCC gates).
- `PagedDatabase` reissues the id of the newest deleted row after a restart (ids restart after
  the largest live id); within one process ids are never reused.
- No fine-grained locking, so no lock escalation, lock timeouts or deadlock detector exist or
  are needed. If a later gate adds row or range locks, this ADR is superseded and the deadlock
  tests must be rewritten against the real lock graph.

## What would change this decision
Measured abort rates that make real workloads unusable. The next step would be per-range
validation (record read sets and compare against committed write sets) before any lock manager.

## Evidence
`crates/storage/tests/serializable.rs` (every behaviour runs on all three engines),
`crates/storage/tests/paged_txn.rs` (durability and process kill). Planted-bug results are in
`evidence/2026-12-18-gates-e3-b4-d4.json`.
