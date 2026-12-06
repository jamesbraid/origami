//! Per-core memory reservations for Android machine launches.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::android_machines::AndroidHostMemory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Admission {
    pub budget: u64,
    pub required: u64,
    pub allowed: bool,
}

struct Entry {
    id: u64,
    bytes: u64,
    exited: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

#[derive(Default)]
struct State {
    /// Whether the Android launch rules apply: on a phone always, in a test
    /// when the test asks.
    enforced: bool,
    facts: Option<AndroidHostMemory>,
    reservations: HashMap<String, Entry>,
    next_id: u64,
}

#[derive(Clone, Default)]
pub(crate) struct Reservations(Arc<Mutex<State>>);

pub(crate) struct Reservation {
    owner: Reservations,
    key: String,
    id: u64,
}

fn required(nodes: u32, mib: u32) -> u64 {
    u64::from(nodes)
        .saturating_mul(u64::from(mib))
        .saturating_mul(1 << 20)
        .saturating_add(300 << 20)
}

impl State {
    fn admission(&self, exclude: Option<&str>, nodes: u32, mib: u32) -> Admission {
        let reserved = self
            .reservations
            .iter()
            .filter(|(key, _)| Some(key.as_str()) != exclude)
            .fold(0u64, |sum, (_, entry)| sum.saturating_add(entry.bytes));
        let budget = self
            .facts
            .filter(|f| !f.low_memory && f.total_bytes != 0)
            .map_or(0, |f| {
                f.available_bytes
                    .min((f.total_bytes / 2).saturating_sub(reserved))
            });
        let required = required(nodes, mib);
        Admission {
            budget,
            required,
            allowed: required <= budget,
        }
    }
}

impl Reservations {
    pub(crate) fn new(enforced: bool) -> Self {
        Self(Arc::new(Mutex::new(State {
            enforced,
            ..State::default()
        })))
    }

    pub(crate) fn active(&self) -> bool {
        self.0.lock().unwrap().enforced
    }

    /// Whether `engine`'s machines are held to the Android rules; the fake
    /// engine never is.
    pub(crate) fn enforces(&self, engine: &str) -> bool {
        engine != "fake" && self.active()
    }

    pub(crate) fn set_memory(&self, facts: AndroidHostMemory) {
        self.0.lock().unwrap().facts = Some(facts);
    }

    pub(crate) fn memory(&self) -> Option<AndroidHostMemory> {
        self.0.lock().unwrap().facts
    }

    fn reap(&self) {
        let probes: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .reservations
            .iter()
            .filter_map(|(key, entry)| {
                entry
                    .exited
                    .as_ref()
                    .map(|probe| (key.clone(), entry.id, probe.clone()))
            })
            .collect();
        let exited: Vec<_> = probes
            .into_iter()
            .filter_map(|(key, id, probe)| probe().then_some((key, id)))
            .collect();
        let mut state = self.0.lock().unwrap();
        for (key, id) in exited {
            if state
                .reservations
                .get(&key)
                .is_some_and(|entry| entry.id == id)
            {
                state.reservations.remove(&key);
            }
        }
    }

    pub(crate) fn admission(&self, key: Option<&str>, nodes: u32, mib: u32) -> Admission {
        self.reap();
        self.0.lock().unwrap().admission(key, nodes, mib)
    }

