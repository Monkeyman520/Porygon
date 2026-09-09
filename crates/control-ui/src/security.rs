use std::collections::HashMap;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SecurityError {
    #[error("Forbidden: Invalid Host header '{0}', only loopback is permitted")]
    InvalidHost(String),
    #[error("Forbidden: Disallowed Origin header '{0}', cross-origin access is rejected")]
    DisallowedOrigin(String),
    #[error("Unauthorized: Missing or invalid session token")]
    InvalidSessionToken,
    #[error("Forbidden: Missing Origin or Referer header on state-changing request")]
    MissingOriginOrReferer,
}

/// Security context and configuration enforcing loopback confinement, CSRF protection,
/// strict Origin/Host checks, and CSP/framing defense headers (Spec §18, Plan U10).
#[derive(Debug, Clone)]
pub struct SecurityPolicy {
    session_token: String,
    permitted_port: Option<u16>,
}

impl SecurityPolicy {
    pub fn new(session_token: impl Into<String>) -> Self {
        Self {
            session_token: session_token.into(),
            permitted_port: None,
        }
    }

    pub fn with_port(mut self, port: u16) -> Self {
        self.permitted_port = Some(port);
        self
    }

    pub fn session_token(&self) -> &str {
        &self.session_token
    }

    /// Validates request Host header, strictly requiring exact 127.0.0.1 or localhost (with optional permitted port).
    pub fn validate_host(&self, host: &str) -> Result<(), SecurityError> {
        let trimmed = host.trim();
        if trimmed.is_empty() {
            return Err(SecurityError::InvalidHost("empty host header".to_string()));
        }

        let (hostname, port) = match trimmed.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (trimmed, None),
        };

        if hostname != "127.0.0.1" && hostname != "localhost" {
            return Err(SecurityError::InvalidHost(trimmed.to_string()));
        }
        // Unconditionally validate port syntax whenever a port is supplied
        if let Some(p_str) = port {
            let parsed_port = p_str.parse::<u16>().map_err(|_| {
                SecurityError::InvalidHost(format!("Invalid port syntax in host '{trimmed}'"))
            })?;
            if let Some(expected_port) = self.permitted_port {
                if parsed_port != expected_port {
                    return Err(SecurityError::InvalidHost(format!(
                        "Host port {parsed_port} does not match permitted port {expected_port}"
                    )));
                }
            }
        }

        Ok(())
    }

    /// Validates Origin header: must be absent (for direct tool navigation) or strictly exact loopback authority.
    pub fn validate_origin(&self, origin: Option<&str>) -> Result<(), SecurityError> {
        let Some(orig) = origin else {
            return Ok(());
        };

        let trimmed = orig.trim();
        if trimmed.is_empty() {
            return Ok(());
        }

        // Parse scheme and authority exactly: scheme://authority
        let Some((scheme, rest)) = trimmed.split_once("://") else {
            return Err(SecurityError::DisallowedOrigin(orig.to_string()));
        };

        if scheme != "http" && scheme != "https" {
            return Err(SecurityError::DisallowedOrigin(orig.to_string()));
        }

        // The authority part must be strictly 127.0.0.1[:port] or localhost[:port]
        let (host_part, port_part) = match rest.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        };

        // Disallow path/query/fragment inside origin header
        if host_part.contains('/') || host_part.contains('?') || host_part.contains('#') {
            return Err(SecurityError::DisallowedOrigin(orig.to_string()));
        }

        if host_part != "127.0.0.1" && host_part != "localhost" {
            return Err(SecurityError::DisallowedOrigin(orig.to_string()));
        }
        // Unconditionally validate port syntax whenever a port is supplied
        if let Some(p_str) = port_part {
            let parsed_port = p_str.parse::<u16>().map_err(|_| {
                SecurityError::DisallowedOrigin(format!("Invalid port syntax in origin '{orig}'"))
            })?;
            if let Some(expected_port) = self.permitted_port {
                if parsed_port != expected_port {
                    return Err(SecurityError::DisallowedOrigin(format!(
                        "Origin port {parsed_port} does not match permitted port {expected_port}"
                    )));
                }
            }
        }

        Ok(())
    }

    /// Validates CSRF protection for mutating requests (POST/PUT/DELETE):
    /// Requires Host validation, Origin validation, valid X-Session-Token header, and exact loopback Referer if present.
    pub fn validate_request(
        &self,
        method: &str,
        headers: &HashMap<String, String>,
    ) -> Result<(), SecurityError> {
        // 1. Host check is strictly mandatory for all HTTP requests
        let host = headers
            .get("host")
            .ok_or_else(|| SecurityError::InvalidHost("Missing Host header".to_string()))?;
        self.validate_host(host)?;

        // 2. Origin check
        self.validate_origin(headers.get("origin").map(|s| s.as_str()))?;

        // 3. For state-changing methods, verify CSRF token and absence of external Referer
        let is_mutating = matches!(method, "POST" | "PUT" | "DELETE" | "PATCH");
        if is_mutating {
            let token = headers
                .get("x-session-token")
                .map(|s| s.as_str())
                .or_else(|| {
                    headers
                        .get("authorization")
                        .and_then(|a| a.strip_prefix("Bearer "))
                });
            if token != Some(&self.session_token) {
                return Err(SecurityError::InvalidSessionToken);
            }

            if let Some(referer) = headers.get("referer") {
                self.validate_origin(Some(referer))?;
            }
        }

        Ok(())
    }

    /// Produces the strict HTTP security response headers required by Spec §18 and Plan U10:
    /// - Strict Content-Security-Policy: default-src 'self' (blocks inline scripts, external CDNs, eval)
    /// - X-Frame-Options: DENY (clickjacking protection)
    /// - X-Content-Type-Options: nosniff
    /// - Referrer-Policy: no-referrer
    /// - Cache-Control: no-store
    pub fn response_security_headers() -> Vec<(&'static str, &'static str)> {
        vec![
            (
                "Content-Security-Policy",
                "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; object-src 'none'; base-uri 'self'",
            ),
            ("X-Frame-Options", "DENY"),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
            ("Cache-Control", "no-store, no-cache, must-revalidate"),
            ("X-XSS-Protection", "1; mode=block"),
        ]
    }
}
