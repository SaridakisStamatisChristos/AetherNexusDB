# Page-backed durable store (`paged`)

Integrates the WAL, page codec and buffer pool into one durable path. Committed rows live on
checksummed pages read and written through the bounded pool; the WAL is the only durability
point.

## Layout
`MANIFEST` (magic, authoritative WAL number, base sequence, CRC; replaced by synced temp file +
rename + directory sync), `pages` (one record per 4 KiB page, slot = page number), `wal-<n>`
(the authoritative log), `owner.oslock` (OS file lock, single owner).

## Invariants
1. WAL-before-data: `before_flush` rejects any dirty page whose LSN exceeds the synced LSN.
2. Each WAL entry is `(slot, full payload)`; redo overwrites the slot, so replay is idempotent and
   repairs pages torn after the last checkpoint.
3. Checkpoint order: flush pool, fsync pages, create empty next WAL, publish manifest, delete old
   WAL. A crash at any stage recovers the last acknowledged state (tested by process kill at
   each stage).
4. After redo, every page must decode. A damaged page with no covering WAL entry is reported as
   corruption; acknowledged rows are never dropped silently.
5. A complete WAL frame with a bad checksum is reported (inherited WAL rule). A partial final
   frame is an unacknowledged commit and is truncated.

## Known limits (not hidden)
- The record-id -> slot map and free set are in memory (O(live records)) and rebuilt by a full
  page scan at open. Next step: persist them in the packed B+ tree.
- One record per page; values up to 4,055 - key bytes. No overflow pages yet.
- Latest committed version only. MVCC history (`recovered`) is not yet on pages.
- Serializable transactions over this store live in `paged_txn` (ADR 0003): snapshot copy at
  `begin` (O(rows)), commit-time validation against the WAL sequence, key index in memory.
- Pool measurement: `pool_stats` (hits, misses, resident pages) and `pool_measure` (adds
  evictions, pinned pages, resident payload bytes, hit rate).
- Single global mutex; no concurrent writers.
- Process-kill tests are not power-loss tests. Directory sync is real on Unix and Windows (see
  `platform-durability.md`); other platforms return `Unsupported` instead of skipping it.
- The ownership lock (`owner.oslock`) is an OS file lock. A process that forks while the store
  is open gives the child a duplicate descriptor until it execs, so a reopen in that window
  fails closed with `WouldBlock`. Tests that spawn children therefore run serially with the
  tests that reopen stores.
- CI pins Rust 1.89.0; this change was built and tested only with 1.97.0 on Linux.