    pub(crate) fn reserve(
        &self,
        key: &str,
        nodes: u32,
        mib: u32,
    ) -> Result<Reservation, Admission> {
        self.reap();
        let mut state = self.0.lock().unwrap();
        let admission = state.admission(None, nodes, mib);
        if !admission.allowed || state.reservations.contains_key(key) {
            return Err(Admission {
                allowed: false,
                ..admission
            });
        }
        state.next_id = state
            .next_id
            .checked_add(1)
            .expect("reservation id exhausted");
        let id = state.next_id;
        state.reservations.insert(
            key.to_owned(),
            Entry {
                id,
                bytes: admission.required,
                exited: None,
            },
        );
        Ok(Reservation {
            owner: self.clone(),
            key: key.to_owned(),
            id,
        })
    }
}

impl Reservation {
    pub(crate) fn watch(&self, exited: Arc<dyn Fn() -> bool + Send + Sync>) {
        let mut state = self.owner.0.lock().unwrap();
        if let Some(entry) = state
            .reservations
            .get_mut(&self.key)
            .filter(|entry| entry.id == self.id)
        {
            entry.exited = Some(exited);
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = self.owner.0.lock().unwrap();
        if state
            .reservations
            .get(&self.key)
            .is_some_and(|entry| entry.id == self.id)
        {
            state.reservations.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    const GIB: u64 = 1 << 30;

    #[test]
    fn two_simultaneous_starts_cannot_both_claim_the_last_budget() {
        let pool = Reservations::default();
        pool.set_memory(AndroidHostMemory {
            total_bytes: 4 * GIB,
            available_bytes: 4 * GIB,
            low_memory: false,
        });
        let gate = Arc::new(Barrier::new(3));
        let threads: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|key| {
                let pool = pool.clone();
                let gate = gate.clone();
                std::thread::spawn(move || {
                    gate.wait();
                    let result = pool.reserve(key, 1, 1200);
                    gate.wait();
                    result
                })
            })
            .collect();
        gate.wait();
        gate.wait();
        let leases: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(leases.iter().filter(|result| result.is_ok()).count(), 1);
        drop(leases);
        assert!(pool.reserve("retry", 1, 1200).is_ok());
    }

    #[test]
    fn retained_paused_reservation_and_dropped_cancelled_start_change_budget() {
        let pool = Reservations::default();
        pool.set_memory(AndroidHostMemory {
            total_bytes: 8 * GIB,
            available_bytes: 2 * GIB,
            low_memory: false,
        });
        let paused = pool.reserve("paused", 1, 1300).unwrap();
        assert_eq!(pool.admission(None, 1, 256).budget, 2 * GIB);
        let starting = pool.reserve("starting", 1, 1300).unwrap();
        assert!(!pool.admission(None, 1, 1300).allowed);
        drop(starting);
        assert!(pool.admission(None, 1, 1300).allowed);
        drop(paused);
        assert_eq!(pool.0.lock().unwrap().reservations.len(), 0);
    }

    #[test]
    fn a_duplicate_machine_key_cannot_replace_a_live_reservation() {
        let pool = Reservations::default();
        pool.set_memory(AndroidHostMemory {
            total_bytes: 8 * GIB,
            available_bytes: 8 * GIB,
            low_memory: false,
        });
        let first = pool.reserve("a", 1, 256).unwrap();
        assert!(pool.reserve("a", 1, 64).is_err());
        assert_eq!(
            pool.0.lock().unwrap().reservations["a"].bytes,
            required(1, 256)
        );
        drop(first);
        assert!(pool.reserve("a", 1, 64).is_ok());
    }

    #[test]
    fn exited_session_is_reaped_and_stale_lease_cannot_remove_replacement() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let pool = Reservations::default();
        pool.set_memory(AndroidHostMemory {
            total_bytes: 4 * GIB,
            available_bytes: 4 * GIB,
            low_memory: false,
        });
        let first = pool.reserve("a", 1, 1200).unwrap();
        let exited = Arc::new(AtomicBool::new(false));
        let observed = exited.clone();
        first.watch(Arc::new(move || observed.load(Ordering::Acquire)));
        assert!(pool.reserve("b", 1, 1200).is_err());
        exited.store(true, Ordering::Release);
        let next = pool.reserve("a", 1, 1200).unwrap();
        drop(first);
        assert!(pool.reserve("b", 1, 1200).is_err());
        drop(next);
        assert!(pool.reserve("b", 1, 1200).is_ok());
    }

    #[test]
    fn unavailable_facts_and_low_memory_fail_closed() {
        let pool = Reservations::default();
        assert!(pool.reserve("a", 1, 64).is_err());
        pool.set_memory(AndroidHostMemory {
            total_bytes: 8 * GIB,
            available_bytes: 8 * GIB,
            low_memory: true,
        });
        assert!(pool.reserve("a", 1, 64).is_err());
    }
}
