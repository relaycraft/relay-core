//! Reverse proxy mode (roadmap §9 M1-4, decision 0015).
//!
//! A reverse proxy listener faces clients as an origin server and forwards every incoming HTTP or
//! WebSocket request to a fixed upstream origin, reusing the full L7 pipeline (rules, scripts,
//! intercept, body codec, SSE/gRPC/WebSocket, TLS verification, recording) without duplicating it.

use crate::proxy::http_utils::RequestMeta;
use crate::tls::CertificateAuthority;
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;

/// Tag placed on flows that arrived through a reverse proxy listener.
pub const REVERSE_TAG: &str = "reverse";

/// Inbound TLS termination configuration for an HTTPS reverse proxy listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundTlsConfig {
    /// Sign a leaf certificate on the fly using the engine's CA.
    AutoCa {
        /// Domain/IP for the server certificate (defaults to `"localhost"`).
        domain: String,
    },
    /// Serve an explicit PEM certificate chain and private key from disk.
    CustomPem {
        cert_path: PathBuf,
        key_path: PathBuf,
    },
}

/// Fixed upstream configuration for a reverse proxy listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReverseProxyConfig {
    /// Fixed upstream origin (and optional base path prefix). Must be `http` or `https` with a host.
    pub upstream: Url,
    /// When `true`, forward the client's original `Host` header unchanged.
    /// When `false` (default), rewrite `Host` to match `upstream`'s authority.
    pub preserve_host: bool,
    /// Optional inbound TLS termination so this listener accepts HTTPS directly.
    pub inbound_tls: Option<InboundTlsConfig>,
}

impl ReverseProxyConfig {
    /// Build a validated reverse proxy target (defaulting to `preserve_host = false`, plaintext inbound).
    pub fn new(mut upstream: Url) -> Result<Self, String> {
        if !matches!(upstream.scheme(), "http" | "https") {
            return Err(format!(
                "reverse proxy upstream must use http or https scheme, got '{}'",
                upstream.scheme()
            ));
        }
        if upstream.host_str().is_none() {
            return Err("reverse proxy upstream must include a host".to_string());
        }
        upstream.set_fragment(None);
        Ok(Self {
            upstream,
            preserve_host: false,
            inbound_tls: None,
        })
    }

    pub fn with_preserve_host(mut self, preserve_host: bool) -> Self {
        self.preserve_host = preserve_host;
        self
    }

    pub fn with_inbound_tls(mut self, tls: InboundTlsConfig) -> Self {
        self.inbound_tls = Some(tls);
        self
    }

    /// Authority string suitable for a `Host` header (`host` or `host:port`, omitting default ports).
    pub fn upstream_host_header(&self) -> String {
        let host = self.upstream.host_str().unwrap_or_default();
        match self.upstream.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        }
    }
}

/// Load and validate a custom PEM cert/key pair into a `rustls::ServerConfig` with H2 + H1 ALPN.
pub fn load_custom_pem_server_config(
    cert_path: &std::path::Path,
    key_path: &std::path::Path,
) -> Result<Arc<ServerConfig>, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|e| {
            format!(
                "failed to read reverse TLS cert '{}': {e}",
                cert_path.display()
            )
        })?
        .collect::<Result<_, _>>()
        .map_err(|e| {
            format!(
                "failed to parse PEM certs in '{}': {e}",
                cert_path.display()
            )
        })?;
    if certs.is_empty() {
        return Err(format!(
            "reverse TLS cert '{}' contains no PEM certificates",
            cert_path.display()
        ));
    }

    let key = PrivateKeyDer::from_pem_file(key_path).map_err(|e| {
        format!(
            "failed to read/parse reverse TLS private key '{}': {e}",
            key_path.display()
        )
    })?;

    let mut server_config =
        ServerConfig::builder_with_provider(crate::tls::default_crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("failed to configure reverse TLS protocol versions: {e}"))?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| format!("invalid reverse TLS cert/key pair: {e}"))?;
    server_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(server_config))
}

/// Build a `tokio_rustls::TlsAcceptor` for an inbound HTTPS reverse proxy listener.
pub async fn build_inbound_tls_acceptor(
    cfg: &InboundTlsConfig,
    ca: &CertificateAuthority,
) -> Result<tokio_rustls::TlsAcceptor, String> {
    let server_config = match cfg {
        InboundTlsConfig::AutoCa { domain } => ca
            .gen_reverse_server_config(domain)
            .await
            .map_err(|e| e.to_string())?,
        InboundTlsConfig::CustomPem {
            cert_path,
            key_path,
        } => load_custom_pem_server_config(cert_path, key_path)?,
    };
    Ok(tokio_rustls::TlsAcceptor::from(server_config))
}

/// Operating mode of a proxy listener.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProxyMode {
    /// Regular forward (or transparent) HTTP/HTTPS proxy.
    #[default]
    Forward,
    /// Origin-facing reverse proxy bound to a fixed upstream.
    Reverse(ReverseProxyConfig),
}

