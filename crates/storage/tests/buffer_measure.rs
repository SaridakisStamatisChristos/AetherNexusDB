//! Gate B4: bounded cache, replacement policy, measured hit rate and memory.
//!
//! The pool must behave exactly like a plain least-recently-used cache. A deliberately naive
//! reference model (linear scans, no cleverness) is run in lockstep with the real pool on random
//! operation traces and every observable is compared after every step. Hit rates for workloads
//! with a known answer are asserted exactly; they are measurements, not estimates.

use nexus_storage::buffer::{Backend, Guard, Pool};
use nexus_storage::heap::RecordId;
use nexus_storage::paged::{Mutation, Options, PagedStore};
use nexus_storage::transaction::Record;
use nexus_storage::{Error, PageId, Result, MAX_PAYLOAD};
use std::collections::HashMap;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn id(slot: u64) -> PageId {
    PageId {
        slot,
        generation: 1,
    }
}

/// Initial page length depends on the slot so byte accounting is not a constant multiple.
fn initial_len(slot: u64) -> usize {
    100 + (slot % 50) as usize
}

#[derive(Default)]
struct Mem {
    data: HashMap<PageId, Vec<u8>>,
    barrier: bool,
}
impl Backend for Mem {
    fn load(&mut self, p: PageId) -> Result<Vec<u8>> {
        Ok(self
            .data
            .get(&p)
            .cloned()
            .unwrap_or_else(|| vec![0; initial_len(p.slot)]))
    }
    fn before_flush(&mut self, _: u64) -> Result<()> {
        self.barrier = true;
        Ok(())
    }
    fn store(&mut self, p: PageId, data: &[u8]) -> Result<()> {
        if !self.barrier {
            return Err(Error::Corrupt);
        }
        self.barrier = false;
        self.data.insert(p, data.to_vec());
        Ok(())
    }
}

/// Reference LRU with pins. Everything is a linear scan on purpose.
struct Model {
    cap: usize,
    clock: u64,
    frames: Vec<(u64, usize, u64)>, // (slot, pins, last-use tick)
    hits: u64,
    misses: u64,
    evictions: u64,
}
impl Model {
    fn new(cap: usize) -> Self {
        Model {
            cap,
            clock: 0,
            frames: vec![],
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }
    fn pin(&mut self, slot: u64) -> bool {
        self.clock += 1;
        if let Some(f) = self.frames.iter_mut().find(|f| f.0 == slot) {
            f.1 += 1;
            f.2 = self.clock;
            self.hits += 1;
            return true;
        }
        self.misses += 1;
        if self.frames.len() == self.cap {
            let victim = self
                .frames
                .iter()
                .enumerate()
                .filter(|(_, f)| f.1 == 0)
                .min_by_key(|(_, f)| f.2)
                .map(|(i, _)| i);
            match victim {
                None => return false,
                Some(i) => {
                    self.frames.remove(i);
                    self.evictions += 1;
                }
            }
        }
        self.frames.push((slot, 1, self.clock));
        true
    }
    fn unpin(&mut self, slot: u64) {
        self.frames.iter_mut().find(|f| f.0 == slot).unwrap().1 -= 1;
    }
    fn bytes(&self) -> usize {
        self.frames.iter().map(|f| initial_len(f.0)).sum()
    }
    fn pinned(&self) -> usize {
        self.frames.iter().filter(|f| f.1 > 0).count()
    }
}

#[test]
fn pool_matches_reference_lru_on_random_traces() {
    const UNIVERSE: u64 = 14;
    for seed in 1..=150u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let cap = 1 + rng.below(6) as usize;
        let pool = Pool::new(Mem::default(), cap).unwrap();
        let mut model = Model::new(cap);
        let mut held: Vec<(u64, Guard<Mem>)> = vec![];
        let mut truth: HashMap<u64, u8> = HashMap::new();
        let mut stamp = 0u8;
        for step in 0..400 {
            match rng.below(10) {
                0..=5 => {
                    let slot = rng.below(UNIVERSE);
                    let ok = model.pin(slot);
                    match pool.pin(id(slot)) {
                        Ok(g) => {
                            assert!(ok, "seed {seed} step {step}: pool pinned, model says full");
                            let want = truth.get(&slot).copied().unwrap_or(0);
                            assert_eq!(
                                g.read().unwrap()[0],
                                want,
                                "seed {seed} step {step}: lost or stale page contents"
                            );
                            held.push((slot, g));
                        }
                        Err(Error::Bounds) => {
                            assert!(!ok, "seed {seed} step {step}: pool refused, model pinned")
                        }
                        Err(e) => panic!("{e:?}"),
                    }
                }
                6..=8 => {
                    if !held.is_empty() {
                        let i = rng.below(held.len() as u64) as usize;
                        let (slot, g) = held.swap_remove(i);
                        drop(g);
                        model.unpin(slot);
                    }
                }
                _ => {
                    if !held.is_empty() {
                        let i = rng.below(held.len() as u64) as usize;
                        stamp = stamp.wrapping_add(1);
                        let slot = held[i].0;
                        held[i].1.modify(stamp as u64, |v| v[0] = stamp).unwrap();
                        truth.insert(slot, stamp);
                    }
                }
            }
            let m = pool.measure().unwrap();
            assert_eq!(
                (m.hits, m.misses, m.evictions),
                (model.hits, model.misses, model.evictions),
                "seed {seed} step {step}: counters diverged"
            );
            assert_eq!(
                m.resident_pages,
                model.frames.len(),
                "seed {seed} step {step}"
            );
            assert_eq!(m.pinned_pages, model.pinned(), "seed {seed} step {step}");
            assert_eq!(m.resident_bytes, model.bytes(), "seed {seed} step {step}");
            assert!(m.resident_pages <= cap);
            for slot in 0..UNIVERSE {
                let resident = model.frames.iter().any(|f| f.0 == slot);
                assert_eq!(
                    pool.is_resident(id(slot)).unwrap(),
                    resident,
                    "seed {seed} step {step} slot {slot}"
                );
            }
        }
        drop(held);
        pool.flush().unwrap();
    }
}

