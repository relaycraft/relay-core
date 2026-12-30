pub mod ca;
pub use ca::*;

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Returns the default `rustls` crypto provider (`aws-lc-rs`), which supports post-quantum
/// key exchange and replaces the deprecated `ring` provider in `rustls 0.23.49+`.
pub fn default_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Ensures the process-default `rustls` crypto provider is installed (idempotent).
pub fn install_default_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// Explicit, path-targeted `rustls::KeyLog` writer in NSS Key Log (`SSLKEYLOGFILE`) format
/// (roadmap §8).
///
/// Unlike `rustls::KeyLogFile`, this writes to an explicit `PathBuf` (never silently reading
/// global process env without opt-in) and creates the log file with `0600` permissions on Unix.
#[derive(Debug)]
pub struct PathKeyLog {
    path: PathBuf,
    file: Mutex<Option<File>>,
}

impl PathKeyLog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: Mutex::new(None),
        }
    }

    fn open_file(path: &Path) -> std::io::Result<File> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(file)
    }
}

impl rustls::KeyLog for PathKeyLog {
    fn log(&self, label: &str, client_random: &[u8], secret: &[u8]) {
        let Ok(mut guard) = self.file.lock() else {
            return;
        };
        if guard.is_none() {
            match Self::open_file(&self.path) {
                Ok(f) => *guard = Some(f),
                Err(e) => {
                    tracing::warn!(
                        path = %self.path.display(),
                        error = %e,
                        "failed to open TLS key log file"
                    );
                    return;
                }
            }
        }
        if let Some(file) = guard.as_mut() {
            let mut line = String::with_capacity(
                label.len() + 2 + client_random.len() * 2 + secret.len() * 2 + 1,
            );
            line.push_str(label);
            line.push(' ');
            for b in client_random {
                use std::fmt::Write as _;
                let _ = write!(&mut line, "{b:02x}");
            }
            line.push(' ');
            for b in secret {
                use std::fmt::Write as _;
                let _ = write!(&mut line, "{b:02x}");
            }
            line.push('\n');
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
        }
    }

    fn will_log(&self, _label: &str) -> bool {
        true
    }
}

/// Resolve an opt-in TLS key log path from policy first, then `RELAY_TLS_KEY_LOG`.
pub fn resolve_key_log_path(policy_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = policy_path
        && !p.as_os_str().is_empty()
    {
        return Some(p.to_path_buf());
    }
    std::env::var_os("RELAY_TLS_KEY_LOG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Construct a [`rustls::KeyLog`] sink when a key log path is explicitly configured.
pub fn key_log_for_path(policy_path: Option<&Path>) -> Option<Arc<dyn rustls::KeyLog>> {
    resolve_key_log_path(policy_path)
        .map(|path| Arc::new(PathKeyLog::new(path)) as Arc<dyn rustls::KeyLog>)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::KeyLog;

    #[test]
    fn path_key_log_writes_nss_line_with_restricted_permissions() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("relaycore-keylog-{}.log", uuid::Uuid::new_v4()));
        let logger = PathKeyLog::new(path.clone());
        logger.log("CLIENT_RANDOM", &[0x0a, 0xbc], &[0xde, 0xf0]);

        let text = std::fs::read_to_string(&path).expect("key log file must exist");
        assert_eq!(text, "CLIENT_RANDOM 0abc def0\n");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "TLS key log must be owner-readable only");
        }

        let _ = std::fs::remove_file(&path);
    }
}
