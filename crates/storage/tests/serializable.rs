//! Gates E3 and D4: serializable validation rejects write skew and phantoms, and the mechanism
//! cannot deadlock or be wedged by an abandoned transaction.
//!
//! Every behavioural test runs unchanged against all three transaction engines: the in-memory
//! `transaction::Database`, the `mvcc::Mvcc` snapshots, and the page-backed
//! `paged_txn::PagedDatabase`.
//!
//! The schedules here are only meaningful if they really are anomalies. `snapshot_isolation_
//! accepts_the_write_skew_schedule` runs the same schedule against a first-committer-wins model
//! of plain snapshot isolation and shows that it commits both transactions and breaks the
//! invariant. The engines must refuse the second commit.

use nexus_storage::heap::RecordId;
use nexus_storage::mvcc::{CommitError as MvccConflict, Mvcc, Snapshot};
use nexus_storage::paged::{Options, PagedStore};
use nexus_storage::paged_txn::{PagedDatabase, PagedTransaction};
use nexus_storage::transaction::{CommitError, Database, Record, Transaction};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Out {
    Committed,
    Conflict,
}

fn rec(key: u8, val: u8) -> Record {
    Record {
        key: vec![key],
        value: vec![val],
    }
}

trait Eng: Clone + Send + Sync + 'static {
    type Tx: Send;
    fn fresh(name: &str) -> Self;
    fn begin(&self) -> Self::Tx;
    fn scan(tx: &Self::Tx, lo: u8, hi: u8) -> Vec<(RecordId, Record)>;
    fn get(tx: &Self::Tx, id: RecordId) -> Option<Record>;
    fn insert(tx: &mut Self::Tx, key: u8, val: u8) -> RecordId;
    fn update(tx: &mut Self::Tx, id: RecordId, key: u8, val: u8);
    fn delete(tx: &mut Self::Tx, id: RecordId);
    fn commit(tx: Self::Tx) -> Out;
    fn rollback(tx: Self::Tx);
    /// Iterations per worker for the contention test; durable commits are slower.
    const STRESS: usize;
}

impl Eng for Database {
    type Tx = Transaction;
    const STRESS: usize = 300;
    fn fresh(_: &str) -> Self {
        Database::default()
    }
    fn begin(&self) -> Transaction {
        Database::begin(self).unwrap()
    }
    fn scan(tx: &Transaction, lo: u8, hi: u8) -> Vec<(RecordId, Record)> {
        tx.range(&[lo], &[hi])
    }
    fn get(tx: &Transaction, id: RecordId) -> Option<Record> {
        tx.get(id).cloned()
    }
    fn insert(tx: &mut Transaction, key: u8, val: u8) -> RecordId {
        tx.insert(rec(key, val)).unwrap()
    }
    fn update(tx: &mut Transaction, id: RecordId, key: u8, val: u8) {
        assert!(tx.update(id, rec(key, val)).unwrap());
    }
    fn delete(tx: &mut Transaction, id: RecordId) {
        assert!(tx.delete(id));
    }
    fn commit(tx: Transaction) -> Out {
        match tx.commit() {
            Ok(_) => Out::Committed,
            Err(CommitError::Conflict) => Out::Conflict,
            Err(e) => panic!("{e:?}"),
        }
    }
    fn rollback(tx: Transaction) {
        tx.rollback()
    }
}

impl Eng for Mvcc {
    type Tx = Snapshot;
    const STRESS: usize = 300;
    fn fresh(_: &str) -> Self {
        Mvcc::default()
    }
    fn begin(&self) -> Snapshot {
        Mvcc::begin(self).unwrap()
    }
    fn scan(tx: &Snapshot, lo: u8, hi: u8) -> Vec<(RecordId, Record)> {
        tx.range(&[lo], &[hi]).unwrap()
    }
    fn get(tx: &Snapshot, id: RecordId) -> Option<Record> {
        tx.get(id).unwrap()
    }
    fn insert(tx: &mut Snapshot, key: u8, val: u8) -> RecordId {
        tx.insert(rec(key, val)).unwrap()
    }
    fn update(tx: &mut Snapshot, id: RecordId, key: u8, val: u8) {
        assert!(tx.update(id, rec(key, val)).unwrap());
    }
    fn delete(tx: &mut Snapshot, id: RecordId) {
        assert!(tx.delete(id).unwrap());
    }
    fn commit(tx: Snapshot) -> Out {
        match tx.commit() {
            Ok(_) => Out::Committed,
            Err(MvccConflict::Conflict) => Out::Conflict,
            Err(e) => panic!("{e:?}"),
        }
    }
    fn rollback(tx: Snapshot) {
        tx.rollback()
    }
}