#[test]
fn working_set_that_fits_hits_every_time_after_the_first_pass() {
    for cap in [1usize, 2, 8, 64] {
        let pool = Pool::new(Mem::default(), cap).unwrap();
        let rounds = 10u64;
        for _ in 0..rounds {
            for s in 0..cap as u64 {
                drop(pool.pin(id(s)).unwrap());
            }
        }
        let m = pool.measure().unwrap();
        assert_eq!(m.misses, cap as u64);
        assert_eq!(m.hits, cap as u64 * (rounds - 1));
        assert_eq!(m.evictions, 0);
        assert_eq!(m.hit_rate().unwrap(), (rounds - 1) as f64 / rounds as f64);
    }
}

/// Least-recently-used evicts exactly the page that is about to be needed when a loop is one page
/// larger than the cache, so every access misses. This pins down the policy and records its known
/// weakness instead of hiding it.
#[test]
fn cyclic_scan_one_page_larger_than_cache_never_hits() {
    for cap in [1usize, 3, 16] {
        let pool = Pool::new(Mem::default(), cap).unwrap();
        let w = cap as u64 + 1;
        let rounds = 7u64;
        for _ in 0..rounds {
            for s in 0..w {
                drop(pool.pin(id(s)).unwrap());
            }
        }
        let m = pool.measure().unwrap();
        assert_eq!(m.hits, 0);
        assert_eq!(m.misses, w * rounds);
        assert_eq!(m.evictions, w * rounds - cap as u64);
        assert_eq!(m.hit_rate().unwrap(), 0.0);
    }
}

fn skewed_trace(seed: u64, len: usize, pages: u64) -> Vec<u64> {
    let mut r = Rng(seed | 1);
    (0..len)
        .map(|_| r.below(pages).min(r.below(pages)).min(r.below(pages)))
        .collect()
}

