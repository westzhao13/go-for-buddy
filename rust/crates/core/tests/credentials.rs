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