/// Removes its directory when the last clone of the engine is dropped.
struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[derive(Clone)]
struct Paged {
    db: PagedDatabase,
    _dir: Arc<Dir>,
}
impl Eng for Paged {
    type Tx = PagedTransaction;
    const STRESS: usize = 60;
    fn fresh(name: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nexus-ser-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let (store, _) = PagedStore::open(&dir, Options { pool_pages: 8 }).unwrap();
        Paged {
            db: PagedDatabase::new(store).unwrap(),
            _dir: Arc::new(Dir(dir)),
        }
    }
    fn begin(&self) -> PagedTransaction {
        self.db.begin().unwrap()
    }
    fn scan(tx: &PagedTransaction, lo: u8, hi: u8) -> Vec<(RecordId, Record)> {
        tx.range(&[lo], &[hi])
    }
    fn get(tx: &PagedTransaction, id: RecordId) -> Option<Record> {
        tx.get(id).cloned()
    }
    fn insert(tx: &mut PagedTransaction, key: u8, val: u8) -> RecordId {
        tx.insert(rec(key, val)).unwrap()
    }
    fn update(tx: &mut PagedTransaction, id: RecordId, key: u8, val: u8) {
        assert!(tx.update(id, rec(key, val)).unwrap());
    }
    fn delete(tx: &mut PagedTransaction, id: RecordId) {
        assert!(tx.delete(id));
    }
    fn commit(tx: PagedTransaction) -> Out {
        match tx.commit() {
            Ok(_) => Out::Committed,
            Err(CommitError::Conflict) => Out::Conflict,
            Err(e) => panic!("{e:?}"),
        }
    }
    fn rollback(tx: PagedTransaction) {
        tx.rollback()
    }
}

/// Commit `rows` as (key, value) in one transaction and return their ids.
fn seed<E: Eng>(db: &E, rows: &[(u8, u8)]) -> Vec<RecordId> {
    let mut t = db.begin();
    let ids = rows.iter().map(|&(k, v)| E::insert(&mut t, k, v)).collect();
    assert_eq!(E::commit(t), Out::Committed);
    ids
}

fn on_call<E: Eng>(tx: &E::Tx) -> usize {
    E::scan(tx, 1, 9)
        .iter()
        .filter(|(_, r)| r.value == [1])
        .count()
}

fn state<E: Eng>(db: &E) -> Vec<(u8, u8)> {
    let t = db.begin();
    let mut v: Vec<_> = E::scan(&t, 0, 255)
        .into_iter()
        .map(|(_, r)| (r.key[0], r.value[0]))
        .collect();
    v.sort();
    E::rollback(t);
    v
}

// ---------------------------------------------------------------------------------------------
// The anomaly is real: plain snapshot isolation commits both transactions.
// ---------------------------------------------------------------------------------------------

/// First-committer-wins snapshot isolation over two rows: a transaction aborts only if a row it
/// WRITES was changed since it started. Reads are never validated.
struct Si {
    version: BTreeMap<u8, u64>,
    value: BTreeMap<u8, u8>,
    clock: u64,
}
impl Si {
    fn commit(&mut self, started: u64, writes: &[(u8, u8)]) -> Out {
        if writes.iter().any(|(k, _)| self.version[k] > started) {
            return Out::Conflict;
        }
        self.clock += 1;
        for &(k, v) in writes {
            self.version.insert(k, self.clock);
            self.value.insert(k, v);
        }
        Out::Committed
    }
}

