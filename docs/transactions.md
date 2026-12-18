# Transaction reference engine
In-memory snapshot copies, read-your-writes, globally validated write commits, atomic base/index publication under a mutex. Read-only transactions observe their begin snapshot. Global epoch validation is conservative serializable optimistic concurrency control; disjoint writers may conflict. Aborted allocations leave ID gaps. No disk durability, persistent heap integration, fine-grained locks or bounded snapshot memory yet. This is a reference implementation for subsequent MVCC and WAL integration.

## Durable engine and decision record
`paged_txn::PagedDatabase` applies the same validation over `PagedStore`: the epoch is the WAL
sequence, a write transaction is one atomic durable batch, and the key index changes only after
the batch is durable. See ADR 0003 for lock order, cancellation, state transitions and the
decision to validate instead of lock.

