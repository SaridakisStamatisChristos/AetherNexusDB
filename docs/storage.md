# Interim storage contract
One record per 4096-byte page, maximum record length 4071 bytes. Stable monotonic IDs, tombstones, no reuse. Exclusive file ownership required; no locking across processes. Updates are in-place and may tear on crash. Reopen validates every page; corruption is rejected, not repaired. WAL and packing are later campaigns.
