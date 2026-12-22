use std::sync::Arc;
use std::time::Duration;

use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use async_trait::async_trait;
use tokio::sync::Semaphore;

use poe_queue_application::port::outbound::password_hasher::{
    HashError, PasswordHasher as PasswordHasherTrait,
};

/// Verified when there is no account. Its parameters must stay those of
/// `Argon2::default()`, so it takes as long as a real hash.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// Hashes on the blocking pool, off the threads that serve other requests.
/// How long a request waits for a free slot before it is told to retry.
const SLOT_WAIT: Duration = Duration::from_secs(5);

pub struct Argon2PasswordHasher {
    /// One hash per core at a time: the pool has hundreds of threads, and each
    /// hash takes 19 MiB.
    slots: Arc<Semaphore>,
    slot_wait: Duration,
}

impl Argon2PasswordHasher {
    pub fn new() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        Self::with_slots(cores, SLOT_WAIT)
    }

    fn with_slots(slots: usize, slot_wait: Duration) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(slots)),
            slot_wait,
        }
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, argon2::password_hash::Error> + Send + 'static,
    ) -> Result<T, HashError> {
        let slot = tokio::time::timeout(self.slot_wait, self.slots.clone().acquire_owned())
            .await
            .map_err(|_| HashError::Busy)?
            .map_err(|e| HashError::Failed(e.to_string()))?;
        tokio::task::spawn_blocking(move || {
            // Held here, as the work outlives a caller that goes away.
            let _slot = slot;
            work()
        })
        .await
        .map_err(|e| HashError::Failed(e.to_string()))?
        .map_err(|e| HashError::Failed(e.to_string()))
    }
}

impl Default for Argon2PasswordHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PasswordHasherTrait for Argon2PasswordHasher {
    async fn hash_password(&self, password: &str) -> Result<String, HashError> {
        let password = password.to_string();
        self.run(move || {
            let hash = Argon2::default().hash_password(password.as_bytes())?;
            Ok(hash.to_string())
        })
        .await
    }

    async fn verify_password(&self, password: &str, hash: Option<&str>) -> Result<bool, HashError> {
        let password = password.to_string();
        let known = hash.is_some();
        let hash = hash.unwrap_or(DUMMY_HASH).to_string();
        self.run(move || {
            let hash = PasswordHash::new(&hash)?;
            let matches = Argon2::default()
                .verify_password(password.as_bytes(), &hash)
                .is_ok();
            Ok(known && matches)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD_0_5: &str = "correct horse battery staple";
    const HASH_FROM_ARGON2_0_5: &str = "$argon2id$v=19$m=19456,t=2,p=1$8Hbd9354BFI5ms98VRHiNg$5rVBS8SP1bhkslgnOgWZaLdXmzxunaPMWaay8l/fVSk";

    #[tokio::test]
    async fn verifies_only_the_right_password_of_a_known_account() {
        let hasher = Argon2PasswordHasher::new();
        let hash = hasher.hash_password("password123").await.unwrap();
        let verify = |password, hash| hasher.verify_password(password, hash);
        assert!(verify("password123", Some(&hash)).await.unwrap());
        assert!(!verify("password124", Some(&hash)).await.unwrap());
        assert!(!verify("password123", None).await.unwrap());
    }

    #[tokio::test]
    async fn every_hash_gets_its_own_salt() {
        let hasher = Argon2PasswordHasher::new();
        let first = hasher.hash_password("password123").await.unwrap();
        let second = hasher.hash_password("password123").await.unwrap();
        assert_ne!(first, second);
        for hash in [&first, &second] {
            assert!(
                hasher
                    .verify_password("password123", Some(hash))
                    .await
                    .unwrap()
            );
        }
    }

    #[tokio::test]
    async fn verifies_a_hash_stored_by_argon2_0_5() {
        let hasher = Argon2PasswordHasher::new();
        let stored = Some(HASH_FROM_ARGON2_0_5);
        assert!(hasher.verify_password(PASSWORD_0_5, stored).await.unwrap());
        assert!(
            !hasher
                .verify_password("wrong password", stored)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn waiting_for_a_slot_gives_up() {
        let hasher = Argon2PasswordHasher::with_slots(1, Duration::from_millis(20));
        let _taken = hasher.slots.clone().acquire_owned().await.unwrap();
        let res = hasher.hash_password("password123").await;
        assert!(matches!(res, Err(HashError::Busy)));
    }

    #[tokio::test]
    async fn the_dummy_hash_costs_as_much_as_a_real_one() {
        let real = Argon2PasswordHasher::new()
            .hash_password("password123")
            .await
            .unwrap();
        let real = PasswordHash::new(&real).unwrap();
        let dummy = PasswordHash::new(DUMMY_HASH).unwrap();
        assert_eq!(dummy.algorithm, real.algorithm);
        assert_eq!(dummy.version, real.version);
        assert_eq!(dummy.params, real.params);
        assert_eq!(dummy.hash.unwrap().len(), real.hash.unwrap().len());
    }
}
