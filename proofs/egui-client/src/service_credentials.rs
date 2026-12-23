//! Bounded background worker for OS credential-store operations (1.0.13).
//!
//! Keeps synchronous keyring calls (`open`, `get`, `set`, `delete`) off the UI
//! thread while enforcing generation-based stale-reply rejection, zeroized
//! secrets, and redacted error text.

use std::fmt;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;

use kattri_platform::{CredentialKey, CredentialStore, OsCredentialStore, Secret};
use zeroize::Zeroizing;

/// Upper bound on queued credential operations so repeated clicks cannot grow
/// memory without bound.
pub(crate) const MAX_CREDENTIAL_QUEUE: usize = 8;

/// Trait boundary so tests can drive the worker with an in-memory double.
pub(crate) trait CredentialBackend: Send + 'static {
    fn get(&mut self, key: &CredentialKey) -> Result<Option<Secret>, &'static str>;
    fn set(&mut self, key: &CredentialKey, secret: Secret) -> Result<(), &'static str>;
    fn delete(&mut self, key: &CredentialKey) -> Result<bool, &'static str>;
}

/// Production backend backed by [`OsCredentialStore`]. Opens lazily on the
/// worker thread so UI startup never blocks on the OS keyring.
#[derive(Default)]
struct OsCredentialBackend {
    store: Option<OsCredentialStore>,
}

impl OsCredentialBackend {
    fn store_mut(&mut self) -> Result<&mut OsCredentialStore, &'static str> {
        if self.store.is_none() {
            let store =
                OsCredentialStore::open().map_err(|_| "OS credential store is unavailable.")?;
            self.store = Some(store);
        }
        self.store
            .as_mut()
            .ok_or("OS credential store is unavailable.")
    }
}

impl CredentialBackend for OsCredentialBackend {
    fn get(&mut self, key: &CredentialKey) -> Result<Option<Secret>, &'static str> {
        self.store_mut()?
            .get(key)
            .map_err(|_| "Could not read API key from the OS credential store.")
    }

    fn set(&mut self, key: &CredentialKey, secret: Secret) -> Result<(), &'static str> {
        self.store_mut()?
            .set(key, secret)
            .map_err(|_| "Could not store the API key in the OS credential store.")
    }

    fn delete(&mut self, key: &CredentialKey) -> Result<bool, &'static str> {
        self.store_mut()?
            .delete(key)
            .map_err(|_| "Could not remove the API key from the OS credential store.")
    }
}

/// A queued keyring command carrying the caller's request ID and generation.
pub(crate) enum CredentialCommand {
    Get {
        request_id: u64,
        generation: u64,
        key: CredentialKey,
    },
    Set {
        request_id: u64,
        generation: u64,
        key: CredentialKey,
        secret: Zeroizing<String>,
    },
    Delete {
        request_id: u64,
        generation: u64,
        key: CredentialKey,
    },
}

impl fmt::Debug for CredentialCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Get {
                request_id,
                generation,
                key,
            } => f
                .debug_struct("Get")
                .field("request_id", request_id)
                .field("generation", generation)
                .field("service", &key.service)
                .field("account", &"<redacted>")
                .finish(),
            Self::Set {
                request_id,
                generation,
                key,
                secret: _,
            } => f
                .debug_struct("Set")
                .field("request_id", request_id)
                .field("generation", generation)
                .field("service", &key.service)
                .field("account", &"<redacted>")
                .field("secret", &"<redacted>")
                .finish(),
            Self::Delete {
                request_id,
                generation,
                key,
            } => f
                .debug_struct("Delete")
                .field("request_id", request_id)
                .field("generation", generation)
                .field("service", &key.service)
                .field("account", &"<redacted>")
                .finish(),
        }
    }
}

