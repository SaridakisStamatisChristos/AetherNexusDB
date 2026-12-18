# Buffer contract
Coarse mutex serializes access and backend operations. Pinned frames cannot be evicted. Dirty frames call the backend barrier before store. The backend must enforce durability; the test backend is in-memory only. Allocator is volatile and standalone: callers must not release a live or cached page. Durable allocation and integration with heap remain open. Capacity bounds frame count, not transient copies or caller memory. No implicit flush on drop.

## Replacement policy and measurement (gate B4)
Policy is exact least-recently-used over unpinned frames, where use means a pin. Victim choice is
O(log n): an ordered index of unpinned frames keyed by last-use tick replaces the earlier scan of
every frame. `Pool::measure` returns hits, misses, evictions, resident pages, pinned pages and
resident payload bytes under one lock. `resident_bytes` is the sum of page payload lengths; it
excludes map overhead and allocator slack and is not process RSS. Resident payload is at most
`capacity * MAX_PAYLOAD`. LRU is a stack algorithm (a larger cache never hits less on the same
trace) and is defeated by a cyclic scan one page larger than the cache, which never hits; both
are asserted in `tests/buffer_measure.rs`. The pool is still one global mutex (gate B5).

