//! Building the HTTP client that dials out, from [`UpstreamTlsPolicy`].
//!
//! One place owns this because the verification mode must be the same for every consumer of the
//! outbound client, and because "which roots are trusted" is a security property: a second builder
//! that defaulted to native roots would quietly undo a deployment's custom CA.

use crate::proxy::http_utils::HttpsClient;
use hyper_rustls::ConfigBuilderExt;
use hyper_util::client::legacy::Client;
use relay_core_api::policy::{ClientCertRule, UpstreamTlsPolicy, UpstreamTlsVerification};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Match an outbound target `host` (without IPv6 brackets) against a `ClientCertRule::host`
/// pattern (`"*"`, `"*.example.com"`, or exact case-insensitive host/IP).
pub(crate) fn host_matches_pattern(pattern: &str, host: &str) -> bool {
    let pat = pattern
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(pattern.trim())
        .to_ascii_lowercase();
    let target = host
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host.trim())
        .to_ascii_lowercase();

    if pat.is_empty() || target.is_empty() {
        return false;
    }
    if pat == "*" {
        return true;
    }
    if let Some(suffix) = pat.strip_prefix("*.") {
        // Standard TLS wildcard: `*.example.com` matches `api.example.com` and
        // `a.b.example.com`, but not bare `example.com`.
        target.len() > suffix.len() + 1
            && target.ends_with(suffix)
            && target.as_bytes()[target.len() - suffix.len() - 1] == b'.'
    } else {
        pat == target
    }
}

/// Build the client every outbound HTTPS/TLS connection goes through.
///
/// Fails instead of falling back: a custom CA bundle or mTLS client certificate that cannot be
/// read is an operator error, and substituting the native roots or dropping client auth would make
/// the proxy appear to work while speaking with different TLS identity/trust than the policy says.
pub fn build_upstream_client(policy: &UpstreamTlsPolicy) -> Result<HttpsClient, String> {
    build_upstream_client_with_key_log(policy, None)
}

/// Build the outbound HTTPS client with an optional opt-in TLS key log file (`SSLKEYLOGFILE`).
pub fn build_upstream_client_with_key_log(
    policy: &UpstreamTlsPolicy,
    key_log_path: Option<&Path>,
) -> Result<HttpsClient, String> {
    let key_log = crate::tls::key_log_for_path(key_log_path);
    let mut default_config = build_client_config(policy)?;
    if let Some(ref kl) = key_log {
        default_config.key_log = kl.clone();
    }
    // The direct transport speaks either version; the negotiated ALPN is what decides how the
    // connection is driven. Connectors that hardcode an HTTP/1.1 handshake must not advertise h2.
    default_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    let mut per_host = Vec::with_capacity(policy.client_certs.len());
    for rule in &policy.client_certs {
        let mut cfg = build_client_config_with_auth(policy, Some(rule))?;
        if let Some(ref kl) = key_log {
            cfg.key_log = kl.clone();
        }
        cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        per_host.push((rule.host.clone(), cfg));
    }

    let transport = if per_host.is_empty() {
        crate::proxy::outbound_client::TlsTransport::new(default_config)
    } else {
        crate::proxy::outbound_client::TlsTransport::with_per_host(default_config, per_host)
    };

    Ok(Client::builder(hyper_util::rt::TokioExecutor::new())
        .timer(hyper_util::rt::TokioTimer::new())
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(32)
        .http2_initial_stream_window_size(2 * 1024 * 1024)
        .http2_initial_connection_window_size(4 * 1024 * 1024)
        .http2_keep_alive_interval(Duration::from_secs(20))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .build(transport))
}

/// The TLS configuration itself, for callers that make their own connector.
///
/// The HTTPS upstream-proxy connector needs the same trust decisions as the direct client: an
/// internal CA or an explicit insecure mode must not stop at the target and silently not apply to
/// the proxy in front of it. One function therefore owns the decision for both.
pub fn build_client_config(policy: &UpstreamTlsPolicy) -> Result<ClientConfig, String> {
    build_client_config_with_auth(policy, None)
}

/// Build a [`ClientConfig`] honoring both `policy.verification` and the first matching
/// `policy.client_certs` rule for `host` (if any).
pub fn build_client_config_for_host(
    policy: &UpstreamTlsPolicy,
    host: &str,
) -> Result<ClientConfig, String> {
    let matched = policy
        .client_certs
        .iter()
        .find(|rule| host_matches_pattern(&rule.host, host));
    build_client_config_with_auth(policy, matched)
}