#[test]
fn snapshot_isolation_accepts_the_write_skew_schedule() {
    let mut si = Si {
        version: BTreeMap::from([(1, 0), (2, 0)]),
        value: BTreeMap::from([(1, 1), (2, 1)]),
        clock: 0,
    };
    let (start1, start2) = (si.clock, si.clock);
    // Each sees both doctors on call, so each goes off call. The write sets are disjoint.
    assert_eq!(si.value.values().filter(|v| **v == 1).count(), 2);
    assert_eq!(si.commit(start1, &[(1, 0)]), Out::Committed);
    assert_eq!(si.commit(start2, &[(2, 0)]), Out::Committed);
    assert_eq!(
        si.value.values().filter(|v| **v == 1).count(),
        0,
        "nobody is on call"
    );
}

// ---------------------------------------------------------------------------------------------
// E3: the engines refuse that schedule and its relatives.
// ---------------------------------------------------------------------------------------------

fn write_skew_by_scan<E: Eng>() {
    let db = E::fresh("skew-scan");
    let ids = seed(&db, &[(1, 1), (2, 1)]);
    let mut t1 = db.begin();
    let mut t2 = db.begin();
    assert_eq!(on_call::<E>(&t1), 2);
    assert_eq!(on_call::<E>(&t2), 2);
    E::update(&mut t1, ids[0], 1, 0);
    E::update(&mut t2, ids[1], 2, 0);
    assert_eq!(E::commit(t1), Out::Committed);
    assert_eq!(
        E::commit(t2),
        Out::Conflict,
        "second writer acted on a stale read"
    );
    assert_eq!(
        state(&db),
        vec![(1, 0), (2, 1)],
        "exactly one doctor is on call"
    );
    // Retried on a fresh snapshot, the second doctor now sees only one on call and stays.
    let t = db.begin();
    assert_eq!(on_call::<E>(&t), 1);
    E::rollback(t);
}

fn write_skew_by_point_reads<E: Eng>() {
    let db = E::fresh("skew-get");
    let ids = seed(&db, &[(1, 1), (2, 1)]);
    let mut t1 = db.begin();
    let mut t2 = db.begin();
    // Point reads only, no range scan: still a read-write dependency.
    assert_eq!(E::get(&t1, ids[1]).unwrap().value, vec![1]);
    assert_eq!(E::get(&t2, ids[0]).unwrap().value, vec![1]);
    E::update(&mut t1, ids[0], 1, 0);
    E::update(&mut t2, ids[1], 2, 0);
    assert_eq!(E::commit(t1), Out::Committed);
    assert_eq!(E::commit(t2), Out::Conflict);
    assert_eq!(state(&db), vec![(1, 0), (2, 1)]);
}

fn phantom_variants<E: Eng>() {
    // Each case: T1 scans keys [10, 20), T2 changes the set of rows in that range and commits,
    // then T1 writes an unrelated row. The write sets are disjoint, so only validation of T1's
    // read can refuse it.
    #[derive(Clone, Copy)]
    enum Disturb {
        InsertInto,
        DeleteFrom,
        UpdateInto,
        UpdateOutOf,
    }
    let cases = [
        ("insert into range", vec![], Disturb::InsertInto),
        ("delete from range", vec![(15, 0)], Disturb::DeleteFrom),
        ("update into range", vec![(5, 0)], Disturb::UpdateInto),
        ("update out of range", vec![(15, 0)], Disturb::UpdateOutOf),
    ];
    for (name, setup, disturb) in cases {
        let db = E::fresh("phantom");
        let ids = seed(&db, &setup);
        let mut t1 = db.begin();
        let seen = E::scan(&t1, 10, 20).len();
        let mut t2 = db.begin();
        match disturb {
            Disturb::InsertInto => {
                E::insert(&mut t2, 15, 0);
            }
            Disturb::DeleteFrom => E::delete(&mut t2, ids[0]),
            Disturb::UpdateInto => E::update(&mut t2, ids[0], 15, 0),
            Disturb::UpdateOutOf => E::update(&mut t2, ids[0], 50, 0),
        }
        assert_eq!(
            E::commit(t2),
            Out::Committed,
            "{name}: disturbance itself must commit"
        );
        E::insert(&mut t1, 99, 0);
        assert_eq!(
            E::commit(t1),
            Out::Conflict,
            "{name}: phantom was accepted (saw {seen} rows)"
        );
        let t = db.begin();
        assert_eq!(
            E::scan(&t, 99, 100).len(),
            0,
            "{name}: refused transaction left a row behind"
        );
        E::rollback(t);
    }
}

