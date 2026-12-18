use nexus_storage::heap::RecordId;
use nexus_storage::paged::{Mutation, Options, PagedStore};
use nexus_storage::transaction::Record;
use nexus_storage::PAGE_SIZE as PAGE_SIZE_FOR_TESTS;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Tests here open and close stores while two of them spawn child processes. A forked child
/// briefly holds a duplicate of every open descriptor, including the store's `owner.oslock`,
/// until it execs; a reopen in that window fails with `WouldBlock`. Running these tests one at a
/// time keeps a spawn from overlapping another test's close-then-reopen.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nexus-paged-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn open(dir: &Path, pool: usize) -> PagedStore {
    PagedStore::open(dir, Options { pool_pages: pool })
        .unwrap()
        .0
}

fn rec(k: u8, v: &[u8]) -> Record {
    Record {
        key: vec![k],
        value: v.to_vec(),
    }
}

/// Deterministic xorshift generator; no external dependencies.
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

/// Batch `i` of the scripted workload for `seed`. Same input always yields the same batch.
fn batch(seed: u64, i: u64) -> Vec<Mutation> {
    let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (i + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9)
        | 1);
    let n = 1 + r.below(4);
    (0..n)
        .map(|_| {
            let id = RecordId(r.below(40));
            if r.below(4) == 0 {
                Mutation::Delete(id)
            } else {
                let len = r.below(600) as usize;
                Mutation::Put(
                    id,
                    Record {
                        key: vec![(id.0 % 7) as u8],
                        value: vec![(i % 251) as u8; len],
                    },
                )
            }
        })
        .collect()
}

fn apply(model: &mut BTreeMap<RecordId, Record>, b: &[Mutation]) {
    for m in b {
        match m {
            Mutation::Put(id, r) => {
                model.insert(*id, r.clone());
            }
            Mutation::Delete(id) => {
                model.remove(id);
            }
        }
    }
}

fn contents(db: &PagedStore) -> BTreeMap<RecordId, Record> {
    db.records().unwrap().into_iter().collect()
}