impl ProxyMode {
    pub fn reverse_config(&self) -> Option<&ReverseProxyConfig> {
        match self {
            ProxyMode::Forward => None,
            ProxyMode::Reverse(cfg) => Some(cfg),
        }
    }
}

/// Rewrite parsed request metadata so it targets the configured reverse upstream.
///
/// Preserves the incoming request path and query (appended onto any base path prefix configured on
/// `cfg.upstream`). Updates `Host` unless `cfg.preserve_host` is true.
pub fn apply_reverse_target(meta: &mut RequestMeta, cfg: &ReverseProxyConfig) {
    let (in_path, in_query) = extract_path_and_query(&meta.url_str);
    let joined_path = join_paths(cfg.upstream.path(), in_path);

    let mut target = cfg.upstream.clone();
    target.set_path(&joined_path);
    target.set_query(in_query);

    meta.url_str = target.to_string();
    meta.query = target.query_pairs().into_owned().collect();

    if !cfg.preserve_host {
        let host_value = cfg.upstream_host_header();
        let mut replaced = false;
        meta.headers.retain_mut(|(k, v)| {
            if k.eq_ignore_ascii_case("host") {
                if !replaced {
                    *v = host_value.clone();
                    replaced = true;
                    true
                } else {
                    false
                }
            } else {
                true
            }
        });
        if !replaced {
            meta.headers.insert(0, ("Host".to_string(), host_value));
        }
    }
}

fn extract_path_and_query(raw: &str) -> (&str, Option<&str>) {
    if let Some(rest) = raw
        .strip_prefix("http://")
        .or_else(|| raw.strip_prefix("https://"))
    {
        match rest.find('/') {
            Some(idx) => split_path_query(&rest[idx..]),
            None => match rest.find('?') {
                Some(idx) => ("/", Some(&rest[idx + 1..])),
                None => ("/", None),
            },
        }
    } else {
        split_path_query(raw)
    }
}

fn split_path_query(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('?') {
        Some((path, query)) => (if path.is_empty() { "/" } else { path }, Some(query)),
        None => (if raw.is_empty() { "/" } else { raw }, None),
    }
}

fn join_paths(base: &str, incoming: &str) -> String {
    let base_trimmed = base.trim_end_matches('/');
    let incoming_clean = if incoming.is_empty() { "/" } else { incoming };
    if base_trimmed.is_empty() {
        if incoming_clean.starts_with('/') {
            incoming_clean.to_string()
        } else {
            format!("/{incoming_clean}")
        }
    } else if incoming_clean == "/" {
        format!("{base_trimmed}/")
    } else if incoming_clean.starts_with('/') {
        format!("{base_trimmed}{incoming_clean}")
    } else {
        format!("{base_trimmed}/{incoming_clean}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(url: &str, host: Option<&str>) -> RequestMeta {
        let mut headers = Vec::new();
        if let Some(h) = host {
            headers.push(("Host".to_string(), h.to_string()));
        }
        RequestMeta {
            method: "GET".to_string(),
            url_str: url.to_string(),
            version: "HTTP/1.1".to_string(),
            headers,
            query: Vec::new(),
            cookies: Vec::new(),
        }
    }

    #[test]
    fn rejects_non_http_schemes() {
        let err = ReverseProxyConfig::new(Url::parse("ftp://example.com").unwrap())
            .expect_err("ftp must be rejected");
        assert!(err.contains("http or https"));
    }

    #[test]
    fn rewrites_url_and_host_header_by_default() {
        let cfg = ReverseProxyConfig::new(Url::parse("http://127.0.0.1:9000").unwrap()).unwrap();
        let mut m = meta("/items?page=2", Some("public.example.com"));
        apply_reverse_target(&mut m, &cfg);

        assert_eq!(m.url_str, "http://127.0.0.1:9000/items?page=2");
        assert_eq!(m.query, vec![("page".to_string(), "2".to_string())]);
        assert_eq!(
            m.headers,
            vec![("Host".to_string(), "127.0.0.1:9000".to_string())]
        );
    }

    #[test]
    fn preserve_host_keeps_client_host_header() {
        let cfg = ReverseProxyConfig::new(Url::parse("https://backend.internal:8443").unwrap())
            .unwrap()
            .with_preserve_host(true);
        let mut m = meta("/health", Some("public.example.com"));
        apply_reverse_target(&mut m, &cfg);

        assert_eq!(m.url_str, "https://backend.internal:8443/health");
        assert_eq!(
            m.headers,
            vec![("Host".to_string(), "public.example.com".to_string())]
        );
    }

    #[test]
    fn joins_upstream_base_path_without_double_slashes() {
        let cfg = ReverseProxyConfig::new(Url::parse("http://api.local/v1/").unwrap()).unwrap();
        let mut m = meta("/users?active=1", Some("gateway.local"));
        apply_reverse_target(&mut m, &cfg);

        assert_eq!(m.url_str, "http://api.local/v1/users?active=1");
        assert_eq!(
            m.headers,
            vec![("Host".to_string(), "api.local".to_string())]
        );
    }
}