fn build_client_config_with_auth(
    policy: &UpstreamTlsPolicy,
    client_cert: Option<&ClientCertRule>,
) -> Result<ClientConfig, String> {
    validate_verification(&policy.verification)?;

    let client_identity = match client_cert {
        Some(rule) => Some(load_client_identity(rule)?),
        None => None,
    };

    let provider = crate::tls::default_crypto_provider();
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("could not configure TLS protocol versions: {e}"))?;

    let config = match &policy.verification {
        UpstreamTlsVerification::NativeRoots => {
            let wants_auth = builder
                .with_native_roots()
                .map_err(|e| format!("could not load the native trust store: {e}"))?;
            apply_client_auth(wants_auth, client_identity)?
        }
        UpstreamTlsVerification::CustomCa { path } => {
            let wants_auth = builder.with_root_certificates(load_custom_ca(path)?);
            apply_client_auth(wants_auth, client_identity)?
        }
        UpstreamTlsVerification::Insecure { reason } => {
            if client_cert.is_none() {
                tracing::warn!(
                    reason = %reason,
                    "upstream certificate verification is DISABLED; this engine will accept any \
                     certificate presented by a target or by an HTTPS parent proxy"
                );
            }
            let wants_auth = builder.with_root_certificates(RootCertStore::empty());
            let mut config = apply_client_auth(wants_auth, client_identity)?;
            config
                .dangerous()
                .set_certificate_verifier(Arc::new(AcceptAnyCertificate));
            config
        }
    };
    Ok(config)
}

fn apply_client_auth(
    wants_auth: rustls::ConfigBuilder<ClientConfig, rustls::client::WantsClientCert>,
    client_identity: Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>,
) -> Result<ClientConfig, String> {
    match client_identity {
        Some((certs, key)) => wants_auth
            .with_client_auth_cert(certs, key)
            .map_err(|e| format!("invalid mTLS client certificate/key pair: {e}")),
        None => Ok(wants_auth.with_no_client_auth()),
    }
}

/// Check a policy without building a client.
///
/// The runtime rejects a policy it cannot honour **before** storing it. That ordering matters when
/// an operator tightens verification or adds mTLS credentials: if a PEM file is unreadable and the
/// policy were stored anyway, the API would report the new policy while the running client kept
/// the previous settings.
pub fn validate(policy: &UpstreamTlsPolicy) -> Result<(), String> {
    validate_verification(&policy.verification)?;
    for rule in &policy.client_certs {
        // Build with auth to validate both PEM readability and cert/key cryptographic match.
        let (certs, key) = load_client_identity(rule)?;
        let provider = crate::tls::default_crypto_provider();
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("could not configure TLS protocol versions: {e}"))?
            .with_root_certificates(RootCertStore::empty())
            .with_client_auth_cert(certs, key)
            .map_err(|e| format!("invalid mTLS client cert/key for host '{}': {e}", rule.host))?;
    }
    Ok(())
}

fn validate_verification(verification: &UpstreamTlsVerification) -> Result<(), String> {
    match verification {
        UpstreamTlsVerification::NativeRoots => Ok(()),
        UpstreamTlsVerification::CustomCa { path } => load_custom_ca(path).map(|_| ()),
        UpstreamTlsVerification::Insecure { reason } => {
            if reason.trim().is_empty() {
                Err(
                    "insecure upstream verification requires a non-empty reason; refusing to \
                     disable certificate checking silently"
                        .to_string(),
                )
            } else {
                Ok(())
            }
        }
    }
}

fn load_client_identity(
    rule: &ClientCertRule,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    if rule.host.trim().is_empty() {
        return Err("mTLS client_certs rule requires a non-empty host pattern".to_string());
    }
    let certs = load_pem_certs(&rule.cert_path, "mTLS client certificate")?;
    let key_pem = std::fs::read(&rule.key_path).map_err(|e| {
        format!(
            "could not read mTLS client private key {} for host '{}': {e}",
            rule.key_path.display(),
            rule.host
        )
    })?;
    let key = PrivateKeyDer::from_pem_slice(&key_pem).map_err(|e| {
        format!(
            "{} is not a valid PEM private key for host '{}': {e}",
            rule.key_path.display(),
            rule.host
        )
    })?;
    Ok((certs, key))
}

fn load_pem_certs(path: &Path, label: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let pem = std::fs::read(path)
        .map_err(|e| format!("could not read {label} {}: {e}", path.display()))?;
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{} is not a PEM certificate bundle: {e}", path.display()))?;
    if certs.is_empty() {
        return Err(format!(
            "{} contains no certificates; refusing to accept an empty {label}",
            path.display()
        ));
    }
    Ok(certs)
}

/// Trust exactly the certificates in `path`.
///
/// The bundle is the root set, not an addition to the native roots: a deployment that installs an
/// internal CA expects the public roots to stop applying, and mixing them would hide a chain that
/// is only complete because an unrelated public root happened to be present.
fn load_custom_ca(path: &Path) -> Result<RootCertStore, String> {
    let certs = load_pem_certs(path, "the custom CA bundle")?;
    let mut store = RootCertStore::empty();
    for cert in certs {
        store
            .add(cert)
            .map_err(|e| format!("{} contains an unusable certificate: {e}", path.display()))?;
    }
    Ok(store)
}