#[test]
fn reopen_delete_and_slot_reuse() {
    let _serial = serial();
    let dir = temp("basic");
    let db = open(&dir, 8);
    db.commit(vec![
        Mutation::Put(RecordId(1), rec(1, b"a")),
        Mutation::Put(RecordId(2), rec(2, b"b")),
    ])
    .unwrap();
    db.commit(vec![Mutation::Delete(RecordId(1))]).unwrap();
    db.commit(vec![Mutation::Put(RecordId(3), rec(3, b"c"))])
        .unwrap();
    assert!(
        PagedStore::open(&dir, Options::default()).is_err(),
        "second owner must be refused"
    );
    drop(db);
    let (db, report) = PagedStore::open(&dir, Options { pool_pages: 8 }).unwrap();
    assert_eq!(report.wal_frames_replayed, 3);
    assert_eq!(db.get(RecordId(1)).unwrap(), None);
    assert_eq!(db.get(RecordId(2)).unwrap(), Some(rec(2, b"b")));
    assert_eq!(db.get(RecordId(3)).unwrap(), Some(rec(3, b"c")));
    // Id 3 reused the slot freed by id 1, so the page file holds two slots.
    db.checkpoint().unwrap();
    assert_eq!(
        std::fs::metadata(dir.join("pages")).unwrap().len(),
        2 * PAGE_SIZE_FOR_TESTS as u64
    );
    drop(db);
    let (db, report) = PagedStore::open(&dir, Options { pool_pages: 8 }).unwrap();
    assert_eq!(report.wal_frames_replayed, 0);
    assert_eq!(report.live_records, 2);
    assert_eq!(
        db.last_sequence().unwrap(),
        3,
        "sequence continues across WAL rotation"
    );
    db.commit(vec![Mutation::Put(RecordId(9), rec(9, b"z"))])
        .unwrap();
    assert_eq!(db.last_sequence().unwrap(), 4);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn oversized_and_empty_batches() {
    let _serial = serial();
    let dir = temp("bounds");
    let db = open(&dir, 4);
    assert!(db
        .commit(vec![Mutation::Put(
            RecordId(1),
            Record {
                key: vec![],
                value: vec![0; 5000]
            }
        )])
        .is_err());
    assert_eq!(
        db.commit(vec![Mutation::Delete(RecordId(77))]).unwrap(),
        0,
        "no-op batch writes nothing"
    );
    assert!(db.get(RecordId(1)).unwrap().is_none());
    db.commit(vec![Mutation::Put(RecordId(1), rec(1, b"ok"))])
        .unwrap();
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn differential_with_tiny_pool_reopens_and_checkpoints() {
    let _serial = serial();
    for seed in 1..=6u64 {
        let dir = temp(&format!("diff-{seed}"));
        let mut model = BTreeMap::new();
        let mut db = open(&dir, 3);
        let mut rng = Rng(seed * 7919);
        for i in 0..400 {
            let b = batch(seed, i);
            db.commit(b.clone()).unwrap();
            apply(&mut model, &b);
            match rng.below(40) {
                0 => db.checkpoint().unwrap(),
                1 => db.flush_pages().unwrap(),
                2 => {
                    drop(db);
                    db = open(&dir, 3);
                }
                _ => {}
            }
            if i % 50 == 0 {
                assert_eq!(contents(&db), model, "seed {seed} step {i}");
            }
        }
        let (hits, misses, resident) = db.pool_stats().unwrap();
        assert!(resident <= 3 && misses > 0 && hits + misses > 0);
        drop(db);
        let db = open(&dir, 3);
        assert_eq!(contents(&db), model, "seed {seed} final");
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Child process: run the scripted workload and terminate abruptly (no drop, no flush)
/// right after batch `stop` is acknowledged, optionally checkpointing every `every` batches.
#[test]
fn crash_child() {
    let Ok(path) = std::env::var("NEXUS_PAGED_PATH") else {
        return;
    };
    let seed: u64 = std::env::var("NEXUS_PAGED_SEED").unwrap().parse().unwrap();
    let stop: u64 = std::env::var("NEXUS_PAGED_STOP").unwrap().parse().unwrap();
    let every: u64 = std::env::var("NEXUS_PAGED_EVERY").unwrap().parse().unwrap();
    let stage = std::env::var("NEXUS_PAGED_STAGE").unwrap_or_default();
    let db = open(Path::new(&path), 2);
    for i in 0..=stop {
        db.commit(batch(seed, i)).unwrap();
        if every > 0 && i % every == every - 1 {
            if i == stop && !stage.is_empty() {
                db.checkpoint_observed(|s| {
                    if s == stage {
                        std::process::exit(73);
                    }
                })
                .unwrap();
                panic!("stage {stage} not reached");
            }
            db.checkpoint().unwrap();
        }
    }
    std::process::exit(73);
}

fn run_child(dir: &Path, seed: u64, stop: u64, every: u64, stage: &str) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child", "--nocapture"])
        .env("NEXUS_PAGED_PATH", dir)
        .env("NEXUS_PAGED_SEED", seed.to_string())
        .env("NEXUS_PAGED_STOP", stop.to_string())
        .env("NEXUS_PAGED_EVERY", every.to_string())
        .env("NEXUS_PAGED_STAGE", stage)
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(73),
        "child seed {seed} stop {stop} stage {stage:?}"
    );
}

fn expected(seed: u64, stop: u64) -> BTreeMap<RecordId, Record> {
    let mut model = BTreeMap::new();
    for i in 0..=stop {
        apply(&mut model, &batch(seed, i));
    }
    model
}

#[test]
fn process_kill_after_acknowledged_commits() {
    let _serial = serial();
    for (seed, stop, every) in [(1, 0, 0), (2, 17, 0), (3, 63, 10), (4, 99, 7), (5, 150, 25)] {
        let dir = temp(&format!("kill-{seed}"));
        run_child(&dir, seed, stop, every, "");
        let db = open(&dir, 4);
        assert_eq!(contents(&db), expected(seed, stop), "seed {seed}");
        // Recovery is repeatable and the store keeps working.
        db.commit(vec![Mutation::Put(RecordId(1000), rec(1, b"after"))])
            .unwrap();
        drop(db);
        let db = open(&dir, 4);
        let mut want = expected(seed, stop);
        want.insert(RecordId(1000), rec(1, b"after"));
        assert_eq!(contents(&db), want);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn process_kill_at_every_checkpoint_stage() {
    let _serial = serial();
    for stage in [
        "pages-synced",
        "wal-created",
        "manifest-published",
        "old-wal-removed",
    ] {
        let dir = temp(&format!("stage-{stage}"));
        run_child(&dir, 11, 29, 10, stage);
        let (db, _) = PagedStore::open(&dir, Options { pool_pages: 4 }).unwrap();
        assert_eq!(contents(&db), expected(11, 29), "stage {stage}");
        let wals = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("wal-")
            })
            .count();
        assert_eq!(wals, 1, "unreferenced WAL removed at stage {stage}");
        db.checkpoint().unwrap();
        drop(db);
        let db = open(&dir, 4);
        assert_eq!(contents(&db), expected(11, 29), "stage {stage} after retry");
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

fn corrupt_page(dir: &Path, slot: u64) {
    let mut f = OpenOptions::new()
        .write(true)
        .open(dir.join("pages"))
        .unwrap();
    f.seek(SeekFrom::Start(slot * PAGE_SIZE_FOR_TESTS as u64 + 100))
        .unwrap();
    f.write_all(b"torn").unwrap();
    f.sync_all().unwrap();
}

#[test]
fn torn_page_after_checkpoint_is_repaired_by_redo() {
    let _serial = serial();
    let dir = temp("torn-redo");
    let db = open(&dir, 2);
    db.commit(vec![Mutation::Put(RecordId(5), rec(5, b"old"))])
        .unwrap();
    db.checkpoint().unwrap();
    db.commit(vec![Mutation::Put(RecordId(5), rec(5, b"new"))])
        .unwrap();
    db.flush_pages().unwrap(); // page reaches disk; WAL still covers it
    drop(db);
    corrupt_page(&dir, 0);
    let (db, report) = PagedStore::open(&dir, Options { pool_pages: 2 }).unwrap();
    assert_eq!(report.pages_rewritten, 1);
    assert_eq!(db.get(RecordId(5)).unwrap(), Some(rec(5, b"new")));
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn damage_not_covered_by_wal_is_reported() {
    let _serial = serial();
    let dir = temp("torn-uncovered");
    let db = open(&dir, 2);
    db.commit(vec![Mutation::Put(RecordId(5), rec(5, b"kept"))])
        .unwrap();
    db.checkpoint().unwrap();
    drop(db);
    corrupt_page(&dir, 0);
    assert!(
        PagedStore::open(&dir, Options::default()).is_err(),
        "must not silently drop an acknowledged row"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn interior_wal_corruption_is_reported_and_torn_tail_tolerated() {
    let _serial = serial();
    let dir = temp("wal-corrupt");
    let db = open(&dir, 2);
    db.commit(vec![Mutation::Put(RecordId(1), rec(1, b"one"))])
        .unwrap();
    db.commit(vec![Mutation::Put(RecordId(2), rec(2, b"two"))])
        .unwrap();
    drop(db);
    let wal = dir.join(format!("wal-{:020}", 0));
    let bytes = std::fs::read(&wal).unwrap();
    // Torn tail: drop the last 5 bytes of the second frame.
    std::fs::write(&wal, &bytes[..bytes.len() - 5]).unwrap();
    let db = open(&dir, 2);
    assert_eq!(db.get(RecordId(1)).unwrap(), Some(rec(1, b"one")));
    assert_eq!(
        db.get(RecordId(2)).unwrap(),
        None,
        "unacknowledged torn frame discarded"
    );
    drop(db);
    // A complete frame with a bad checksum is reported, never skipped.
    let mut b = std::fs::read(&wal).unwrap();
    b[25] ^= 0xff;
    std::fs::write(&wal, &b).unwrap();
    assert!(PagedStore::open(&dir, Options::default()).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn corrupt_manifest_is_reported() {
    let _serial = serial();
    let dir = temp("manifest");
    drop(open(&dir, 2));
    let mut b = std::fs::read(dir.join("MANIFEST")).unwrap();
    b[5] ^= 1;
    std::fs::write(dir.join("MANIFEST"), b).unwrap();
    assert!(PagedStore::open(&dir, Options::default()).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
