use domain::{KeyProvider, ProjectId};
use platform_fs::{
    LocalOsIdentityProvider, OsIdentityProvider, PlatformKeyProvider, SeedKeyProvider,
    get_current_process_identity,
};
use policy::RoleAudience;

#[test]
fn test_seed_key_provider_derivation_deterministic() {
    let seed = b"my-master-platform-seed-key-123";
    let provider = SeedKeyProvider::new(seed.to_vec());

    let proj1 = ProjectId::new_v7();
    let proj2 = ProjectId::new_v7();

    let key1a = provider.get_project_key(&proj1).unwrap();
    let key1b = provider.get_project_key(&proj1).unwrap();
    let key2 = provider.get_project_key(&proj2).unwrap();

    // Same project produces identical deterministic 32-byte key
    assert_eq!(key1a, key1b);
    assert_eq!(key1a.len(), 32);

    // Different projects produce different keys
    assert_ne!(key1a, key2);
}

#[test]
fn test_platform_key_provider_dpapi_or_native_keyring() {
    let raw_seed = b"super-confidential-user-logon-seed-32!";
    let provider = PlatformKeyProvider::new(raw_seed).expect("PlatformKeyProvider::new failed");

    let proj = ProjectId::new_v7();
    let key_a = provider.get_project_key(&proj).unwrap();
    let key_b = provider.get_project_key(&proj).unwrap();

    assert_eq!(key_a, key_b);
    assert_eq!(key_a.len(), 32);

    #[cfg(windows)]
    {
        // Direct test of DPAPI CryptProtectData / CryptUnprotectData roundtrip
        use platform_fs::dpapi;
        let secret = b"sensitive DPAPI payload";
        let encrypted = dpapi::protect_data(secret).expect("CryptProtectData failed");
        assert_ne!(encrypted, secret);
        let decrypted = dpapi::unprotect_data(&encrypted).expect("CryptUnprotectData failed");
        assert_eq!(decrypted, secret);
    }
}

#[test]
fn test_platform_key_provider_unix_fail_closed_without_secret_service() {
    #[cfg(not(windows))]
    {
        let raw_seed = b"production-attempt-seed-bytes";
        // In production mode (allow_insecure_fallback = false), constructor strictly fails closed
        let res = PlatformKeyProvider::new_with_policy(raw_seed, false);
        assert!(res.is_err(), "Must fail-closed without Secret Service daemon");
        match res.err().unwrap() {
            domain::PortError::Crypto(msg) => {
                assert!(msg.contains("Secret Service"));
            }
            other => panic!("Expected PortError::Crypto, got {:?}", other),
        }
    }
}

#[test]
fn test_local_os_identity_provider_audience_separation() {
    let id_provider = LocalOsIdentityProvider;
    let my_real_identity =
        get_current_process_identity().expect("Failed to obtain current OS user identity");

    // Real identity length check (valid hex hash on Windows, numeric UID string on Unix)
    assert!(!my_real_identity.is_empty());

    // Caller using matching real OS token/UID on Agent endpoint gets RoleAudience::Agent
    let agent_peer = id_provider
        .authenticate_caller(&my_real_identity, false)
        .unwrap();
    assert_eq!(agent_peer.audience, RoleAudience::Agent);
    assert!(agent_peer.is_same_user);

    // Caller using matching real OS token/UID on Control endpoint gets RoleAudience::TrustedControl
    let control_peer = id_provider
        .authenticate_caller(&my_real_identity, true)
        .unwrap();
    assert_eq!(control_peer.audience, RoleAudience::TrustedControl);
    assert!(control_peer.is_same_user);

    // Mismatched / unauthorized cross-user identity string is rejected (returns None)
    let foreign_identity = format!("{}-foreign-actor", my_real_identity);
    assert!(
        id_provider
            .authenticate_caller(&foreign_identity, false)
            .is_none()
    );
    assert!(
        id_provider
            .authenticate_caller(&foreign_identity, true)
            .is_none()
    );
}
