//! rustls config builders pinned to the ring crypto provider.
//!
//! rustls 0.23 deprecated `ServerConfig::builder()` / `ClientConfig::builder()`
//! (they pick a process-wide default provider implicitly). These helpers name
//! the provider explicitly and keep the safe default protocol versions
//! (TLS 1.2 and 1.3), so the resulting configs match what `builder()` produced.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;
use rustls::{ClientConfig, ConfigBuilder, ServerConfig, WantsVerifier};

// rustls 0.23.48 deprecated `ring::default_provider()` ("no support for
// post-quantum algorithms"). There is no non-deprecated way to get a ring
// provider: `Ring` (secure random + key provider) is private to rustls, and
// the only PQ-capable provider is aws-lc-rs, which would swap the crypto
// backend (C build, different primitives) and is not a lint fix. The
// deprecation is therefore allowed here, in the one place the provider is
// constructed, instead of at every call site.
#[allow(deprecated)]
fn provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Install the ring provider as the process-wide default (no-op if one is already set).
pub(crate) fn install_default() {
    let _ = provider().install_default();
}

/// `ServerConfig` builder on the ring provider with the safe default protocol versions.
pub(crate) fn server_builder() -> Result<ConfigBuilder<ServerConfig, WantsVerifier>, rustls::Error>
{
    ServerConfig::builder_with_provider(Arc::new(provider())).with_safe_default_protocol_versions()
}

/// `ClientConfig` builder on the ring provider with the safe default protocol versions.
pub(crate) fn client_builder() -> Result<ConfigBuilder<ClientConfig, WantsVerifier>, rustls::Error>
{
    ClientConfig::builder_with_provider(Arc::new(provider())).with_safe_default_protocol_versions()
}
