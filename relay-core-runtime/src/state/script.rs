#[cfg(feature = "script")]
use crate::CoreState;
#[cfg(feature = "script")]
use crate::audit::{AuditActor, AuditEvent, AuditEventKind, AuditOutcome};
#[cfg(feature = "script")]
use serde_json::json;

#[cfg(feature = "script")]
impl CoreState {
    #[cfg(feature = "script")]
    pub async fn load_script_from(
        &self,
        actor: AuditActor,
        target: String,
        script: &str,
    ) -> Result<(), String> {
        let result = self
            .script_interceptor
            .load_script(script)
            .await
            .map_err(|e| e.to_string());

        let outcome = if result.is_ok() {
            AuditOutcome::Success
        } else {
            AuditOutcome::Failed
        };
        let error_message = result.as_ref().err().cloned();

        self.record_audit_event(AuditEvent::new(
            actor,
            AuditEventKind::ScriptReloaded,
            target,
            outcome,
            json!({
                "script_bytes": script.len(),
                "error": error_message
            }),
        ));

        if result.is_ok()
            && let Ok(mut loaded) = self.loaded_script.write()
        {
            *loaded = Some(script.to_string());
        }

        result
    }
    /// The script currently loaded, if one has loaded successfully.
    #[cfg(feature = "script")]
    pub fn current_script(&self) -> Option<String> {
        self.loaded_script
            .read()
            .ok()
            .and_then(|script| script.clone())
    }
    /// S5: Set the env var whitelist for relay.env() in user scripts.
    #[cfg(feature = "script")]
    pub async fn set_script_env_allow(&self, env_allow: std::collections::HashSet<String>) {
        self.script_interceptor.set_env_allow(env_allow).await;
    }
    /// Allow `relay.fetch` to reach the given hosts (empty set means "any", once enabled).
    ///
    /// Both halves are needed: enabling with an empty allowlist means "any host", so a host that
    /// wants a narrow allowlist must pass it, and a host that wants none must leave this unset —
    /// `relay.fetch` stays disabled until a host asks for it.
    #[cfg(feature = "script")]
    pub async fn set_script_fetch_allow(
        &self,
        enabled: bool,
        allow_hosts: std::collections::HashSet<String>,
    ) {
        self.script_interceptor
            .set_fetch_allow(enabled, allow_hosts)
            .await;
    }
}