fn read_only_transactions_never_conflict<E: Eng>() {
    let db = E::fresh("ro");
    let ids = seed(&db, &[(1, 1), (2, 1)]);
    let ro = db.begin();
    let mut w = db.begin();
    E::update(&mut w, ids[0], 1, 0);
    assert_eq!(E::commit(w), Out::Committed);
    // The reader keeps seeing the state it started from and may commit without conflict.
    assert_eq!(on_call::<E>(&ro), 2);
    assert_eq!(E::commit(ro), Out::Committed);
}

/// Deliberate conservatism, pinned so that any future refinement must update this test and the
/// ADR: a writer that read and wrote nothing in common with an earlier committer is still refused.
fn disjoint_writers_are_refused_by_design<E: Eng>() {
    let db = E::fresh("disjoint");
    let mut t1 = db.begin();
    let mut t2 = db.begin();
    E::insert(&mut t1, 1, 1);
    E::insert(&mut t2, 2, 2);
    assert_eq!(E::commit(t1), Out::Committed);
    assert_eq!(E::commit(t2), Out::Conflict);
    assert_eq!(state(&db), vec![(1, 1)]);
}

/// Contention with real threads. Workers flip doctors on and off call, each obeying "only go off
/// call if someone else is on call"; readers continuously check that EVERY snapshot they can
/// obtain satisfies the invariant. Under write skew some snapshot eventually has nobody on call.
fn write_skew_under_concurrency<E: Eng>() {
    const DOCTORS: u8 = 4;
    let db = E::fresh("stress");
    seed(&db, &(1..=DOCTORS).map(|d| (d, 1)).collect::<Vec<_>>());
    let stop = Arc::new(AtomicBool::new(false));
    let commits = Arc::new(AtomicU64::new(0));
    let conflicts = Arc::new(AtomicU64::new(0));
    let readers: Vec<_> = (0..2)
        .map(|_| {
            let (db, stop) = (db.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut checked = 0u64;
                while !stop.load(Ordering::SeqCst) {
                    let t = db.begin();
                    assert!(on_call::<E>(&t) >= 1, "a snapshot with nobody on call");
                    E::rollback(t);
                    checked += 1;
                }
                checked
            })
        })
        .collect();
    let workers: Vec<_> = (1..=DOCTORS)
        .map(|d| {
            let (db, commits, conflicts) = (db.clone(), commits.clone(), conflicts.clone());
            std::thread::spawn(move || {
                for _ in 0..E::STRESS {
                    let mut t = db.begin();
                    let rows = E::scan(&t, 1, 9);
                    let (id, mine) = rows
                        .iter()
                        .find(|(_, r)| r.key[0] == d)
                        .map(|(i, r)| (*i, r.value[0]))
                        .unwrap();
                    let others = rows
                        .iter()
                        .filter(|(_, r)| r.key[0] != d && r.value == [1])
                        .count();
                    if mine == 1 && others >= 1 {
                        E::update(&mut t, id, d, 0); // go off call
                    } else if mine == 0 {
                        E::update(&mut t, id, d, 1); // come back
                    } else {
                        E::rollback(t);
                        continue;
                    }
                    match E::commit(t) {
                        Out::Committed => commits.fetch_add(1, Ordering::SeqCst),
                        Out::Conflict => conflicts.fetch_add(1, Ordering::SeqCst),
                    };
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    let checked: u64 = readers.into_iter().map(|r| r.join().unwrap()).sum();
    let t = db.begin();
    assert!(on_call::<E>(&t) >= 1);
    E::rollback(t);
    assert!(commits.load(Ordering::SeqCst) > 0, "no progress at all");
    assert!(checked > 0, "readers never ran");
    println!(
        "{}: {} commits, {} conflicts, {} snapshots checked",
        std::any::type_name::<E>(),
        commits.load(Ordering::SeqCst),
        conflicts.load(Ordering::SeqCst),
        checked
    );
}

/// Atomic visibility: every transaction sets eight rows to the same new value in one commit.
/// A reader that ever sees two different values saw half of a commit (a torn snapshot).
fn snapshots_are_never_torn<E: Eng>() {
    const ROWS: u8 = 8;
    let db = E::fresh("torn");
    let ids = seed(&db, &(1..=ROWS).map(|k| (k, 0)).collect::<Vec<_>>());
    let stop = Arc::new(AtomicBool::new(false));
    let readers: Vec<_> = (0..3)
        .map(|_| {
            let (db, stop) = (db.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut n = 0u64;
                while !stop.load(Ordering::SeqCst) {
                    let t = db.begin();
                    let vals: Vec<u8> = E::scan(&t, 1, ROWS + 1)
                        .iter()
                        .map(|(_, r)| r.value[0])
                        .collect();
                    assert_eq!(vals.len(), ROWS as usize);
                    assert!(
                        vals.windows(2).all(|w| w[0] == w[1]),
                        "torn snapshot: {vals:?}"
                    );
                    E::rollback(t);
                    n += 1;
                }
                n
            })
        })
        .collect();
    let writers: Vec<_> = (0..3)
        .map(|_| {
            let (db, ids) = (db.clone(), ids.clone());
            std::thread::spawn(move || {
                let mut done = 0;
                while done < E::STRESS {
                    let mut t = db.begin();
                    let next = E::get(&t, ids[0]).unwrap().value[0].wrapping_add(1);
                    for (i, id) in ids.iter().enumerate() {
                        E::update(&mut t, *id, i as u8 + 1, next);
                    }
                    if E::commit(t) == Out::Committed {
                        done += 1;
                    }
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    let n: u64 = readers.into_iter().map(|r| r.join().unwrap()).sum();
    assert!(n > 0, "readers never ran");
}

/// Forced overlap, no luck involved: four writers each read all four doctors, wait until every
/// one of them has read, then all try to commit "go off call" at once. Without validation all four
/// commit and nobody is on call; with it exactly one commits.
fn simultaneous_writers_exactly_one_wins<E: Eng>() {
    const DOCTORS: u8 = 4;
    let db = E::fresh("lockstep");
    let ids = seed(&db, &(1..=DOCTORS).map(|d| (d, 1)).collect::<Vec<_>>());
    for round in 0..12 {
        let barrier = Arc::new(std::sync::Barrier::new(DOCTORS as usize));
        let hs: Vec<_> = (0..DOCTORS)
            .map(|i| {
                let (db, barrier, id) = (db.clone(), barrier.clone(), ids[i as usize]);
                std::thread::spawn(move || {
                    let mut t = db.begin();
                    assert_eq!(on_call::<E>(&t), DOCTORS as usize);
                    E::update(&mut t, id, i + 1, 0);
                    barrier.wait(); // everyone has read before anyone commits
                    E::commit(t)
                })
            })
            .collect();
        let wins = hs
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|o| *o == Out::Committed)
            .count();
        assert_eq!(
            wins, 1,
            "round {round}: {wins} writers committed from the same snapshot"
        );
        let t = db.begin();
        assert_eq!(on_call::<E>(&t), DOCTORS as usize - 1);
        E::rollback(t);
        // Put everyone back on call for the next round.
        let mut t = db.begin();
        for (i, id) in ids.iter().enumerate() {
            E::update(&mut t, *id, i as u8 + 1, 1);
        }
        assert_eq!(E::commit(t), Out::Committed);
    }
}

// ---------------------------------------------------------------------------------------------
// D4: no deadlock, no wedging, cancellation is clean.
// ---------------------------------------------------------------------------------------------

/// Run `f` on a thread and fail the test, instead of hanging it, if it does not finish.
fn within<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(secs))
        .expect("deadlock or livelock: did not finish in time")
}

/// Opposite access orders are the classic deadlock recipe. With validation nothing is held
/// across calls, so all workers finish and the outcome is a serial history.
fn cross_ordered_access_cannot_deadlock<E: Eng>() {
    within(120, || {
        let db = E::fresh("cross");
        let ids = seed(&db, &[(1, 0), (2, 0)]);
        let barrier = Arc::new(std::sync::Barrier::new(4));
        let hs: Vec<_> = (0..4)
            .map(|w| {
                let (db, ids, barrier) = (db.clone(), ids.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    let order = if w % 2 == 0 { [0usize, 1] } else { [1, 0] };
                    let mut done = 0;
                    while done < E::STRESS.min(40) {
                        let mut t = db.begin();
                        for &i in &order {
                            let v = E::get(&t, ids[i]).unwrap().value[0];
                            E::update(&mut t, ids[i], (i + 1) as u8, v.wrapping_add(1));
                        }
                        if E::commit(t) == Out::Committed {
                            done += 1;
                        }
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        // Every committed transaction incremented both rows by one, so they agree exactly.
        let st = state(&db);
        assert_eq!(st[0].1, st[1].1, "rows diverged: not a serial history");
        assert_eq!(st[0].1 as usize, 4 * E::STRESS.min(40) % 256);
    });
}

/// A transaction left open (never committed, never rolled back) must not block anyone.
fn open_transactions_do_not_block_others<E: Eng>() {
    within(60, || {
        let db = E::fresh("open");
        let ids = seed(&db, &[(1, 0)]);
        let parked: Vec<_> = (0..16).map(|_| db.begin()).collect();
        let mut t = db.begin();
        E::update(&mut t, ids[0], 1, 9);
        assert_eq!(E::commit(t), Out::Committed);
        // A different thread can also begin and commit while the parked ones are still open.
        let db2 = db.clone();
        std::thread::spawn(move || {
            let mut t = db2.begin();
            E::insert(&mut t, 2, 2);
            assert_eq!(E::commit(t), Out::Committed);
        })
        .join()
        .unwrap();
        // Parked transactions are stale and their later writes are refused, not blocked.
        for mut p in parked {
            E::insert(&mut p, 3, 3);
            assert_eq!(E::commit(p), Out::Conflict);
        }
        assert_eq!(state(&db), vec![(1, 9), (2, 2)]);
    });
}

/// Dropping a transaction without ending it, rolling it back, and a thread that panics while it
/// owns one are all cancellations. None may leave a trace, poison the database, or hold anything.
fn cancellation_leaves_no_trace<E: Eng>() {
    within(60, || {
        let db = E::fresh("cancel");
        let ids = seed(&db, &[(1, 1)]);
        {
            let mut t = db.begin();
            E::insert(&mut t, 2, 2);
            E::update(&mut t, ids[0], 1, 7);
            // dropped here without commit or rollback
        }
        let mut t = db.begin();
        E::delete(&mut t, ids[0]);
        E::rollback(t);
        let db2 = db.clone();
        let crashed = std::thread::spawn(move || {
            let mut t = db2.begin();
            E::insert(&mut t, 3, 3);
            panic!("worker dies mid-transaction");
        })
        .join();
        assert!(crashed.is_err());
        assert_eq!(state(&db), vec![(1, 1)], "cancelled work became visible");
        let mut t = db.begin();
        E::insert(&mut t, 4, 4);
        assert_eq!(
            E::commit(t),
            Out::Committed,
            "database unusable after a cancelled transaction"
        );
        assert_eq!(state(&db), vec![(1, 1), (4, 4)]);
    });
}

// One named test per scenario and engine, so every behaviour is individually citable and
// failures name the engine.
#[test]
fn write_skew_by_scan_database() {
    write_skew_by_scan::<Database>()
}
#[test]
fn write_skew_by_scan_mvcc() {
    write_skew_by_scan::<Mvcc>()
}
#[test]
fn write_skew_by_scan_paged() {
    write_skew_by_scan::<Paged>()
}
#[test]
fn write_skew_by_point_reads_database() {
    write_skew_by_point_reads::<Database>()
}
#[test]
fn write_skew_by_point_reads_mvcc() {
    write_skew_by_point_reads::<Mvcc>()
}
#[test]
fn write_skew_by_point_reads_paged() {
    write_skew_by_point_reads::<Paged>()
}
#[test]
fn phantom_variants_database() {
    phantom_variants::<Database>()
}
#[test]
fn phantom_variants_mvcc() {
    phantom_variants::<Mvcc>()
}
#[test]
fn phantom_variants_paged() {
    phantom_variants::<Paged>()
}
#[test]
fn read_only_transactions_never_conflict_database() {
    read_only_transactions_never_conflict::<Database>()
}
#[test]
fn read_only_transactions_never_conflict_mvcc() {
    read_only_transactions_never_conflict::<Mvcc>()
}
#[test]
fn read_only_transactions_never_conflict_paged() {
    read_only_transactions_never_conflict::<Paged>()
}
#[test]
fn disjoint_writers_are_refused_by_design_database() {
    disjoint_writers_are_refused_by_design::<Database>()
}
#[test]
fn disjoint_writers_are_refused_by_design_mvcc() {
    disjoint_writers_are_refused_by_design::<Mvcc>()
}
#[test]
fn disjoint_writers_are_refused_by_design_paged() {
    disjoint_writers_are_refused_by_design::<Paged>()
}
#[test]
fn write_skew_under_concurrency_database() {
    write_skew_under_concurrency::<Database>()
}
#[test]
fn write_skew_under_concurrency_mvcc() {
    write_skew_under_concurrency::<Mvcc>()
}
#[test]
fn write_skew_under_concurrency_paged() {
    write_skew_under_concurrency::<Paged>()
}
#[test]
fn simultaneous_writers_exactly_one_wins_database() {
    simultaneous_writers_exactly_one_wins::<Database>()
}
#[test]
fn simultaneous_writers_exactly_one_wins_mvcc() {
    simultaneous_writers_exactly_one_wins::<Mvcc>()
}
#[test]
fn simultaneous_writers_exactly_one_wins_paged() {
    simultaneous_writers_exactly_one_wins::<Paged>()
}
#[test]
fn snapshots_are_never_torn_database() {
    snapshots_are_never_torn::<Database>()
}
#[test]
fn snapshots_are_never_torn_mvcc() {
    snapshots_are_never_torn::<Mvcc>()
}
#[test]
fn snapshots_are_never_torn_paged() {
    snapshots_are_never_torn::<Paged>()
}
#[test]
fn cross_ordered_access_cannot_deadlock_database() {
    cross_ordered_access_cannot_deadlock::<Database>()
}
#[test]
fn cross_ordered_access_cannot_deadlock_mvcc() {
    cross_ordered_access_cannot_deadlock::<Mvcc>()
}
#[test]
fn cross_ordered_access_cannot_deadlock_paged() {
    cross_ordered_access_cannot_deadlock::<Paged>()
}
#[test]
fn open_transactions_do_not_block_others_database() {
    open_transactions_do_not_block_others::<Database>()
}
#[test]
fn open_transactions_do_not_block_others_mvcc() {
    open_transactions_do_not_block_others::<Mvcc>()
}
#[test]
fn open_transactions_do_not_block_others_paged() {
    open_transactions_do_not_block_others::<Paged>()
}
#[test]
fn cancellation_leaves_no_trace_database() {
    cancellation_leaves_no_trace::<Database>()
}
#[test]
fn cancellation_leaves_no_trace_mvcc() {
    cancellation_leaves_no_trace::<Mvcc>()
}
#[test]
fn cancellation_leaves_no_trace_paged() {
    cancellation_leaves_no_trace::<Paged>()
}