fn run_trace(trace: &[u64], cap: usize) -> (u64, u64) {
    let pool = Pool::new(Mem::default(), cap).unwrap();
    for &s in trace {
        drop(pool.pin(id(s)).unwrap());
    }
    let m = pool.measure().unwrap();
    (m.hits, m.misses)
}

/// Least-recently-used is a stack algorithm: a larger cache never hits less on the same trace.
/// Both ends are also known exactly without the pool.
#[test]
fn hits_never_decrease_as_the_cache_grows_and_extremes_are_exact() {
    const PAGES: u64 = 256;
    let trace = skewed_trace(0xB4, 20_000, PAGES);
    let distinct = {
        let mut seen = std::collections::BTreeSet::new();
        trace.iter().for_each(|s| {
            seen.insert(*s);
        });
        seen.len() as u64
    };
    let mut last = 0u64;
    for cap in [1usize, 2, 4, 8, 16, 32, 64, 128, 256] {
        let (hits, misses) = run_trace(&trace, cap);
        assert_eq!(hits + misses, trace.len() as u64);
        assert!(hits >= last, "cap {cap}: hits fell from {last} to {hits}");
        last = hits;
    }
    let repeats = trace.windows(2).filter(|w| w[0] == w[1]).count() as u64;
    assert_eq!(
        run_trace(&trace, 1).0,
        repeats,
        "capacity 1 hits only immediate repeats"
    );
    let (hits, misses) = run_trace(&trace, PAGES as usize);
    assert_eq!(
        misses, distinct,
        "a cache holding everything misses once per distinct page"
    );
    assert_eq!(hits, trace.len() as u64 - distinct);
}

/// Resident payload is bounded by capacity x MAX_PAYLOAD at every step, even when every page is
/// grown to the maximum and far more pages than fit are touched.
#[test]
fn resident_memory_stays_within_capacity_times_max_payload() {
    for cap in [1usize, 4, 32] {
        let pool = Pool::new(Mem::default(), cap).unwrap();
        for s in 0..(cap as u64 * 10) {
            let g = pool.pin(id(s)).unwrap();
            g.modify(s + 1, |v| v.resize(MAX_PAYLOAD, 7)).unwrap();
            drop(g);
            let m = pool.measure().unwrap();
            assert!(m.resident_pages <= cap);
            assert!(m.resident_bytes <= cap * MAX_PAYLOAD, "cap {cap} step {s}");
        }
        let m = pool.measure().unwrap();
        assert_eq!(
            m.resident_bytes,
            cap * MAX_PAYLOAD,
            "steady state is exactly full"
        );
        assert_eq!(m.pinned_pages, 0);
        // Evicted dirty pages were written back at full size.
        assert_eq!(pool.pin(id(0)).unwrap().read().unwrap().len(), MAX_PAYLOAD);
        // A page cannot be grown past the payload limit, and the refusal changes nothing.
        let g = pool.pin(id(1)).unwrap();
        let before = pool.measure().unwrap().resident_bytes;
        assert!(matches!(
            g.modify(1, |v| v.resize(MAX_PAYLOAD + 1, 1)),
            Err(Error::Bounds)
        ));
        assert_eq!(pool.measure().unwrap().resident_bytes, before);
    }
}

#[test]
fn pins_are_never_evicted_and_a_full_pool_of_pins_refuses_cleanly() {
    let pool = Pool::new(Mem::default(), 3).unwrap();
    let a = pool.pin(id(0)).unwrap();
    let b = pool.pin(id(1)).unwrap();
    let c = pool.pin(id(2)).unwrap();
    assert!(matches!(pool.pin(id(3)), Err(Error::Bounds)));
    let m = pool.measure().unwrap();
    assert_eq!((m.resident_pages, m.pinned_pages, m.evictions), (3, 3, 0));
    drop(b);
    drop(pool.pin(id(3)).unwrap());
    assert!(pool.is_resident(id(0)).unwrap() && pool.is_resident(id(2)).unwrap());
    assert!(
        !pool.is_resident(id(1)).unwrap(),
        "the only unpinned page was the victim"
    );
    drop((a, c));
}

