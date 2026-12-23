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

impl core::fmt::Display for AuthorityError<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            AuthorityError::MethodDenied(m) => write!(
                f,
                "the panel may not call \"{m}\": its manifest does not list this method. Add it to `methods` to allow it"
            ),
            AuthorityError::EventDenied(e) => write!(
                f,
                "the panel may not listen to \"{e}\": its manifest does not list this event. Add it to `events` to allow it"
            ),
        }
    }
}

impl core::error::Error for AuthorityError<'_> {}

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

    const CAPS: PanelCapabilities<'static> = PanelCapabilities {
        methods: &["track.list", "both"],
        events: &["event.transport", "both"],
    };

    #[test]
    fn a_name_must_match_whole_and_exactly() {
        for near in [
            "",
            "track",
            "track.",
            "track.lis",
            "track.list ",
            " track.list",
            "track.list.all",
            "Track.List",
            "track.list\0",
            "*",
            "track.*",
        ] {
            assert_eq!(
                CAPS.check_method(near),
                Err(AuthorityError::MethodDenied(near))
            );
            assert_eq!(
                CAPS.check_event(near),
                Err(AuthorityError::EventDenied(near))
            );
        }
    }

    #[test]
    fn a_method_allows_no_event_and_an_event_no_method() {
        assert!(CAPS.check_event("track.list").is_err());
        assert!(CAPS.check_method("event.transport").is_err());
        assert!(CAPS.check_event("event.transport").is_ok());
        assert!(CAPS.check_method("both").is_ok() && CAPS.check_event("both").is_ok());
    }

    #[test]
    fn an_empty_manifest_allows_nothing_and_a_star_is_only_a_name() {
        let none = PanelCapabilities {
            methods: &[],
            events: &[],
        };
        assert!(none.check_method("track.list").is_err());
        assert!(none.check_event("").is_err());
        let star = PanelCapabilities {
            methods: &["*"],
            events: &["*"],
        };
        assert!(star.check_method("track.list").is_err());
        assert!(star.check_event("event.transport").is_err());
    }

    #[test]
    fn a_refusal_names_what_was_asked_and_where_to_allow_it() {
        extern crate alloc;
        use alloc::string::ToString;
        let caps = PanelCapabilities {
            methods: &["a"],
            events: &["b"],
        };
        let refused: &dyn core::error::Error = &caps.check_method("mixer.setLevel").unwrap_err();
        let words = refused.to_string();
        assert!(words.contains("\"mixer.setLevel\"") && words.contains("`methods`"));
        let words = AuthorityError::EventDenied("meters").to_string();
        assert!(words.contains("\"meters\"") && words.contains("`events`"));
    }
}
