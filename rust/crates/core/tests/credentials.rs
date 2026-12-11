use goforbuddy_core::credentials::{CredentialStore, MemoryCredentialStore};

#[test]
fn set_get_roundtrips_and_trims() {
    let mut store = MemoryCredentialStore::default();
    store.set_key("opencode-go", "  abc123 \n").unwrap();
    assert_eq!(store.key("opencode-go").unwrap().as_deref(), Some("abc123"));
}

#[test]
fn empty_key_deletes_instead_of_storing_blank() {
    let mut store = MemoryCredentialStore::default();
    store.set_key("opencode-go", "abc123").unwrap();
    store.set_key("opencode-go", "   ").unwrap();
    assert_eq!(store.key("opencode-go").unwrap(), None);
}

#[test]
fn remove_key_deletes() {
    let mut store = MemoryCredentialStore::default();
    store.set_key("opencode-go", "abc123").unwrap();
    store.remove_key("opencode-go").unwrap();
    assert_eq!(store.key("opencode-go").unwrap(), None);
}

#[test]
fn memory_store_trims_provider_id() {
    let mut store = MemoryCredentialStore::default();
    store.set_key("  opencode-go \n", "  abc123  ").unwrap();
    assert_eq!(
        store.key("\topencode-go").unwrap().as_deref(),
        Some("abc123")
    );
    store.remove_key(" opencode-go ").unwrap();
    assert_eq!(store.key("opencode-go").unwrap(), None);
}

// This requires Windows Credential Manager, so it is cfg-gated on macOS hosts.
#[cfg(windows)]
mod windows {
    use goforbuddy_core::credentials::WindowsCredentialStore;
    use std::process;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::CredentialStore;

    struct CredentialGuard {
        store: WindowsCredentialStore,
        account: String,
    }

    impl CredentialGuard {
        fn new(account: String) -> Self {
            Self {
                store: WindowsCredentialStore::default(),
                account,
            }
        }
    }

    impl Drop for CredentialGuard {
        fn drop(&mut self) {
            let _ = self.store.remove_key(&self.account);
        }
    }

    fn unique_account() -> String {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("w1-05-{}-{nanos}-{sequence}", process::id())
    }

    fn assert_key_matches(
        store: &WindowsCredentialStore,
        provider_id: &str,
        expected: &str,
        context: &str,
    ) {
        assert!(
            store.key(provider_id).unwrap().as_deref() == Some(expected),
            "{context}"
        );
    }

    #[test]
    fn credentials_roundtrip_replace_and_delete() {
        let account = unique_account();
        let padded_account = format!("  {account}\t");
        let mut guard = CredentialGuard::new(account.clone());

        assert!(
            guard.store.key(&account).unwrap().is_none(),
            "new account unexpectedly has a credential"
        );

        guard
            .store
            .set_key(&padded_account, "  first-test-value \n")
            .unwrap();
        assert_key_matches(
            &guard.store,
            &format!("\n{account} "),
            "first-test-value",
            "round-trip key mismatch",
        );

        guard
            .store
            .set_key(&account, "  replacement-test-value  ")
            .unwrap();
        assert_key_matches(
            &guard.store,
            &account,
            "replacement-test-value",
            "replacement key mismatch",
        );

        guard.store.set_key(&account, " \t\n ").unwrap();
        assert!(
            guard.store.key(&account).unwrap().is_none(),
            "blank key did not delete the credential"
        );

        guard
            .store
            .set_key(&account, "explicit-delete-test-value")
            .unwrap();
        guard.store.remove_key(&account).unwrap();
        assert!(
            guard.store.key(&account).unwrap().is_none(),
            "explicit delete did not remove the credential"
        );

        guard.store.remove_key(&account).unwrap();
        guard.store.remove_key(&format!(" {account} ")).unwrap();
    }
}
