pub mod ca;
pub use ca::*;

use std::sync::Arc;

/// Returns the default `rustls` crypto provider (`aws-lc-rs`), which supports post-quantum
/// key exchange and replaces the deprecated `ring` provider in `rustls 0.23.49+`.
pub fn default_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Ensures the process-default `rustls` crypto provider is installed (idempotent).
pub fn install_default_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}
