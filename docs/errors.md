# Storage error contract (`nexus_storage::Error`)

Three variants, each with one meaning. Tests: `crates/storage/tests/error_contract.rs`.

| Variant | Meaning | Caller should |
|---|---|---|
| `Bounds` | The request is outside a documented limit: payload or batch size, key length, page slot, generation 0, sequence exhaustion, a path containing NUL. Detected before anything is written. | Fix the request. The store is unchanged and stays usable. |
| `Corrupt` | Stored bytes or an internal invariant failed validation: bad magic, checksum or field, malformed record or batch, damaged page not covered by the WAL, duplicate record id, WAL-before-data violation, poisoned lock, or a store already marked failed. | Stop trusting this store instance. Reopen to run recovery; if open also reports `Corrupt`, the files need operator attention. Never retry blindly. |
| `Io` | The operating system refused an operation. The `std::io::Error` is passed through unchanged, kind included. | Treat the outcome of the interrupted call as unknown. |

## Failure after the WAL sync
A durable store (`paged`, `durable`, `generation`) that fails after a commit's WAL frame is
synced, or partway through a checkpoint, marks itself failed: every later call returns
`Corrupt` until the store is reopened. Reopening replays the WAL, so the acknowledged commit
is kept. A failure before the WAL sync leaves state unchanged.

## Stability
Variant meanings do not change. A finer-grained error type, if needed, will be added as a new
type with a documented mapping onto these three, not by redefining them.