fn temp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("nexus-measure-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// Hit rate of the real page-backed store for a skewed read workload at several pool sizes.
/// Prints the table (run with --nocapture); asserts only what must hold for any trace.
#[test]
fn paged_store_hit_rate_by_pool_size() {
    const RECORDS: u64 = 600;
    const READS: usize = 5_000;
    let dir = temp("hitrate");
    {
        let (db, _) = PagedStore::open(&dir, Options { pool_pages: 64 }).unwrap();
        for chunk in (0..RECORDS).collect::<Vec<_>>().chunks(20) {
            db.commit(
                chunk
                    .iter()
                    .map(|&i| {
                        Mutation::Put(
                            RecordId(i),
                            Record {
                                key: vec![(i % 251) as u8],
                                value: vec![i as u8; 64],
                            },
                        )
                    })
                    .collect(),
            )
            .unwrap();
        }
        db.checkpoint().unwrap();
    }
    let trace = skewed_trace(0x5EED, READS, RECORDS);
    let mut last_hits = 0u64;
    println!("pool_pages  hits  misses  hit_rate  resident_pages");
    for pool_pages in [8usize, 16, 32, 64, 128, 256, 600] {
        let (db, _) = PagedStore::open(&dir, Options { pool_pages }).unwrap();
        let (h0, m0, _) = db.pool_stats().unwrap();
        for &i in &trace {
            let r = db.get(RecordId(i)).unwrap().expect("record present");
            assert_eq!(r.value, vec![i as u8; 64]);
        }
        let (h1, m1, resident) = db.pool_stats().unwrap();
        // The richer measurement agrees with the tuple and obeys the pool's own accounting:
        // every miss added one page, and every page beyond capacity was paid for by one eviction.
        let m = db.pool_measure().unwrap();
        assert_eq!((m.hits, m.misses, m.resident_pages), (h1, m1, resident));
        assert_eq!(m.evictions, m.misses - m.resident_pages as u64);
        assert_eq!(m.capacity, pool_pages);
        assert!(m.resident_bytes <= pool_pages * MAX_PAYLOAD);
        assert_eq!(m.pinned_pages, 0, "nothing is pinned between operations");
        let (hits, misses) = (h1 - h0, m1 - m0);
        assert_eq!(hits + misses, READS as u64, "each get is exactly one pin");
        assert!(resident <= pool_pages);
        assert!(
            hits >= last_hits,
            "pool {pool_pages}: hits fell from {last_hits} to {hits}"
        );
        last_hits = hits;
        println!(
            "{pool_pages:>10} {hits:>5} {misses:>7} {:>8.4} {resident:>15}",
            hits as f64 / READS as f64
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cost per eviction must not grow with capacity. Timing is machine dependent, so this is
/// ignored in CI; run it with `cargo test --release -p nexus-storage --test buffer_measure
/// -- --ignored --nocapture` to reproduce the recorded numbers.
#[test]
#[ignore]
fn eviction_cost_does_not_grow_with_capacity() {
    let mut per_miss = vec![];
    for cap in [1_024usize, 16_384, 65_536] {
        let pool = Pool::new(Mem::default(), cap).unwrap();
        // One warm-up pass over cap + 1 pages, then time a cycle where every access misses and
        // evicts.
        let cycle = cap as u64 + 1;
        for s in 0..cycle {
            drop(pool.pin(id(s)).unwrap());
        }
        let warm = pool.measure().unwrap();
        let accesses = 100_000u64;
        let start = std::time::Instant::now();
        for i in 0..accesses {
            drop(pool.pin(id(i % cycle)).unwrap());
        }
        let ns = start.elapsed().as_nanos() as f64 / accesses as f64;
        let m = pool.measure().unwrap();
        assert_eq!(
            m.hits, warm.hits,
            "a cyclic scan larger than the cache never hits"
        );
        assert_eq!(m.misses - warm.misses, accesses);
        println!("capacity {cap:>6}: {ns:>9.1} ns per miss+evict");
        per_miss.push(ns);
    }
    assert!(
        per_miss[2] < per_miss[0] * 8.0,
        "cost grew roughly with capacity: {per_miss:?}"
    );
}
