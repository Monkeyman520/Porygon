#[cfg(unix)]
#[test]
fn test_linux_native_secret_service_two_seed_isolation() {
    use domain::{KeyProvider, ProjectId};
    use platform_fs::PlatformKeyProvider;

    // Check if D-Bus session and secret service daemon can be accessed
    if std::env::var("DBUS_SESSION_BUS_ADDRESS").is_err() {
        eprintln!("Skipping live Secret Service test: DBUS_SESSION_BUS_ADDRESS not set");
        return;
    }

    let seed1 = b"master-seed-service-test-alpha-1";
    let seed2 = b"master-seed-service-test-beta--2";

    // Instantiate two distinct KeyProviders in non-fallback production mode
    let provider1 = PlatformKeyProvider::new_with_policy(seed1, false)
        .expect("Failed to store seed1 into Secret Service");
    let provider2 = PlatformKeyProvider::new_with_policy(seed2, false)
        .expect("Failed to store seed2 into Secret Service");

    let proj = ProjectId::new_v7();

    let key1 = provider1.get_project_key(&proj).unwrap();
    let key2 = provider2.get_project_key(&proj).unwrap();

    // Verify both keys are 32 bytes and strictly distinct (no cross-provider pollution)
    assert_eq!(key1.len(), 32);
    assert_eq!(key2.len(), 32);
    assert_ne!(
        key1, key2,
        "Seed isolation failed: providers returned identical keys"
    );
}