/// Accepts every certificate. Only reachable through an explicit `Insecure { reason }`.
#[derive(Debug)]
struct AcceptAnyCertificate;

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        crate::tls::default_crypto_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use relay_core_api::policy::UpstreamTlsVerification;

    fn policy(verification: UpstreamTlsVerification) -> UpstreamTlsPolicy {
        UpstreamTlsPolicy {
            verification,
            ..UpstreamTlsPolicy::default()
        }
    }

    #[test]
    fn native_roots_build_succeeds() {
        build_upstream_client(&UpstreamTlsPolicy::default()).expect("native roots must build");
    }

    #[test]
    fn an_insecure_policy_without_a_reason_is_refused() {
        let err = build_upstream_client(&policy(UpstreamTlsVerification::Insecure {
            reason: "   ".to_string(),
        }))
        .expect_err("an empty reason must not disable verification");
        assert!(err.contains("requires a non-empty reason"), "got {err}");
    }

    #[test]
    fn a_missing_custom_ca_is_an_error_not_a_fallback() {
        let err = build_upstream_client(&policy(UpstreamTlsVerification::CustomCa {
            path: "/nonexistent/relaycore-ca.pem".into(),
        }))
        .expect_err("a missing bundle must fail the build");
        assert!(err.contains("could not read"), "got {err}");
    }

    #[test]
    fn a_bundle_without_certificates_is_refused() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("relaycore-empty-ca-{}.pem", uuid::Uuid::new_v4()));
        std::fs::write(&path, "# no certificates here\n").expect("write fixture");
        let err = build_upstream_client(&policy(UpstreamTlsVerification::CustomCa {
            path: path.clone(),
        }))
        .expect_err("an empty bundle must be refused");
        let _ = std::fs::remove_file(&path);
        assert!(err.contains("no certificates"), "got {err}");
    }

    #[test]
    fn a_valid_custom_ca_builds() {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .expect("generate a certificate");
        let dir = std::env::temp_dir();
        let path = dir.join(format!("relaycore-ca-{}.pem", uuid::Uuid::new_v4()));
        std::fs::write(&path, cert.cert.pem()).expect("write fixture");
        let built = build_upstream_client(&policy(UpstreamTlsVerification::CustomCa {
            path: path.clone(),
        }));
        let _ = std::fs::remove_file(&path);
        built.expect("a valid PEM bundle must build");
    }

    #[test]
    fn host_pattern_matching_handles_exact_wildcard_and_case() {
        assert!(host_matches_pattern("api.example.com", "API.EXAMPLE.COM"));
        assert!(!host_matches_pattern("api.example.com", "web.example.com"));
        assert!(host_matches_pattern("*.example.com", "api.example.com"));
        assert!(host_matches_pattern("*.example.com", "a.b.example.com"));
        assert!(!host_matches_pattern("*.example.com", "example.com"));
        assert!(!host_matches_pattern("*.example.com", "badexample.com"));
        assert!(host_matches_pattern("*", "anything.local"));
        assert!(host_matches_pattern("[::1]", "::1"));
    }

    #[test]
    fn client_cert_validation_rejects_missing_or_mismatched_pairs() {
        let err = validate(&UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::NativeRoots,
            client_certs: vec![ClientCertRule {
                host: "api.internal".to_string(),
                cert_path: "/nonexistent/client.crt".into(),
                key_path: "/nonexistent/client.key".into(),
            }],
        })
        .expect_err("missing client cert must fail validation");
        assert!(err.contains("could not read"), "got {err}");

        let cert_a = rcgen::generate_simple_self_signed(vec!["client-a".to_string()]).unwrap();
        let cert_b = rcgen::generate_simple_self_signed(vec!["client-b".to_string()]).unwrap();
        let dir = std::env::temp_dir();
        let cert_path = dir.join(format!("relaycore-mtls-c-{}.pem", uuid::Uuid::new_v4()));
        let key_path = dir.join(format!("relaycore-mtls-k-{}.pem", uuid::Uuid::new_v4()));
        std::fs::write(&cert_path, cert_a.cert.pem()).unwrap();
        std::fs::write(&key_path, cert_b.key_pair.serialize_pem()).unwrap();

        let err = validate(&UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::NativeRoots,
            client_certs: vec![ClientCertRule {
                host: "api.internal".to_string(),
                cert_path: cert_path.clone(),
                key_path: key_path.clone(),
            }],
        })
        .expect_err("mismatched key/cert must fail validation");
        let _ = std::fs::remove_file(&cert_path);
        let _ = std::fs::remove_file(&key_path);
        assert!(err.contains("invalid mTLS client cert/key"), "got {err}");
    }
}