/// Result delivered back to the UI thread without blocking.
pub(crate) enum CredentialEvent {
    Loaded {
        request_id: u64,
        generation: u64,
        account: String,
        result: Result<Option<Zeroizing<String>>, &'static str>,
    },
    Saved {
        request_id: u64,
        generation: u64,
        account: String,
        result: Result<(), &'static str>,
    },
    Deleted {
        request_id: u64,
        generation: u64,
        account: String,
        result: Result<bool, &'static str>,
    },
}

impl fmt::Debug for CredentialEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Loaded {
                request_id,
                generation,
                account: _,
                result,
            } => f
                .debug_struct("Loaded")
                .field("request_id", request_id)
                .field("generation", generation)
                .field("account", &"<redacted>")
                .field(
                    "result",
                    &result
                        .as_ref()
                        .map(|opt| opt.as_ref().map(|_| "<redacted>")),
                )
                .finish(),
            Self::Saved {
                request_id,
                generation,
                account: _,
                result,
            } => f
                .debug_struct("Saved")
                .field("request_id", request_id)
                .field("generation", generation)
                .field("account", &"<redacted>")
                .field("result", result)
                .finish(),
            Self::Deleted {
                request_id,
                generation,
                account: _,
                result,
            } => f
                .debug_struct("Deleted")
                .field("request_id", request_id)
                .field("generation", generation)
                .field("account", &"<redacted>")
                .field("result", result)
                .finish(),
        }
    }
}

impl CredentialEvent {
    pub(crate) fn generation(&self) -> u64 {
        match self {
            Self::Loaded { generation, .. }
            | Self::Saved { generation, .. }
            | Self::Deleted { generation, .. } => *generation,
        }
    }
}

/// Non-blocking handle owned by the app thread.
pub(crate) struct ServiceCredentialWorker {
    tx: SyncSender<CredentialCommand>,
    rx: Receiver<CredentialEvent>,
}

impl ServiceCredentialWorker {
    /// Start the production worker using the OS keyring backend.
    pub(crate) fn spawn_os() -> Option<Self> {
        Self::spawn_with(OsCredentialBackend::default())
    }

    /// Start a worker with a custom backend (used by unit tests).
    pub(crate) fn spawn_with<B: CredentialBackend>(mut backend: B) -> Option<Self> {
        let (cmd_tx, cmd_rx) = mpsc::sync_channel::<CredentialCommand>(MAX_CREDENTIAL_QUEUE);
        let (evt_tx, evt_rx) = mpsc::sync_channel::<CredentialEvent>(MAX_CREDENTIAL_QUEUE);
        thread::Builder::new()
            .name("kattri-cred-worker".to_owned())
            .spawn(move || {
                while let Ok(command) = cmd_rx.recv() {
                    let event = match command {
                        CredentialCommand::Get {
                            request_id,
                            generation,
                            key,
                        } => {
                            let result = backend.get(&key).map(|opt| {
                                opt.and_then(|secret| {
                                    String::from_utf8(secret.expose().to_vec())
                                        .ok()
                                        .map(Zeroizing::new)
                                })
                            });
                            CredentialEvent::Loaded {
                                request_id,
                                generation,
                                account: key.account,
                                result,
                            }
                        }
                        CredentialCommand::Set {
                            request_id,
                            generation,
                            key,
                            secret,
                        } => {
                            let trimmed = secret.trim().as_bytes().to_vec();
                            let result = backend.set(&key, Secret::new(trimmed));
                            CredentialEvent::Saved {
                                request_id,
                                generation,
                                account: key.account,
                                result,
                            }
                        }
                        CredentialCommand::Delete {
                            request_id,
                            generation,
                            key,
                        } => {
                            let result = backend.delete(&key);
                            CredentialEvent::Deleted {
                                request_id,
                                generation,
                                account: key.account,
                                result,
                            }
                        }
                    };
                    if evt_tx.send(event).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            tx: cmd_tx,
            rx: evt_rx,
        })
    }

    /// Enqueue a command without blocking the UI thread.
    pub(crate) fn submit(&self, command: CredentialCommand) -> Result<(), &'static str> {
        self.tx
            .try_send(command)
            .map_err(|_| "Credential operation queue is busy; try again.")
    }

