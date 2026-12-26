//! Dynamic collection of active Nearby peer connection allocators.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use moq_net::bandwidth::Allocator;
use tokio::sync::watch;

/// Read-only view of the active Nearby connection allocators.
#[derive(Clone)]
pub(crate) struct NearbyPeers {
    rx: watch::Receiver<Arc<[Allocator]>>,
}

impl NearbyPeers {
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        let (_tx, rx) = watch::channel(Arc::from([]));
        Self { rx }
    }

    #[allow(dead_code)]
    pub(crate) fn borrow_and_update(&mut self) -> Arc<[Allocator]> {
        self.rx.borrow_and_update().clone()
    }

    #[allow(dead_code)]
    pub(crate) async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        self.rx.changed().await
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.rx.borrow().len()
    }
}

struct State {
    outbound: BTreeMap<String, (u64, Allocator)>,
    inbound: BTreeMap<u64, Allocator>,
    tx: watch::Sender<Arc<[Allocator]>>,
}

impl State {
    fn publish(&self) {
        let allocators: Vec<Allocator> = self
            .outbound
            .values()
            .map(|(_, allocator)| allocator.clone())
            .chain(self.inbound.values().cloned())
            .collect();
        self.tx.send_replace(Arc::from(allocators));
    }
}

/// Session-layer registry of active Nearby outbound and inbound connection allocators.
#[derive(Clone)]
pub(crate) struct NearbyAllocators {
    inner: Arc<Mutex<State>>,
}

impl Default for NearbyAllocators {
    fn default() -> Self {
        let (tx, _rx) = watch::channel(Arc::from([]));
        Self {
            inner: Arc::new(Mutex::new(State {
                outbound: BTreeMap::new(),
                inbound: BTreeMap::new(),
                tx,
            })),
        }
    }
}

impl NearbyAllocators {
    pub(crate) fn subscribe(&self) -> NearbyPeers {
        let state = self.inner.lock().expect("nearby allocators lock poisoned");
        NearbyPeers {
            rx: state.tx.subscribe(),
        }
    }

    /// Register an active outbound connection allocator for `(peer_id, generation)`.
    /// A stale generation cannot replace a newer registered generation.
    pub(crate) fn insert_outbound(
        &self,
        peer_id: String,
        generation: u64,
        allocator: Allocator,
    ) -> AllocatorGuard {
        let mut state = self.inner.lock().expect("nearby allocators lock poisoned");
        if state
            .outbound
            .get(&peer_id)
            .is_some_and(|(current, _)| generation < *current)
        {
            return AllocatorGuard::inert();
        }
        state
            .outbound
            .insert(peer_id.clone(), (generation, allocator));
        state.publish();
        AllocatorGuard {
            inner: Some(self.inner.clone()),
            entry: GuardEntry::Outbound {
                peer_id,
                generation,
            },
        }
    }

    /// Register an active inbound session allocator for `inbound_id`.
    pub(crate) fn insert_inbound(&self, inbound_id: u64, allocator: Allocator) -> AllocatorGuard {
        let mut state = self.inner.lock().expect("nearby allocators lock poisoned");
        state.inbound.insert(inbound_id, allocator);
        state.publish();
        AllocatorGuard {
            inner: Some(self.inner.clone()),
            entry: GuardEntry::Inbound(inbound_id),
        }
    }

    /// Remove an outbound registration only if its generation matches the current entry.
    #[cfg(test)]
    pub(crate) fn remove_outbound(&self, peer_id: &str, generation: u64) {
        remove_outbound(&self.inner, peer_id, generation);
    }

    /// Remove an inbound registration by ID.
    #[cfg(test)]
    pub(crate) fn remove_inbound(&self, inbound_id: u64) {
        remove_inbound(&self.inner, inbound_id);
    }

    /// Clear all active registrations on Nearby shutdown.
    pub(crate) fn clear(&self) {
        let mut state = self.inner.lock().expect("nearby allocators lock poisoned");
        if state.outbound.is_empty() && state.inbound.is_empty() {
            return;
        }
        state.outbound.clear();
        state.inbound.clear();
        state.publish();
    }
}

enum GuardEntry {
    Inert,
    Outbound { peer_id: String, generation: u64 },
    Inbound(u64),
}

/// RAII handle that removes a registered Nearby connection allocator on drop.
pub(crate) struct AllocatorGuard {
    inner: Option<Arc<Mutex<State>>>,
    entry: GuardEntry,
}

impl AllocatorGuard {
    fn inert() -> Self {
        Self {
            inner: None,
            entry: GuardEntry::Inert,
        }
    }
}

impl Drop for AllocatorGuard {
    fn drop(&mut self) {
        let Some(inner) = self.inner.take() else {
            return;
        };
        match &self.entry {
            GuardEntry::Inert => {}
            GuardEntry::Outbound {
                peer_id,
                generation,
            } => remove_outbound(&inner, peer_id, *generation),
            GuardEntry::Inbound(inbound_id) => remove_inbound(&inner, *inbound_id),
        }
    }
}

fn remove_outbound(inner: &Mutex<State>, peer_id: &str, generation: u64) {
    let mut state = inner.lock().expect("nearby allocators lock poisoned");
    if state
        .outbound
        .get(peer_id)
        .is_some_and(|(current, _)| *current == generation)
    {
        state.outbound.remove(peer_id);
        state.publish();
    }
}

fn remove_inbound(inner: &Mutex<State>, inbound_id: u64) {
    let mut state = inner.lock().expect("nearby allocators lock poisoned");
    if state.inbound.remove(&inbound_id).is_some() {
        state.publish();
    }
}
