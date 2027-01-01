# `familiar-charm-abi`

Zero-allocation `#![no_std]` runtime contract (`MIT`, `#![forbid(unsafe_code)]`) for interactive music charms (`.sascharm` modules).

## Core Guarantees

1. **Uninterrupted Base Audio:** Hosts wrap every charm inside `CharmLoadShedder` (`new_disabled` zero-wet startup, `<= 35%` `CharmFuelBudget` ceiling, 4-stage `QualityTier` shedding `Full -> Reduced -> ShedOverlays -> BypassDsp` with a 10-second anti-flutter promotion cooldown, non-finite sample scrubbing back to the dry rail, and `-0.3 dBTP` output limiting).
2. **Least-Privilege Audio Plane:** `validate_charm_manifest` denies `network`, `filesystem`, `wall_clock`, and `ambient_audio` capabilities on the real-time audio plane.
3. **Artist Constitutional Pact:** `check_charm_against_pact` enforces `CharmPactPolicy` (`locked_roles_mask`, `replaceable_roles_mask`, `locked_harmony`, `allow_traversal_steering`, `allow_overlay_audio`, and `allow_master_processing`) before activation.
4. **Rational Musical Horizon:** `HorizonClockFrame` delivers rational-tick phase (`downbeat_phase_ticks`, `vocal_free_window_ticks`, `next_drum_transient_ticks`) and exact 128-bit `rational_ticks_to_frames` conversion across `44.1 / 48 / 96 kHz` output devices.

## Built-In Reference Charms (`familiar_charm_abi::charms`)

- `PocketDubCharm` (`org.runepact.charm.pocket-dub`): tempo-synced dotted-eighth dub echo with warm tape damping.
- `DeepWorkFocusCharm` (`org.runepact.charm.deep-work-focus`): vocal-aware spectral focus filter with bar-downbeat calm energy steering.

## Quickstart (Developers & Coding Agents)

Copy [`examples/starter_charm.rs`](examples/starter_charm.rs) and verify headlessly:

```bash
cargo test -p familiar-charm-abi
cargo run -p familiar-charm-abi --example starter_charm
cargo check -p familiar-charm-abi --no-default-features --target wasm32-unknown-unknown
```
