//! Gate E3 (integration part): serializable transactions on the durable, page-backed store.
//!
//! The behavioural tests in `serializable.rs` already run against `PagedDatabase`. These add what
//! only a durable engine can get wrong: what survives a reopen, what a refused transaction leaves
//! on disk, and whether a killed process can leave a state no serial history could produce.

use nexus_storage::heap::RecordId;
use nexus_storage::paged::{Options, PagedStore};
use nexus_storage::paged_txn::PagedDatabase;
use nexus_storage::transaction::{CommitError, Record};
use nexus_storage::{Error, MAX_PAYLOAD};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Tests here open and close stores while one of them spawns child processes. A forked child
/// briefly holds a duplicate of every open descriptor, including the store's `owner.oslock`,
/// until it execs; a reopen in that window fails with `WouldBlock`. Running these tests one at a
/// time keeps the spawn from overlapping another test's close-then-reopen.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nexus-ptxn-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn open(dir: &Path) -> PagedDatabase {
    let (store, _) = PagedStore::open(dir, Options { pool_pages: 4 }).unwrap();
    PagedDatabase::new(store).unwrap()
}

fn rec(key: u8, value: &[u8]) -> Record {
    Record {
        key: vec![key],
        value: value.to_vec(),
    }
}

#[test]
fn commits_survive_reopen_and_epoch_continues_across_restart_and_checkpoint() {
    let _serial = serial();
    let dir = temp("reopen");
    let (a, b, epoch_after);
    {
        let db = open(&dir);
        let mut t = db.begin().unwrap();
        a = t.insert(rec(1, b"one")).unwrap();
        b = t.insert(rec(2, b"two")).unwrap();
        let e1 = t.commit().unwrap();
        let mut t = db.begin().unwrap();
        assert_eq!(t.epoch(), e1);
        assert!(t.update(a, rec(3, b"uno")).unwrap());
        assert!(t.delete(b));
        let e2 = t.commit().unwrap();
        assert!(e2 > e1);
        // The key index followed the commits.
        assert_eq!(db.lookup(&[3]).unwrap(), vec![a]);
        assert!(db.lookup(&[1]).unwrap().is_empty());
        assert!(db.lookup(&[2]).unwrap().is_empty());
        db.verify().unwrap();
        db.store().checkpoint().unwrap();
        epoch_after = e2;
    }
    let db = open(&dir);
    let t = db.begin().unwrap();
    assert_eq!(t.epoch(), epoch_after, "epoch must not restart from zero");
    assert_eq!(t.get(a), Some(&rec(3, b"uno")));
    assert_eq!(t.get(b), None);
    assert_eq!(db.lookup(&[3]).unwrap(), vec![a]);
    db.verify().unwrap();
    // A transaction begun before another committer is still refused after a restart.
    let mut stale = db.begin().unwrap();
    let mut other = db.begin().unwrap();
    other.insert(rec(9, b"x")).unwrap();
    other.commit().unwrap();
    stale.insert(rec(8, b"y")).unwrap();
    assert!(matches!(stale.commit(), Err(CommitError::Conflict)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_checkpoint_between_begin_and_commit_neither_conflicts_nor_loses_data() {
    let _serial = serial();
    let dir = temp("ckpt");
    let id;
    {
        let db = open(&dir);
        let mut t = db.begin().unwrap();
        id = t.insert(rec(1, b"before")).unwrap();
        t.commit().unwrap();
        let mut open_txn = db.begin().unwrap();
        assert!(open_txn.update(id, rec(1, b"after")).unwrap());
        // Rotates the WAL and rewrites the manifest while a transaction is in flight.
        db.store().checkpoint().unwrap();
        let epoch = open_txn
            .commit()
            .expect("a checkpoint is not a conflicting writer");
        assert_eq!(db.store().last_sequence().unwrap(), epoch);
        db.store().checkpoint().unwrap();
    }
    let db = open(&dir);
    assert_eq!(db.begin().unwrap().get(id), Some(&rec(1, b"after")));
    db.verify().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refused_rolled_back_and_empty_transactions_leave_nothing_on_disk() {
    let _serial = serial();
    let dir = temp("refused");
    let seq_before;
    {
        let db = open(&dir);
        let mut t = db.begin().unwrap();
        t.insert(rec(1, b"keep")).unwrap();
        t.commit().unwrap();
        seq_before = db.store().last_sequence().unwrap();

        let mut winner = db.begin().unwrap();
        let mut loser = db.begin().unwrap();
        winner.insert(rec(2, b"w")).unwrap();
        loser.insert(rec(3, b"l")).unwrap();
        winner.commit().unwrap();
        assert!(matches!(loser.commit(), Err(CommitError::Conflict)));

        let mut rolled = db.begin().unwrap();
        rolled.insert(rec(4, b"r")).unwrap();
        rolled.rollback();

        // Created and deleted inside one transaction: it never existed, so nothing is written.
        let mut noop = db.begin().unwrap();
        let id = noop.insert(rec(5, b"n")).unwrap();
        assert!(noop.delete(id));
        let epoch = noop.epoch();
        assert_eq!(noop.commit().unwrap(), epoch);
        assert_eq!(
            db.store().last_sequence().unwrap(),
            seq_before + 1,
            "only the winner wrote"
        );
    }
    let db = open(&dir);
    let t = db.begin().unwrap();
    let keys: Vec<u8> = t
        .range(&[0], &[255])
        .into_iter()
        .map(|(_, r)| r.key[0])
        .collect();
    assert_eq!(keys, vec![1, 2]);
    db.verify().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oversized_records_are_refused_when_written_not_when_committed() {
    let _serial = serial();
    let dir = temp("oversize");
    let db = open(&dir);
    let mut t = db.begin().unwrap();
    let ok = t.insert(rec(1, &vec![7u8; MAX_PAYLOAD - 17 - 1])).unwrap();
    assert!(matches!(
        t.insert(rec(2, &vec![7u8; MAX_PAYLOAD])),
        Err(Error::Bounds)
    ));
    assert!(matches!(
        t.insert(Record {
            key: vec![0; 513],
            value: vec![]
        }),
        Err(Error::Bounds)
    ));
    assert!(matches!(
        t.update(ok, rec(1, &vec![7u8; MAX_PAYLOAD])),
        Err(Error::Bounds)
    ));
    // The refusals changed nothing: the valid write still commits.
    t.commit().unwrap();
    assert_eq!(db.lookup(&[1]).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------------
// Process kill: a hard-killed writer must leave a state some serial history could have produced.
// ---------------------------------------------------------------------------------------------

const DOCTORS: u8 = 4;
const COUNTER_KEY: u8 = 100;

fn counter_of(t: &nexus_storage::paged_txn::PagedTransaction) -> u64 {
    let rows = t.range(&[COUNTER_KEY], &[COUNTER_KEY + 1]);
    assert_eq!(rows.len(), 1, "counter row missing or duplicated");
    u64::from_le_bytes(rows[0].1.value.clone().try_into().unwrap())
}

/// Child half. Two threads run serializable transactions forever; each one flips its doctor
/// (never leaving nobody on call) and bumps a shared counter in the SAME transaction. Every
/// acknowledged commit prints `ack <epoch>` and is flushed because stdout is line buffered.
#[test]
fn txn_crash_child() {
    let Ok(path) = std::env::var("NEXUS_TXN_PATH") else {
        return;
    };
    let db = open(Path::new(&path));
    let hs: Vec<_> = (1..=DOCTORS)
        .take(2)
        .map(|d| {
            let db = db.clone();
            std::thread::spawn(move || {
                for _ in 0..50_000 {
                    let mut t = db.begin().unwrap();
                    let rows = t.range(&[1], &[DOCTORS + 1]);
                    let (id, mine) = rows
                        .iter()
                        .find(|(_, r)| r.key[0] == d)
                        .map(|(i, r)| (*i, r.value[0]))
                        .unwrap();
                    let others = rows
                        .iter()
                        .filter(|(_, r)| r.key[0] != d && r.value == [1])
                        .count();
                    if mine == 1 && others == 0 {
                        continue; // would leave nobody on call
                    }
                    t.update(id, rec(d, &[1 - mine])).unwrap();
                    let (cid, c) = t.range(&[COUNTER_KEY], &[COUNTER_KEY + 1]).remove(0);
                    let n = u64::from_le_bytes(c.value.try_into().unwrap()) + 1;
                    t.update(cid, rec(COUNTER_KEY, &n.to_le_bytes())).unwrap();
                    if let Ok(epoch) = t.commit() {
                        println!("ack {epoch}");
                    }
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    std::process::exit(0);
}

#[test]
fn process_kill_never_exposes_a_state_no_serial_history_could_produce() {
    let _serial = serial();
    let dir = temp("kill");
    let seed_epoch;
    {
        let db = open(&dir);
        let mut t = db.begin().unwrap();
        for d in 1..=DOCTORS {
            t.insert(rec(d, &[1])).unwrap();
        }
        t.insert(rec(COUNTER_KEY, &0u64.to_le_bytes())).unwrap();
        seed_epoch = t.commit().unwrap();
    }
    let mut max_acked = seed_epoch;
    for (round, kill_after) in [1usize, 7, 40, 150, 3].into_iter().enumerate() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "txn_crash_child", "--nocapture"])
            .env("NEXUS_TXN_PATH", &dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(|l| l.ok()) {
                if let Some(n) = line.strip_prefix("ack ") {
                    if tx.send(n.parse::<u64>().unwrap()).is_err() {
                        return;
                    }
                }
            }
        });
        let mut acks = 0;
        while acks < kill_after {
            match rx.recv_timeout(Duration::from_secs(120)) {
                Ok(epoch) => {
                    max_acked = max_acked.max(epoch);
                    acks += 1;
                }
                Err(_) => {
                    let _ = child.kill();
                    panic!("round {round}: child stopped acknowledging commits");
                }
            }
        }
        child.kill().unwrap();
        child.wait().unwrap();
        // Epochs acknowledged after the kill was decided may already be queued; they count.
        while let Ok(epoch) = rx.try_recv() {
            max_acked = max_acked.max(epoch);
        }

        let db = open(&dir);
        db.verify().unwrap();
        let t = db.begin().unwrap();
        let on_call = t
            .range(&[1], &[DOCTORS + 1])
            .iter()
            .filter(|(_, r)| r.value == [1])
            .count();
        assert!(on_call >= 1, "round {round}: nobody on call after a crash");
        assert!(
            t.epoch() >= max_acked,
            "round {round}: acknowledged epoch {max_acked} lost (durable epoch {})",
            t.epoch()
        );
        // Each committed transaction is one batch that moves the epoch by one and the counter by
        // one. A batch applied partially would break this equality.
        assert_eq!(
            counter_of(&t),
            t.epoch() - seed_epoch,
            "round {round}: counter and epoch disagree, a transaction was applied partially"
        );
        drop(t);
        drop(db);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ids_are_never_reissued_within_one_process() {
    let _serial = serial();
    let dir = temp("ids");
    let db = open(&dir);
    let mut t = db.begin().unwrap();
    let a = t.insert(rec(1, b"a")).unwrap();
    t.commit().unwrap();
    let mut t = db.begin().unwrap();
    assert!(t.delete(a));
    t.commit().unwrap();
    let mut t = db.begin().unwrap();
    let b = t.insert(rec(2, b"b")).unwrap();
    assert!(b > a && b != RecordId(0));
    let _ = std::fs::remove_dir_all(&dir);
}
