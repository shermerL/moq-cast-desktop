//! Recovery for a closed, single-use outbound session. The service owns
//! the delay, so discovery and shutdown can retire the dial before it runs.
use std::collections::BTreeMap;
use tokio::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Redials {
    pending: BTreeMap<String, (u64, Instant)>,
}

impl Redials {
    // One bounded dial per established connection. Failed initial handshakes
    // never schedule another attempt. Pace even a peer that closes immediately.
    pub(crate) fn schedule(&mut self, id: &str, generation: u64) {
        let due = Instant::now() + Duration::from_millis(500);
        self.pending.insert(id.to_owned(), (generation, due));
    }

    pub(crate) fn cancel(&mut self, id: &str) {
        self.pending.remove(id);
    }

    pub(crate) async fn next(&mut self) -> (String, u64) {
        let Some((id, &(generation, due))) = self.pending.iter().min_by_key(|(_, (_, due))| *due)
        else {
            return std::future::pending().await;
        };
        tokio::time::sleep_until(due).await;
        let id = id.clone();
        self.pending.remove(&id);
        (id, generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replacement_and_loss_retire_old_retries() {
        let mut redials = Redials::default();
        redials.schedule("lost", 1);
        redials.schedule("active", 2);
        redials.cancel("lost");
        redials.schedule("active", 3);
        assert_eq!(redials.next().await, ("active".to_owned(), 3));
        assert!(redials.pending.is_empty());
    }
}
