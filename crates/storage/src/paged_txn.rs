//! Serializable transactions over the page-backed store.
//!
//! Isolation is conservative optimistic validation, not locking (see ADR 0003). A transaction
//! reads one consistent snapshot taken at `begin`. At commit it is accepted only if no other
//! write transaction committed since that snapshot, so committed writers form one total order and
//! each of them saw every earlier one. That rejects write skew and phantoms; it also rejects
//! writers that touched nothing in common (documented, deliberate, tested).
//!
//! The commit epoch is the WAL sequence number of the last committed batch. It is durable, strictly
//! increasing and survives restarts, so there is no second counter that could disagree with the
//! log. A write transaction is applied as ONE `PagedStore::commit` batch, so its rows are atomic
//! and durable together; the secondary key index is updated only after that batch is durable.
//!
//! Lock order, fixed and never reversed: `state` mutex, then the store mutex, then the buffer
//! pool mutex. The store and pool never call back into this module. No lock is held while this
//! module returns to a caller, so a caller can hold any number of open transactions without
//! blocking anyone.
use crate::heap::RecordId;
use crate::paged::{self, Mutation, PagedStore};
use crate::transaction::{CommitError, Record};
use crate::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

struct State {
    next: u64,
    index: BTreeSet<(Vec<u8>, RecordId)>,
}

struct Shared {
    store: PagedStore,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct PagedDatabase(Arc<Shared>);

pub struct PagedTransaction {
    db: PagedDatabase,
    epoch: u64,
    snapshot: BTreeMap<RecordId, Record>,
    writes: BTreeMap<RecordId, Option<Record>>,
}

impl PagedDatabase {
    /// Wrap an open store. The key index is rebuilt from the rows on pages. New record ids start
    /// after the largest live id, so an id freed by deleting the newest row can be reissued after
    /// a restart (never within one process).
    pub fn new(store: PagedStore) -> Result<Self> {
        let rows = store.records()?;
        let mut next = 0u64;
        let mut index = BTreeSet::new();
        for (id, r) in rows {
            next = next.max(id.0.checked_add(1).ok_or(Error::Bounds)?);
            index.insert((r.key, id));
        }
        Ok(Self(Arc::new(Shared {
            store,
            state: Mutex::new(State { next, index }),
        })))
    }

    pub fn store(&self) -> &PagedStore {
        &self.0.store
    }

    fn state(&self) -> Result<std::sync::MutexGuard<'_, State>> {
        self.0.state.lock().map_err(|_| Error::Corrupt)
    }

    pub fn begin(&self) -> Result<PagedTransaction> {
        // Epoch and rows are read under the state lock, and commits hold it from validation
        // through the durable write, so the pair is one committed state.
        let _st = self.state()?;
        let epoch = self.0.store.last_sequence()?;
        let snapshot = self.0.store.records()?.into_iter().collect();
        Ok(PagedTransaction {
            db: self.clone(),
            epoch,
            snapshot,
            writes: BTreeMap::new(),
        })
    }

    /// Ids of committed rows with exactly this key. Fails if the store has failed.
    pub fn lookup(&self, key: &[u8]) -> Result<Vec<RecordId>> {
        let st = self.state()?;
        self.0.store.last_sequence()?;
        Ok(st
            .index
            .range((key.to_vec(), RecordId(0))..=(key.to_vec(), RecordId(u64::MAX)))
            .map(|e| e.1)
            .collect())
    }

    /// The key index must equal the index derived from the rows on pages.
    pub fn verify(&self) -> Result<()> {
        let st = self.state()?;
        let expected: BTreeSet<_> = self
            .0
            .store
            .records()?
            .into_iter()
            .map(|(id, r)| (r.key, id))
            .collect();
        if expected != st.index {
            return Err(Error::Corrupt);
        }
        Ok(())
    }
}

impl PagedTransaction {
    fn check(r: &Record) -> Result<()> {
        if paged::record_fits(r) {
            Ok(())
        } else {
            Err(Error::Bounds)
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn get(&self, id: RecordId) -> Option<&Record> {
        match self.writes.get(&id) {
            Some(r) => r.as_ref(),
            None => self.snapshot.get(&id),
        }
    }

    pub fn insert(&mut self, r: Record) -> Result<RecordId> {
        Self::check(&r)?;
        let mut st = self.db.state()?;
        let id = RecordId(st.next);
        st.next = st.next.checked_add(1).ok_or(Error::Bounds)?;
        self.writes.insert(id, Some(r));
        Ok(id)
    }

    pub fn update(&mut self, id: RecordId, r: Record) -> Result<bool> {
        Self::check(&r)?;
        if self.get(id).is_none() {
            return Ok(false);
        }
        self.writes.insert(id, Some(r));
        Ok(true)
    }

    pub fn delete(&mut self, id: RecordId) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        self.writes.insert(id, None);
        true
    }

    /// Rows with `lo <= key < hi` as this transaction sees them (snapshot plus own writes).
    pub fn range(&self, lo: &[u8], hi: &[u8]) -> Vec<(RecordId, Record)> {
        let mut merged = self.snapshot.clone();
        for (id, r) in &self.writes {
            match r {
                Some(r) => {
                    merged.insert(*id, r.clone());
                }
                None => {
                    merged.remove(id);
                }
            }
        }
        let mut out: Vec<_> = merged
            .into_iter()
            .filter(|(_, r)| r.key.as_slice() >= lo && r.key.as_slice() < hi)
            .collect();
        out.sort_by(|a, b| a.1.key.cmp(&b.1.key).then(a.0.cmp(&b.0)));
        out
    }

    /// Discard everything. Nothing was applied, so there is nothing to undo.
    pub fn rollback(self) {}

    /// Validate, then apply all writes as one durable batch. Returns the new commit epoch, or the
    /// snapshot epoch for a transaction that wrote nothing.
    pub fn commit(self) -> std::result::Result<u64, CommitError> {
        let shared = &self.db.0;
        let mut st = shared.state.lock().map_err(|_| Error::Corrupt)?;
        let mut batch = Vec::new();
        for (id, w) in &self.writes {
            match w {
                Some(r) => batch.push(Mutation::Put(*id, r.clone())),
                // A row created and deleted inside this transaction never existed to others.
                None if self.snapshot.contains_key(id) => batch.push(Mutation::Delete(*id)),
                None => {}
            }
        }
        if batch.is_empty() {
            return Ok(self.epoch);
        }
        if shared.store.last_sequence()? != self.epoch {
            return Err(CommitError::Conflict);
        }
        let epoch = shared.store.commit(batch)?;
        for (id, w) in &self.writes {
            if let Some(old) = self.snapshot.get(id) {
                st.index.remove(&(old.key.clone(), *id));
            }
            if let Some(r) = w {
                st.index.insert((r.key.clone(), *id));
            }
        }
        Ok(epoch)
    }
}
