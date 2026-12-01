#![allow(unused)]
use control_ui::security::{SecurityError, SecurityPolicy};
use std::collections::HashMap;

#[test]
fn test_security_headers_and_csp_defense() {
    let headers = SecurityPolicy::response_security_headers();
    let header_map: HashMap<&str, &str> = headers.into_iter().collect();

    // Spec §18 / Plan U10 clickjacking and injection defenses
    assert_eq!(header_map.get("X-Frame-Options"), Some(&"DENY"));
    assert_eq!(header_map.get("X-Content-Type-Options"), Some(&"nosniff"));
    assert_eq!(header_map.get("Referrer-Policy"), Some(&"no-referrer"));
    assert!(
        header_map
            .get("Content-Security-Policy")
            .unwrap()
            .contains("default-src 'self'")
    );
    assert!(
        header_map
            .get("Content-Security-Policy")
            .unwrap()
            .contains("frame-ancestors 'none'")
    );
}

#[test]
fn test_host_header_validation_strict_loopback() {
    let policy = SecurityPolicy::new("sec-token-12345").with_port(8080);

    // 1. Valid exact loopback host
    assert!(policy.validate_host("127.0.0.1:8080").is_ok());
    assert!(policy.validate_host("localhost:8080").is_ok());
    assert!(policy.validate_host("127.0.0.1").is_ok());
    assert!(policy.validate_host("localhost").is_ok());

    // 2. Acceptance criterion 4: Non-loopback Host header is immediately rejected
    assert!(matches!(
        policy.validate_host("evil.com:8080"),
        Err(SecurityError::InvalidHost(_))
    ));
    assert!(matches!(
        policy.validate_host("192.168.1.10:8080"),
        Err(SecurityError::InvalidHost(_))
    ));
    assert!(matches!(
        policy.validate_host("localhost.attacker.com:8080"),
        Err(SecurityError::InvalidHost(_))
    ));
    assert!(matches!(
        policy.validate_host(""),
        Err(SecurityError::InvalidHost(_))
    ));
    assert!(matches!(
        policy.validate_host("127.0.0.1:9999"),
        Err(SecurityError::InvalidHost(_))
    )); // Mismatched port
}

#[test]
fn test_origin_header_validation_cross_origin_rejection() {
    let policy = SecurityPolicy::new("sec-token-12345").with_port(8080);

    // 1. Valid loopback origins
    assert!(
        policy
            .validate_origin(Some("http://127.0.0.1:8080"))
            .is_ok()
    );
    assert!(
        policy
            .validate_origin(Some("http://localhost:8080"))
            .is_ok()
    );

    // Adversarial port tests without configured permitted_port (unconditional validation)
    let policy_no_port = SecurityPolicy::new("sec-token-12345");
    assert!(policy_no_port.validate_host("localhost:8080").is_ok());
    assert!(matches!(
        policy_no_port.validate_host("localhost:evil"),
        Err(SecurityError::InvalidHost(_))
    ));
    assert!(matches!(
        policy_no_port.validate_host("localhost:"),
        Err(SecurityError::InvalidHost(_))
    ));
    assert!(matches!(
        policy_no_port.validate_host("localhost:99999"),
        Err(SecurityError::InvalidHost(_))
    ));
    assert!(matches!(
        policy_no_port.validate_host("127.0.0.1:abc"),
        Err(SecurityError::InvalidHost(_))
    ));
    assert!(policy.validate_origin(None).is_ok());

    // 2. Acceptance criterion 4: External web origins rejected
    assert!(matches!(
        policy.validate_origin(Some("https://malicious-website.com")),
        Err(SecurityError::DisallowedOrigin(_))
    ));
    assert!(matches!(
        policy.validate_origin(Some("http://localhost.attacker.com")),
        Err(SecurityError::DisallowedOrigin(_))
    ));
    assert!(matches!(
        policy.validate_origin(Some("http://127.0.0.1.evil.com:8080")),
        Err(SecurityError::DisallowedOrigin(_))
    ));
}

#[test]
fn test_csrf_session_token_validation_for_mutating_requests() {
    let policy = SecurityPolicy::new("secret-csrf-token-999").with_port(8080);

    // Mutating request without token -> Rejected (Unauthorized / 401)
    let mut headers = HashMap::new();
    headers.insert("host".to_string(), "127.0.0.1:8080".to_string());
    headers.insert("origin".to_string(), "http://127.0.0.1:8080".to_string());

    let err_no_token = policy.validate_request("POST", &headers);
    assert!(matches!(
        err_no_token,
        Err(SecurityError::InvalidSessionToken)
    ));

    // Mutating request with invalid token -> Rejected
    headers.insert("x-session-token".to_string(), "wrong-token".to_string());
    let err_wrong_token = policy.validate_request("POST", &headers);
    assert!(matches!(
        err_wrong_token,
        Err(SecurityError::InvalidSessionToken)
    ));

    // Mutating request with valid token -> Accepted

    // Adversarial origin port tests without configured permitted_port (unconditional validation)
    let policy_no_port = SecurityPolicy::new("sec-token-12345");
    assert!(
        policy_no_port
            .validate_origin(Some("http://localhost:8080"))
            .is_ok()
    );
    assert!(matches!(
        policy_no_port.validate_origin(Some("http://localhost:evil")),
        Err(SecurityError::DisallowedOrigin(_))
    ));
    assert!(matches!(
        policy_no_port.validate_origin(Some("http://localhost:")),
        Err(SecurityError::DisallowedOrigin(_))
    ));
    assert!(matches!(
        policy_no_port.validate_origin(Some("http://127.0.0.1:99999")),
        Err(SecurityError::DisallowedOrigin(_))
    ));
    assert!(matches!(
        policy_no_port.validate_origin(Some("http://127.0.0.1:bad")),
        Err(SecurityError::DisallowedOrigin(_))
    ));
    headers.insert(
        "x-session-token".to_string(),
        "secret-csrf-token-999".to_string(),
    );
    assert!(policy.validate_request("POST", &headers).is_ok());

    // Mutating request from external Referer -> Rejected
    headers.insert(
        "referer".to_string(),
        "https://evil.com/exploit".to_string(),
    );
    let err_evil_referer = policy.validate_request("POST", &headers);
    assert!(matches!(
        err_evil_referer,
        Err(SecurityError::DisallowedOrigin(_))
    ));
}
