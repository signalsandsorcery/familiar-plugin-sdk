//! `familiar-panel-auth`: least-privilege capability & RPC authority checks for UI panels.
//!
//! Kept strictly separate from the audio DSP ABI (`familiar-wasm-abi`).
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::print_stderr, clippy::print_stdout)]

/// Authority refusal when a panel requests a method or event outside its manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityError<'a> {
    /// Requested RPC method is not declared in the panel manifest.
    MethodDenied(&'a str),
    /// Requested event subscription is not declared in the panel manifest.
    EventDenied(&'a str),
}

/// Least-privilege capability manifest for a panel.
#[derive(Clone, Copy, Debug)]
pub struct PanelCapabilities<'a> {
    /// Allowed JSON-RPC / `Grimoire` methods.
    pub methods: &'a [&'a str],
    /// Allowed event subscriptions.
    pub events: &'a [&'a str],
}

impl<'a> PanelCapabilities<'a> {
    /// Verifies `method` is permitted by this panel's manifest.
    pub fn check_method(&self, method: &'a str) -> Result<(), AuthorityError<'a>> {
        if self.methods.contains(&method) {
            Ok(())
        } else {
            Err(AuthorityError::MethodDenied(method))
        }
    }

    /// Verifies `event` is permitted by this panel's manifest.
    pub fn check_event(&self, event: &'a str) -> Result<(), AuthorityError<'a>> {
        if self.events.contains(&event) {
            Ok(())
        } else {
            Err(AuthorityError::EventDenied(event))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_least_privilege_panel_manifest() {
        let caps = PanelCapabilities {
            methods: &["track.list", "intent.apply"],
            events: &["event.transport"],
        };
        assert!(caps.check_method("track.list").is_ok());
        assert_eq!(
            caps.check_method("project.delete"),
            Err(AuthorityError::MethodDenied("project.delete"))
        );
        assert_eq!(
            caps.check_event("event.secret"),
            Err(AuthorityError::EventDenied("event.secret"))
        );
    }
}
