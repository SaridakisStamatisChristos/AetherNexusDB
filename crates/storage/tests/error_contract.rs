//! A1 qualification: the storage error contract in docs/errors.md holds for representative
//! calls in every module that can produce each variant.
use nexus_storage::heap::RecordId;
use nexus_storage::paged::{Mutation, Options, PagedStore};
use nexus_storage::transaction::Record;
use nexus_storage::wal::Wal;
use nexus_storage::{decode, encode, Error, PageFile, PageId, MAX_PAYLOAD, PAGE_SIZE};
use std::fs::OpenOptions;

fn temp(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("nexus-errors-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    let _ = std::fs::remove_file(&p);
    p
}

#[test]
fn bounds_means_request_outside_a_limit_and_nothing_changed() {
    assert!(matches!(
        encode(
            PageId {
                slot: 0,
                generation: 1
            },
            &vec![0; MAX_PAYLOAD + 1]
        ),
        Err(Error::Bounds)
    ));
    assert!(matches!(
        encode(
            PageId {
                slot: 0,
                generation: 0
            },
            b""
        ),
        Err(Error::Bounds)
    ));
    let path = temp("pagefile");
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .unwrap();
    let mut pf = PageFile::new(f, 2).unwrap();
    assert!(matches!(
        pf.write(
            PageId {
                slot: 2,
                generation: 1
            },
            b"x"
        ),
        Err(Error::Bounds)
    ));
    std::fs::remove_file(&path).unwrap();

    let dir = temp("paged");
    let (db, _) = PagedStore::open(&dir, Options { pool_pages: 4 }).unwrap();
    db.commit(vec![Mutation::Put(
        RecordId(1),
        Record {
            key: vec![1],
            value: vec![1],
        },
    )])
    .unwrap();
    let before = db.last_sequence().unwrap();
    let huge = Record {
        key: vec![],
        value: vec![0; PAGE_SIZE],
    };
    assert!(matches!(
        db.commit(vec![Mutation::Put(RecordId(2), huge)]),
        Err(Error::Bounds)
    ));
    // Nothing was logged or applied, and the store keeps working.
    assert_eq!(db.last_sequence().unwrap(), before);
    assert!(db.get(RecordId(2)).unwrap().is_none());
    db.commit(vec![Mutation::Put(
        RecordId(3),
        Record {
            key: vec![3],
            value: vec![3],
        },
    )])
    .unwrap();
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn corrupt_means_stored_bytes_or_an_invariant_failed_validation() {
    assert!(matches!(decode(&[0u8; PAGE_SIZE]), Err(Error::Corrupt)));
    assert!(matches!(decode(&[0u8; 10]), Err(Error::Corrupt)));
    let mut p = encode(
        PageId {
            slot: 0,
            generation: 1,
        },
        b"x",
    )
    .unwrap();
    p[30] ^= 1;
    assert!(matches!(decode(&p), Err(Error::Corrupt)));
    let path = temp("wal");
    std::fs::write(&path, [0xffu8; 64]).unwrap();
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    assert!(matches!(Wal::open(f, |_, _| Ok(())), Err(Error::Corrupt)));
    std::fs::remove_file(&path).unwrap();
    let dir = temp("manifest");
    drop(PagedStore::open(&dir, Options::default()).unwrap());
    std::fs::write(dir.join("MANIFEST"), b"garbage").unwrap();
    assert!(matches!(
        PagedStore::open(&dir, Options::default()),
        Err(Error::Corrupt)
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn io_carries_the_operating_system_error_unchanged() {
    let file = temp("not-a-dir");
    std::fs::write(&file, b"x").unwrap();
    match PagedStore::open(&file, Options::default()) {
        Err(Error::Io(e)) => assert_ne!(
            e.kind(),
            std::io::ErrorKind::Other,
            "OS error kind preserved: {e}"
        ),
        other => panic!("expected Io, got {:?}", other.err()),
    }
    std::fs::remove_file(&file).unwrap();
    // Every variant renders a non-empty message.
    for e in [
        Error::Corrupt,
        Error::Bounds,
        Error::Io(std::io::Error::from(std::io::ErrorKind::NotFound)),
    ] {
        assert!(!e.to_string().is_empty());
    }
}
