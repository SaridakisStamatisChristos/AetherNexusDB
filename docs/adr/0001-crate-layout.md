# ADR 0001: Crates are created when a campaign needs them

Status: accepted (2026-12-18)

The handoff lists crates for types, storage, buffer, index, transaction, WAL, catalog, SQL,
optimizer, execution, columnar, adaptive, vector, graph, document, runtime, server,
replication and testkit, and also says to create crates only when their campaign needs them.

Decision: campaigns A-F live in one crate, `nexus-storage`, as modules (`buffer`, `heap`,
`index`, `packed`, `transaction`, `mvcc`, `wal`, `durable`, `paged`, `generation`,
`recovered`, `platform`). A module moves to its own crate when a second crate must depend on
it without depending on the rest of storage, or when a boundary is needed to stop a cycle.
SQL (`nexus-sql`) and the ledger tool (`nexus-ledger`) are separate crates because they have
separate dependents and no storage dependency today.

Consequences: no cyclic crate dependencies are possible yet; module privacy is the only
boundary inside storage, so splitting later may require widening some visibility.