    /// Non-blocking receive of the next completed event, if any.
    pub(crate) fn try_recv(&self) -> Option<CredentialEvent> {
        self.rx.try_recv().ok()
    }

    /// Receive the next completed event if its generation matches `current_generation`.
    /// Stale completions from an older profile or connection generation are dropped.
    #[cfg(test)]
    pub(crate) fn poll_matching(&self, current_generation: u64) -> Option<CredentialEvent> {
        loop {
            match self.try_recv() {
                Some(event) if event.generation() == current_generation => return Some(event),
                Some(_) => continue,
                None => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    struct FakeBackend {
        entries: HashMap<CredentialKey, Secret>,
        fail_set: bool,
        fail_delete: bool,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                entries: HashMap::new(),
                fail_set: false,
                fail_delete: false,
            }
        }
    }

    impl CredentialBackend for FakeBackend {
        fn get(&mut self, key: &CredentialKey) -> Result<Option<Secret>, &'static str> {
            Ok(self.entries.get(key).cloned())
        }

        fn set(&mut self, key: &CredentialKey, secret: Secret) -> Result<(), &'static str> {
            if self.fail_set {
                return Err("Could not store the API key in the OS credential store.");
            }
            self.entries.insert(key.clone(), secret);
            Ok(())
        }

        fn delete(&mut self, key: &CredentialKey) -> Result<bool, &'static str> {
            if self.fail_delete {
                return Err("Could not remove the API key from the OS credential store.");
            }
            Ok(self.entries.remove(key).is_some())
        }
    }

    fn key(account: &str) -> CredentialKey {
        CredentialKey {
            service: "jellyfin-kattri.test".to_owned(),
            account: account.to_owned(),
        }
    }

    fn wait_event(worker: &ServiceCredentialWorker, generation: u64) -> Option<CredentialEvent> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Some(event) = worker.poll_matching(generation) {
                return Some(event);
            }
            std::thread::yield_now();
        }
        None
    }

    #[test]
    fn set_get_delete_round_trip_on_background_worker() {
        let worker = ServiceCredentialWorker::spawn_with(FakeBackend::new()).expect("worker");
        let k = key("profile-uuid:seerr:http://127.0.0.1:5055");

        worker
            .submit(CredentialCommand::Set {
                request_id: 1,
                generation: 10,
                key: k.clone(),
                secret: Zeroizing::new("fixture-secret".to_owned()),
            })
            .expect("submit set");
        assert!(matches!(
            wait_event(&worker, 10),
            Some(CredentialEvent::Saved {
                request_id: 1,
                result: Ok(()),
                ..
            })
        ));

        worker
            .submit(CredentialCommand::Get {
                request_id: 2,
                generation: 10,
                key: k.clone(),
            })
            .expect("submit get");
        assert!(matches!(
            wait_event(&worker, 10),
            Some(CredentialEvent::Loaded {
                request_id: 2,
                result: Ok(Some(ref val)),
                ..
            }) if val.as_str() == "fixture-secret"
        ));

        worker
            .submit(CredentialCommand::Delete {
                request_id: 3,
                generation: 10,
                key: k,
            })
            .expect("submit delete");
        assert!(matches!(
            wait_event(&worker, 10),
            Some(CredentialEvent::Deleted {
                request_id: 3,
                result: Ok(true),
                ..
            })
        ));
    }

    #[test]
    fn stale_completion_from_old_generation_is_dropped() {
        let worker = ServiceCredentialWorker::spawn_with(FakeBackend::new()).expect("worker");
        let k = key("old-profile:seerr:http://127.0.0.1:5055");

        worker
            .submit(CredentialCommand::Set {
                request_id: 1,
                generation: 1,
                key: k,
                secret: Zeroizing::new("secret".to_owned()),
            })
            .expect("submit");
        std::thread::sleep(Duration::from_millis(50));
        assert!(worker.poll_matching(2).is_none());
    }

    #[test]
    fn backend_failures_return_redacted_errors() {
        let mut backend = FakeBackend::new();
        backend.fail_set = true;
        backend.fail_delete = true;
        let worker = ServiceCredentialWorker::spawn_with(backend).expect("worker");
        let k = key("p:radarr:http://127.0.0.1:7878");

        worker
            .submit(CredentialCommand::Set {
                request_id: 1,
                generation: 5,
                key: k.clone(),
                secret: Zeroizing::new("super-secret-value".to_owned()),
            })
            .expect("submit set");
        let Some(CredentialEvent::Saved {
            result: Err(msg), ..
        }) = wait_event(&worker, 5)
        else {
            panic!("expected set error");
        };
        assert!(!msg.contains("super-secret-value"));
        assert!(!msg.contains("127.0.0.1"));

        worker
            .submit(CredentialCommand::Delete {
                request_id: 2,
                generation: 5,
                key: k,
            })
            .expect("submit delete");
        let Some(CredentialEvent::Deleted {
            result: Err(msg), ..
        }) = wait_event(&worker, 5)
        else {
            panic!("expected delete error");
        };
        assert!(!msg.contains("127.0.0.1"));
    }

    #[test]
    fn debug_formatting_redacts_accounts_and_secrets() {
        let secret = "top-secret-token-value";
        let account = "profile-uuid:seerr:http://127.0.0.1:5055";
        let cmd = CredentialCommand::Set {
            request_id: 7,
            generation: 3,
            key: key(account),
            secret: Zeroizing::new(secret.to_owned()),
        };
        let cmd_dbg = format!("{cmd:?}");
        assert!(!cmd_dbg.contains(secret));
        assert!(!cmd_dbg.contains(account));

        let evt = CredentialEvent::Loaded {
            request_id: 7,
            generation: 3,
            account: account.to_owned(),
            result: Ok(Some(Zeroizing::new(secret.to_owned()))),
        };
        let evt_dbg = format!("{evt:?}");
        assert!(!evt_dbg.contains(secret));
        assert!(!evt_dbg.contains(account));
    }

    #[test]
    fn worker_queue_is_bounded_and_nonblocking() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        struct BlockingBackend {
            release_rx: Receiver<()>,
            entered_tx: mpsc::Sender<()>,
            entered: bool,
        }
        impl CredentialBackend for BlockingBackend {
            fn get(&mut self, _key: &CredentialKey) -> Result<Option<Secret>, &'static str> {
                if !self.entered {
                    self.entered = true;
                    let _ = self.entered_tx.send(());
                    let _ = self.release_rx.recv();
                }
                Ok(None)
            }
            fn set(&mut self, _key: &CredentialKey, _secret: Secret) -> Result<(), &'static str> {
                Ok(())
            }
            fn delete(&mut self, _key: &CredentialKey) -> Result<bool, &'static str> {
                Ok(false)
            }
        }
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let worker = ServiceCredentialWorker::spawn_with(BlockingBackend {
            release_rx,
            entered_tx,
            entered: false,
        })
        .expect("worker");

        worker
            .submit(CredentialCommand::Get {
                request_id: 0,
                generation: 1,
                key: key("p:seerr:http://127.0.0.1:5055"),
            })
            .expect("first submit");
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker entered");

        for i in 1..=MAX_CREDENTIAL_QUEUE {
            worker
                .submit(CredentialCommand::Get {
                    request_id: i as u64,
                    generation: 1,
                    key: key("p:seerr:http://127.0.0.1:5055"),
                })
                .expect("queue slot available");
        }
        let err = worker
            .submit(CredentialCommand::Get {
                request_id: (MAX_CREDENTIAL_QUEUE + 1) as u64,
                generation: 1,
                key: key("p:seerr:http://127.0.0.1:5055"),
            })
            .expect_err("queue must reject beyond capacity");
        assert!(err.contains("busy"));

        let _ = release_tx.send(());
    }
}
