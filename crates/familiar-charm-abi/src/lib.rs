//! `familiar-charm-abi`: `#![no_std]` zero-allocation runtime plugin contract for interactive
//! music charms.
//!
//! Defines the ABI version, `.sascharm` module export contract, least-privilege permission
//! envelope, artist constitutional pact enforcement, Runepact Wire rational-tick
//! [`HorizonClockFrame`], zero-allocation [`CharmWireIntent`] and [`CharmMaterializationEvent`]
//! streams, deterministic `<= 35%` instruction-fuel budgets, 4-stage graceful load-shedding
//! with 10-second anti-flutter hysteresis, and the [`RuneCharmProcessor`] trait used by audio
//! hosts to protect uninterrupted base-audio playback.
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod charms;
pub mod wire;

/// Current ABI version for interactive charm processors.
pub const CHARM_ABI_VERSION: u32 = 1;

/// Magic 4-byte header identifying a packaged `.sascharm` binary module (`"SCHM"`).
pub const SASCHARM_MAGIC: [u8; 4] = *b"SCHM";

/// Canonical WebAssembly export name returning pointer/length of the `.sascharm` manifest descriptor.
pub const CHARM_WASM_EXPORT_MANIFEST: &str = "sascharm_manifest_v1";

/// Canonical WebAssembly export name notifying the charm of a [`QualityTier`] change.
pub const CHARM_WASM_EXPORT_SET_QUALITY: &str = "sascharm_set_quality_v1";

/// Canonical WebAssembly export name executing a single zero-allocation audio block.
pub const CHARM_WASM_EXPORT_PROCESS_BLOCK: &str = "sascharm_process_block_v1";

/// Maximum safe stereo frames per charm render call without splitting.
pub const MAX_CHARM_BLOCK_FRAMES: usize = 4096;

/// Maximum permitted charm share of the real-time audio callback budget (`35%`).
pub const MAX_CHARM_CPU_BUDGET_PCT: u8 = 35;

/// Default anti-flutter promotion cooldown in nanoseconds (`10` seconds).
pub const CHARM_PROMOTION_COOLDOWN_NS: u64 = 10_000_000_000;

/// Linear amplitude ceiling corresponding to `-0.3 dBTP` (`10^(-0.3 / 20) ≈ 0.9660508`).
pub const CHARM_OUTPUT_CEILING_LINEAR: f32 = 0.966_050_8;

/// Role bitmask flag for the `drums` stem rail.
pub const STEM_ROLE_DRUMS: u8 = 1 << 0;
/// Role bitmask flag for the `bass` stem rail.
pub const STEM_ROLE_BASS: u8 = 1 << 1;
/// Role bitmask flag for the `harmony` / music stem rail.
pub const STEM_ROLE_HARMONY: u8 = 1 << 2;
/// Role bitmask flag for the `vocals` stem rail.
pub const STEM_ROLE_VOCALS: u8 = 1 << 3;
/// Role bitmask flag for the `lead` stem rail.
pub const STEM_ROLE_LEAD: u8 = 1 << 4;
/// Role bitmask flag for the `ambience` stem rail.
pub const STEM_ROLE_AMBIENCE: u8 = 1 << 5;

/// Powers a charm may declare in its manifest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharmPowers {
    /// Emits low-cost traversal steering votes at bar boundaries.
    pub traversal_steering: bool,
    /// Mixes pre-staged additive overlay audio into the playback stream.
    pub overlay_audio: bool,
    /// Processes existing song bus audio in real time.
    pub master_fx: bool,
}

/// Least-privilege permission declarations for a charm.
///
/// The audio callback never performs I/O, clock reads, or network calls. Any
/// charm requesting ambient/network/filesystem/wall-clock access is denied by
/// the audio-thread policy validator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharmPermissions {
    /// Requests outbound network access (denied on the audio plane).
    pub network: bool,
    /// Requests direct filesystem access (denied on the audio plane).
    pub filesystem: bool,
    /// Requests wall-clock reads (denied on the audio plane).
    pub wall_clock: bool,
    /// Requests raw ambient/microphone capture (denied unconditionally).
    pub ambient_audio: bool,
    /// Requests coarse contextual metadata delivered via the background plane.
    pub coarse_context: bool,
    /// Requests structured voice-intent events from an external recognizer.
    pub voice_intent: bool,
}

impl CharmPermissions {
    /// Returns true if the permission set obeys the audio-plane denial rules.
    #[must_use]
    pub const fn is_audio_plane_safe(self) -> bool {
        !self.network && !self.filesystem && !self.wall_clock && !self.ambient_audio
    }
}

/// Static declaration shipped with a charm module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharmManifest<'a> {
    /// Stable reverse-DNS identifier for the charm.
    pub id: &'a str,
    /// Human-readable charm display name.
    pub name: &'a str,
    /// ABI version the charm was built against (must equal [`CHARM_ABI_VERSION`]).
    pub abi_version: u32,
    /// Powers the charm exercises.
    pub powers: CharmPowers,
    /// Requested capability envelope.
    pub permissions: CharmPermissions,
}

/// Extended `.sascharm` descriptor declaring role-replacement targets and harmonic modification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SascharmDescriptor<'a> {
    /// Core charm manifest.
    pub manifest: CharmManifest<'a>,
    /// Bitmask of `STEM_ROLE_*` rails the charm intends to mute or replace (`0` = additive/FX only).
    pub replaced_roles_mask: u8,
    /// Whether the charm transposes or re-harmonizes pitched material.
    pub modifies_harmony: bool,
    /// Number of host-visible macro dials (`0..=4`).
    pub macro_count: u8,
}

/// Constitutional artist pact policy enforced by the host before activating a charm on a work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharmPactPolicy {
    /// Bitmask of `STEM_ROLE_*` rails locked against replacement (e.g. `STEM_ROLE_VOCALS`).
    pub locked_roles_mask: u8,
    /// Bitmask of `STEM_ROLE_*` rails explicitly opened for replacement (e.g. `STEM_ROLE_DRUMS`).
    pub replaceable_roles_mask: u8,
    /// True when pitch/harmonic modification is forbidden by the artist.
    pub locked_harmony: bool,
    /// True when traversal steering votes are permitted.
    pub allow_traversal_steering: bool,
    /// True when additive spoken or musical overlay audio is permitted.
    pub allow_overlay_audio: bool,
    /// True when master-bus DSP processing is permitted.
    pub allow_master_processing: bool,
}

impl Default for CharmPactPolicy {
    fn default() -> Self {
        Self {
            locked_roles_mask: STEM_ROLE_VOCALS,
            replaceable_roles_mask: STEM_ROLE_DRUMS,
            locked_harmony: false,
            allow_traversal_steering: true,
            allow_overlay_audio: true,
            allow_master_processing: true,
        }
    }
}

/// Reason a charm was refused or restricted under a work's [`CharmPactPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PactViolation {
    /// Charm invalid under base [`validate_charm_manifest`] rules.
    InvalidManifest(ManifestError),
    /// Macro dial count exceeds the 4-dial pocket UI ceiling.
    TooManyMacros(u8),
    /// Charm targets a locked stem role or a role not opened for replacement.
    ForbiddenRoleReplacement(u8),
    /// Charm modifies harmony on a work with `locked_harmony == true`.
    HarmonyLocked,
    /// Charm exercises traversal steering when disallowed by the work's pact.
    TraversalSteeringDisallowed,
    /// Charm mixes overlay audio when disallowed by the work's pact.
    OverlayAudioDisallowed,
    /// Charm applies master-bus FX when disallowed by the work's pact.
    MasterProcessingDisallowed,
}

/// Error returned when a charm manifest fails validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// Charm ABI version does not match [`CHARM_ABI_VERSION`].
    AbiVersionMismatch {
        /// Version declared by the charm.
        found: u32,
        /// Version required by this host.
        expected: u32,
    },
    /// Identifier or display name is empty.
    EmptyIdentity,
    /// Charm requests a permission forbidden on the real-time audio plane.
    ForbiddenPermission(&'static str),
}

impl core::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::AbiVersionMismatch { found, expected } => write!(
                f,
                "the charm is built for ABI version {found} and this host needs {expected}. \
                 Build the charm against the host's version of familiar-charm-abi"
            ),
            Self::EmptyIdentity => f.write_str(
                "the charm's manifest has an empty `id` or `name`. Give both at least one letter",
            ),
            Self::ForbiddenPermission(permission) => write!(
                f,
                "the charm asks for the permission `{permission}`, which no charm gets. \
                 Set it to false in the manifest"
            ),
        }
    }
}

impl core::error::Error for ManifestError {}

impl core::fmt::Display for PactViolation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidManifest(error) => write!(f, "{error}"),
            Self::TooManyMacros(count) => {
                write!(f, "the charm has {count} macro dials. Use at most 4")
            }
            Self::ForbiddenRoleReplacement(mask) => write!(
                f,
                "the song does not let a charm replace the stem roles in the mask {mask:#010b}. \
                 Take them out of `replaced_roles_mask`"
            ),
            Self::HarmonyLocked => f.write_str(
                "the song's harmony is locked. Use a charm that does not set `modifies_harmony`",
            ),
            Self::TraversalSteeringDisallowed => f.write_str(
                "the song does not let a charm steer it. \
                 Use a charm without the power `traversal_steering`",
            ),
            Self::OverlayAudioDisallowed => f.write_str(
                "the song does not let a charm add sound. \
                 Use a charm without the power `overlay_audio`",
            ),
            Self::MasterProcessingDisallowed => f.write_str(
                "the song does not let a charm change the whole mix. \
                 Use a charm without the power `master_fx`",
            ),
        }
    }
}

impl core::error::Error for PactViolation {}

/// Validates a charm manifest against ABI version and least-privilege rules.
pub fn validate_charm_manifest(manifest: &CharmManifest<'_>) -> Result<(), ManifestError> {
    if manifest.abi_version != CHARM_ABI_VERSION {
        return Err(ManifestError::AbiVersionMismatch {
            found: manifest.abi_version,
            expected: CHARM_ABI_VERSION,
        });
    }
    if manifest.id.trim().is_empty() || manifest.name.trim().is_empty() {
        return Err(ManifestError::EmptyIdentity);
    }
    if manifest.permissions.network {
        return Err(ManifestError::ForbiddenPermission("network"));
    }
    if manifest.permissions.filesystem {
        return Err(ManifestError::ForbiddenPermission("filesystem"));
    }
    if manifest.permissions.wall_clock {
        return Err(ManifestError::ForbiddenPermission("wall_clock"));
    }
    if manifest.permissions.ambient_audio {
        return Err(ManifestError::ForbiddenPermission("ambient_audio"));
    }
    Ok(())
}

/// Validates a `.sascharm` descriptor against both real-time safety rules and a work's [`CharmPactPolicy`].
pub fn check_charm_against_pact(
    desc: &SascharmDescriptor<'_>,
    pact: &CharmPactPolicy,
) -> Result<(), PactViolation> {
    validate_charm_manifest(&desc.manifest).map_err(PactViolation::InvalidManifest)?;
    if desc.macro_count > 4 {
        return Err(PactViolation::TooManyMacros(desc.macro_count));
    }
    let locked_hit = desc.replaced_roles_mask & pact.locked_roles_mask;
    if locked_hit != 0 {
        return Err(PactViolation::ForbiddenRoleReplacement(locked_hit));
    }
    let unpermitted = desc.replaced_roles_mask & !pact.replaceable_roles_mask;
    if unpermitted != 0 {
        return Err(PactViolation::ForbiddenRoleReplacement(unpermitted));
    }
    if desc.modifies_harmony && pact.locked_harmony {
        return Err(PactViolation::HarmonyLocked);
    }
    if desc.manifest.powers.traversal_steering && !pact.allow_traversal_steering {
        return Err(PactViolation::TraversalSteeringDisallowed);
    }
    if desc.manifest.powers.overlay_audio && !pact.allow_overlay_audio {
        return Err(PactViolation::OverlayAudioDisallowed);
    }
    if desc.manifest.powers.master_fx && !pact.allow_master_processing {
        return Err(PactViolation::MasterProcessingDisallowed);
    }
    Ok(())
}

/// Graduated 4-stage quality tier controlled by the host to guarantee base audio continuity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum QualityTier {
    /// Stage 1: full charm steering, audio processing, and additive overlays.
    #[default]
    Full = 0,
    /// Stage 2: reduced internal DSP cost (no oversampling, lower polyphony).
    Reduced = 1,
    /// Stage 3: additive overlays faded out and skipped; base audio + light FX stay active.
    ShedOverlays = 2,
    /// Stage 4: real-time charm DSP bypassed onto the untouched base stream.
    BypassDsp = 3,
}

impl QualityTier {
    /// Demotes one stage toward [`QualityTier::BypassDsp`].
    #[must_use]
    pub const fn demote_one(self) -> Self {
        match self {
            Self::Full => Self::Reduced,
            Self::Reduced => Self::ShedOverlays,
            Self::ShedOverlays | Self::BypassDsp => Self::BypassDsp,
        }
    }

    /// Promotes one stage toward [`QualityTier::Full`].
    #[must_use]
    pub const fn promote_one(self) -> Self {
        match self {
            Self::BypassDsp => Self::ShedOverlays,
            Self::ShedOverlays => Self::Reduced,
            Self::Reduced | Self::Full => Self::Full,
        }
    }
}

/// Reason a host downgraded a charm's [`QualityTier`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShedReason {
    /// Rolling CPU usage exceeded the tier budget threshold.
    CpuBudget,
    /// A pipelined lookahead block missed its deadline.
    MissedLookahead,
    /// Deterministic fuel cap was exhausted.
    OutOfFuel,
    /// Non-finite sample (`NaN` or `Inf`) was emitted by the charm.
    NonFiniteOutput,
    /// OS thermal pressure requested lower energy usage.
    Thermal,
}

/// Per-block compute budget communicated to the host and charm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharmBudget {
    /// Output sample rate in Hz.
    pub sample_rate_hz: u32,
    /// Frames in the current render block.
    pub block_frames: usize,
    /// Maximum percentage of callback duration before Stage 2 (`Reduced`).
    pub reduced_threshold_pct: u8,
    /// Maximum percentage of callback duration before Stage 3 (`ShedOverlays`).
    pub shed_overlays_threshold_pct: u8,
    /// Maximum percentage of callback duration before Stage 4 (`BypassDsp`).
    pub bypass_threshold_pct: u8,
}

impl CharmBudget {
    /// Standard default thresholds protecting base playback continuity.
    #[must_use]
    pub const fn standard(sample_rate_hz: u32, block_frames: usize) -> Self {
        Self {
            sample_rate_hz,
            block_frames,
            reduced_threshold_pct: 45,
            shed_overlays_threshold_pct: 60,
            bypass_threshold_pct: 70,
        }
    }
}

/// Deterministic WebAssembly (`wasmi`) per-block instruction-fuel budget capped at `<= 35%` of
/// the real-time audio callback window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharmFuelBudget {
    /// Maximum WebAssembly fuel units permitted for a single `process_block` invocation.
    pub max_fuel_per_block: u64,
    /// Block duration in nanoseconds.
    pub block_duration_ns: u64,
    /// Enforced CPU ceiling percentage (`<= 35`).
    pub ceiling_pct: u8,
}

impl CharmFuelBudget {
    /// Computes the deterministic fuel cap for `block_frames` at `sample_rate_hz`, given the
    /// interpreter's calibrated `fuel_per_second` throughput, clamped strictly to `<= 35%`.
    #[must_use]
    pub const fn for_block(
        sample_rate_hz: u32,
        block_frames: usize,
        fuel_per_second: u64,
        requested_pct: u8,
    ) -> Self {
        let ceiling_pct = if requested_pct > MAX_CHARM_CPU_BUDGET_PCT {
            MAX_CHARM_CPU_BUDGET_PCT
        } else if requested_pct == 0 {
            1
        } else {
            requested_pct
        };
        if sample_rate_hz == 0 || block_frames == 0 {
            return Self {
                max_fuel_per_block: 0,
                block_duration_ns: 0,
                ceiling_pct,
            };
        }
        let block_duration_ns =
            ((block_frames as u128) * 1_000_000_000u128 / (sample_rate_hz as u128)) as u64;
        let max_fuel_per_block =
            ((fuel_per_second as u128) * (block_frames as u128) * (ceiling_pct as u128)
                / ((sample_rate_hz as u128) * 100u128)) as u64;
        Self {
            max_fuel_per_block,
            block_duration_ns,
            ceiling_pct,
        }
    }
}

/// Converts rational musical ticks to hardware PCM frames using exact 128-bit integer math
/// across arbitrary output sample rates (`44.1 / 48 / 96 kHz`).
#[must_use]
pub const fn rational_ticks_to_frames(
    ticks: u64,
    ticks_per_quarter: u32,
    milli_bpm: u32,
    sample_rate_hz: u32,
) -> u64 {
    if ticks == 0 || ticks_per_quarter == 0 || milli_bpm == 0 || sample_rate_hz == 0 {
        return 0;
    }
    let num = (ticks as u128) * (sample_rate_hz as u128) * 60_000u128;
    let den = (ticks_per_quarter as u128) * (milli_bpm as u128);
    ((num + (den / 2)) / den) as u64
}

/// Rational lookahead musical frame supplied before each render block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MusicalLookaheadFrame {
    /// Sample rate in Hz.
    pub sample_rate_hz: u32,
    /// Ticks per quarter note.
    pub ticks_per_quarter: u32,
    /// Current playback position in rational musical ticks.
    pub position_tick: u64,
    /// Lookahead horizon in rational musical ticks.
    pub lookahead_ticks: u32,
    /// Current tempo in milli-BPM (e.g. `120_000` for 120.0 BPM).
    pub milli_bpm: u32,
    /// Meter numerator (beats per bar).
    pub meter_numerator: u8,
    /// Meter denominator (note value per beat).
    pub meter_denominator: u8,
    /// Active key root pitch class (`0 = C .. 11 = B`).
    pub key_root_pc: u8,
    /// True when the active tonal center is minor.
    pub key_is_minor: bool,
    /// Normalized scene energy (`0..=1000`).
    pub energy_permille: u16,
    /// True when vocals occupy the current lookahead window.
    pub vocal_occupied: bool,
}

/// Runepact Wire-aligned `HorizonClock` frame carrying rational-tick phase, upcoming
/// vocal-free and drum-transient ticks, and latency-compensated presentation timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HorizonClockFrame {
    /// Base musical lookahead fields.
    pub lookahead: MusicalLookaheadFrame,
    /// Rational ticks remaining until the next bar downbeat (`0` on exact downbeat).
    pub downbeat_phase_ticks: u32,
    /// Rational ticks until the next scheduled scene/edge cutoff (`u32::MAX` if looping/holding).
    pub ticks_until_cutoff: u32,
    /// Duration in ticks of the current or upcoming vocal-free window (`0` while vocals occupy).
    pub vocal_free_window_ticks: u32,
    /// Rational ticks until the next pre-computed drum transient (`u32::MAX` if none).
    pub next_drum_transient_ticks: u32,
    /// Active chord interval bitmask above `lookahead.key_root_pc`.
    pub chord_interval_mask: u32,
    /// Monotonic audible presentation timestamp at the listener's ears in nanoseconds.
    pub presentation_time_ns: u64,
    /// Hardware output pipeline latency in nanoseconds.
    pub output_latency_ns: u64,
}

impl HorizonClockFrame {
    /// Computes the exact hardware PCM frame offset to the next bar downbeat at the active device sample rate.
    #[must_use]
    pub const fn downbeat_offset_frames(&self) -> u64 {
        rational_ticks_to_frames(
            self.downbeat_phase_ticks as u64,
            self.lookahead.ticks_per_quarter,
            self.lookahead.milli_bpm,
            self.lookahead.sample_rate_hz,
        )
    }
}

/// Zero-allocation Runepact Wire `MusicalIntent` message emitted from a charm to the host Director.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharmWireIntent {
    /// No intent emitted on this block.
    None,
    /// Enable or pause automatic form traversal.
    SetTraversal {
        /// `true` to enable traversal, `false` to hold current node.
        enabled: bool,
    },
    /// Ramp one of the four canonical expression axes (`0=energy, 1=density, 2=tension, 3=warmth`).
    SetExpression {
        /// Canonical axis index (`0..=3`).
        axis_index: u8,
        /// Clamped target value in permille (`0..=1000`).
        value_permille: u16,
        /// Ramp duration in rational musical ticks.
        ramp_ticks: u32,
    },
    /// Cast a weighted vote toward target node index `target_slot`.
    VoteTransition {
        /// Destination node slot in the work's node table.
        target_slot: u16,
        /// Vote weight in permille (`0..=1000`).
        weight_permille: u16,
    },
    /// Engage or release the active node's protective `safeLoopSpan`.
    LatchHold {
        /// `true` to hold safe loop, `false` to release.
        latched: bool,
    },
    /// Request resolution toward final cadence / silence.
    Resolve,
}

/// Zero-allocation Runepact Wire 4-step `Materialization` event emitted between charm and host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharmMaterializationEvent {
    /// No materialization event on this block.
    None,
    /// Step 2a: Acknowledge an offered horizon with estimated ready timestamp in ns.
    AckLeadTime {
        /// Matching materialization request ID.
        request_id: u64,
        /// Estimated ready timestamp in nanoseconds.
        estimated_ready_ns: u64,
    },
    /// Step 2b: Decline unsupported generative rung so host advances immediately to `rung + 1`.
    DeclineUnsupported {
        /// Matching materialization request ID.
        request_id: u64,
    },
    /// Step 3: Pre-pinned buffer slot staged strictly prior to `cutoff_tick`.
    StageReady {
        /// Matching materialization request ID.
        request_id: u64,
        /// Pre-allocated host buffer slot index.
        buffer_slot: u16,
        /// Verified musical duration staged in ticks.
        verified_span_ticks: u32,
    },
}

/// Zero-cost traversal steering vote emitted at bar boundaries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WayfinderVote {
    /// Optional energy nudge (`-1000..=1000`).
    pub energy_nudge_permille: i16,
    /// Requests staying on the current scene at the next boundary.
    pub request_stay: bool,
}

/// Output summary produced by a charm render call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharmOutput {
    /// Optional traversal steering vote.
    pub vote: WayfinderVote,
    /// True when the charm wrote non-silent additive overlay samples.
    pub wrote_overlay: bool,
}

/// Snapshot of runtime charm health exposed to player UI chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharmStatusSnapshot {
    /// Active quality tier.
    pub quality_tier: QualityTier,
    /// Reason for the most recent downgrade, if any.
    pub shed_reason: Option<ShedReason>,
    /// Smoothed CPU usage as a percentage of block budget (`0..=1000`).
    pub ewma_cpu_pct: u16,
    /// Total number of blocks where Stage 3 or Stage 4 protected base audio.
    pub protected_blocks: u64,
}

/// Clean `QualityTier::Full` duration (`60 s`) after which exponential bypass backoff resets to `10 s`.
pub const CHARM_STRIKE_RESET_NS: u64 = 60_000_000_000;

/// Zero-allocation 4-stage load-shedding guard with zero-wet disabled startup, instant demotion,
/// 10-second anti-flutter promotion cooldown (doubling on repeated hard-fault stalls up to `320 s`
/// and resetting after `60 s` of clean `Full` operation), non-finite sample scrubbing, and `-0.3 dBTP` limiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharmLoadShedder {
    enabled: bool,
    tier: QualityTier,
    shed_reason: Option<ShedReason>,
    ewma_cpu_pct: u16,
    protected_blocks: u64,
    last_tier_change_ns: u64,
    promotion_cooldown_ns: u64,
    bypass_strikes: u8,
    clean_full_since_ns: u64,
}

impl CharmLoadShedder {
    /// Initializes in disabled zero-wet passthrough so un-charmed playback is bit-exact with
    /// untouched dry base audio (`0` DSP overhead).
    #[must_use]
    pub const fn new_disabled() -> Self {
        Self {
            enabled: false,
            tier: QualityTier::Full,
            shed_reason: None,
            ewma_cpu_pct: 0,
            protected_blocks: 0,
            last_tier_change_ns: 0,
            promotion_cooldown_ns: CHARM_PROMOTION_COOLDOWN_NS,
            bypass_strikes: 0,
            clean_full_since_ns: 0,
        }
    }

    /// Initializes with charm processing active at [`QualityTier::Full`].
    #[must_use]
    pub const fn new_enabled() -> Self {
        Self {
            enabled: true,
            ..Self::new_disabled()
        }
    }

    /// Enables or bypasses charm processing (`Original Mix` toggle).
    ///
    /// Re-enabling after a manual bypass resets accumulated fault strikes and gives a charm that
    /// was bypassed for a fault a fresh start at [`QualityTier::Full`].
    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled && !self.enabled {
            self.reset_strikes();
            if self.tier == QualityTier::BypassDsp {
                self.tier = QualityTier::Full;
                self.shed_reason = None;
                self.ewma_cpu_pct = 0;
                self.clean_full_since_ns = 0;
            }
        }
        self.enabled = enabled;
    }

    /// Resets accumulated hard-fault backoff strikes (e.g. when loading a new charm).
    pub fn reset_strikes(&mut self) {
        self.bypass_strikes = 0;
        self.promotion_cooldown_ns = CHARM_PROMOTION_COOLDOWN_NS;
    }

    /// Current anti-flutter promotion cooldown in nanoseconds (`10 s`, doubling on repeated bypass faults).
    #[must_use]
    pub const fn promotion_cooldown_ns(&self) -> u64 {
        self.promotion_cooldown_ns
    }

    fn record_hard_bypass(&mut self, reason: ShedReason, now_ns: u64) {
        self.tier = QualityTier::BypassDsp;
        self.shed_reason = Some(reason);
        self.last_tier_change_ns = now_ns;
        self.bypass_strikes = self.bypass_strikes.saturating_add(1);
        let shift = u32::from(self.bypass_strikes.saturating_sub(1).min(5));
        self.promotion_cooldown_ns = CHARM_PROMOTION_COOLDOWN_NS << shift;
    }

    /// Returns `true` when charm processing is enabled (false = `ORIGINAL MIX` dry passthrough).
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Returns current UI status snapshot.
    #[must_use]
    pub const fn snapshot(&self) -> CharmStatusSnapshot {
        CharmStatusSnapshot {
            quality_tier: self.tier,
            shed_reason: self.shed_reason,
            ewma_cpu_pct: self.ewma_cpu_pct,
            protected_blocks: self.protected_blocks,
        }
    }

    /// Records a block's compute cost (`block_cpu_pct`, where `35` = 35% of callback budget) and
    /// fuel/deadline outcomes, returning the updated [`QualityTier`].
    pub fn observe_block(
        &mut self,
        block_cpu_pct: u16,
        out_of_fuel: bool,
        missed_lookahead: bool,
        now_ns: u64,
    ) -> QualityTier {
        self.ewma_cpu_pct =
            ((u32::from(self.ewma_cpu_pct) * 7 + u32::from(block_cpu_pct)) / 8).min(1000) as u16;

        if out_of_fuel {
            self.record_hard_bypass(ShedReason::OutOfFuel, now_ns);
        } else if missed_lookahead || block_cpu_pct >= 100 {
            self.record_hard_bypass(
                if missed_lookahead {
                    ShedReason::MissedLookahead
                } else {
                    ShedReason::CpuBudget
                },
                now_ns,
            );
        } else if block_cpu_pct > u16::from(MAX_CHARM_CPU_BUDGET_PCT) {
            let next = self.tier.demote_one();
            if next != self.tier {
                if next == QualityTier::BypassDsp {
                    self.record_hard_bypass(ShedReason::CpuBudget, now_ns);
                } else {
                    self.tier = next;
                    self.shed_reason = Some(ShedReason::CpuBudget);
                    self.last_tier_change_ns = now_ns;
                }
            }
        } else if block_cpu_pct <= 20 {
            if self.tier != QualityTier::Full
                && now_ns.saturating_sub(self.last_tier_change_ns) >= self.promotion_cooldown_ns
            {
                self.tier = self.tier.promote_one();
                if self.tier == QualityTier::Full {
                    self.shed_reason = None;
                    self.clean_full_since_ns = now_ns;
                }
                self.last_tier_change_ns = now_ns;
            } else if self.tier == QualityTier::Full
                && self.bypass_strikes > 0
                && now_ns.saturating_sub(self.clean_full_since_ns) >= CHARM_STRIKE_RESET_NS
            {
                self.reset_strikes();
            }
        }

        if matches!(
            self.tier,
            QualityTier::ShedOverlays | QualityTier::BypassDsp
        ) {
            self.protected_blocks = self.protected_blocks.saturating_add(1);
        }
        self.tier
    }

    /// Records a block that stayed dry because the charm is bypassed, and returns the tier for the next one.
    ///
    /// A charm that was shed for load or heat comes back one tier after the cooldown. One that ran out of fuel,
    /// trapped or made a non-finite sample would do it again: it stays bypassed until
    /// [`CharmLoadShedder::set_enabled`] switches it off and on.
    pub fn observe_bypassed_block(&mut self, now_ns: u64) -> QualityTier {
        if self.tier != QualityTier::BypassDsp {
            return self.tier;
        }
        self.protected_blocks = self.protected_blocks.saturating_add(1);
        self.ewma_cpu_pct = (u32::from(self.ewma_cpu_pct) * 7 / 8) as u16;
        let for_load = matches!(
            self.shed_reason,
            Some(ShedReason::CpuBudget | ShedReason::Thermal)
        );
        if for_load && now_ns.saturating_sub(self.last_tier_change_ns) >= self.promotion_cooldown_ns
        {
            self.tier = self.tier.promote_one();
            self.last_tier_change_ns = now_ns;
        }
        self.tier
    }

    /// Scrubs any non-finite (`NaN`/`±Inf`) charm samples back to `dry` (immediately shedding to
    /// [`QualityTier::BypassDsp`]) and enforces the `-0.3 dBTP` (`0.9660508`) output ceiling.
    pub fn sanitize_and_guard_output(
        &mut self,
        dry_left: &[f32],
        dry_right: &[f32],
        out_left: &mut [f32],
        out_right: &mut [f32],
        now_ns: u64,
    ) -> bool {
        let len = dry_left
            .len()
            .min(dry_right.len())
            .min(out_left.len())
            .min(out_right.len());
        let mut saw_non_finite = false;
        for i in 0..len {
            if !out_left[i].is_finite() || !out_right[i].is_finite() {
                saw_non_finite = true;
                break;
            }
        }
        if saw_non_finite {
            out_left[..len].copy_from_slice(&dry_left[..len]);
            out_right[..len].copy_from_slice(&dry_right[..len]);
            self.record_hard_bypass(ShedReason::NonFiniteOutput, now_ns);
            self.protected_blocks = self.protected_blocks.saturating_add(1);
            return false;
        }
        for i in 0..len {
            out_left[i] =
                out_left[i].clamp(-CHARM_OUTPUT_CEILING_LINEAR, CHARM_OUTPUT_CEILING_LINEAR);
            out_right[i] =
                out_right[i].clamp(-CHARM_OUTPUT_CEILING_LINEAR, CHARM_OUTPUT_CEILING_LINEAR);
        }
        true
    }
}

/// Zero-allocation audio-plane processor implemented by every runtime charm.
pub trait RuneCharmProcessor {
    /// Returns the charm's static manifest.
    fn manifest(&self) -> CharmManifest<'_>;

    /// Notifies the charm of a quality tier transition before rendering.
    fn set_quality(&mut self, tier: QualityTier);

    /// Whether the last block failed: the charm stopped in the middle of it, and the buffers hold the dry song and a
    /// silent overlay. A host fades out what was heard before and does not call the charm again until it is switched
    /// off and on. Only a charm in a sandbox can fail and still answer.
    fn failed(&self) -> bool {
        false
    }

    /// Renders processed song audio and optional additive overlay audio in-place.
    ///
    /// Implementations must never allocate, lock, block, or perform I/O.
    fn process_block(
        &mut self,
        frame: &MusicalLookaheadFrame,
        song_left: &mut [f32],
        song_right: &mut [f32],
        overlay_left: &mut [f32],
        overlay_right: &mut [f32],
    ) -> CharmOutput;

    /// Extended Runepact Wire callback consuming a full [`HorizonClockFrame`] and emitting
    /// zero-allocation [`CharmWireIntent`] and [`CharmMaterializationEvent`] messages.
    ///
    /// Defaults to delegating to [`RuneCharmProcessor::process_block`] and mapping [`WayfinderVote`].
    fn process_horizon_block(
        &mut self,
        horizon: &HorizonClockFrame,
        song_left: &mut [f32],
        song_right: &mut [f32],
        overlay_left: &mut [f32],
        overlay_right: &mut [f32],
    ) -> (CharmOutput, CharmWireIntent, CharmMaterializationEvent) {
        let out = self.process_block(
            &horizon.lookahead,
            song_left,
            song_right,
            overlay_left,
            overlay_right,
        );
        let intent = if out.vote.request_stay {
            CharmWireIntent::LatchHold { latched: true }
        } else if out.vote.energy_nudge_permille != 0 {
            let target = (i32::from(horizon.lookahead.energy_permille)
                + i32::from(out.vote.energy_nudge_permille))
            .clamp(0, 1000) as u16;
            CharmWireIntent::SetExpression {
                axis_index: 0,
                value_permille: target,
                ramp_ticks: horizon.lookahead.ticks_per_quarter,
            }
        } else {
            CharmWireIntent::None
        };
        (out, intent, CharmMaterializationEvent::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern crate std;

    #[test]
    fn a_refusal_says_what_to_do_and_is_an_error() {
        use std::string::ToString;

        let manifest = ManifestError::ForbiddenPermission("network");
        let error: &dyn core::error::Error = &PactViolation::InvalidManifest(manifest);
        assert_eq!(
            error.to_string(),
            "the charm asks for the permission `network`, which no charm gets. \
             Set it to false in the manifest"
        );
        assert!(
            PactViolation::ForbiddenRoleReplacement(0b101)
                .to_string()
                .contains("mask 0b00000101.")
        );
        let wire: &dyn core::error::Error =
            &wire::SascharmWireError::UnsupportedContainerVersion(9);
        assert!(wire.to_string().contains("version 9"));
    }

    fn base_manifest() -> CharmManifest<'static> {
        CharmManifest {
            id: "org.example.echo-charm",
            name: "Echo Charm",
            abi_version: CHARM_ABI_VERSION,
            powers: CharmPowers {
                traversal_steering: true,
                overlay_audio: true,
                master_fx: true,
            },
            permissions: CharmPermissions {
                coarse_context: true,
                ..CharmPermissions::default()
            },
        }
    }

    #[test]
    fn validates_safe_manifest_and_rejects_bad_abi_or_permissions() {
        assert_eq!(validate_charm_manifest(&base_manifest()), Ok(()));

        let mut wrong_abi = base_manifest();
        wrong_abi.abi_version = CHARM_ABI_VERSION + 1;
        assert_eq!(
            validate_charm_manifest(&wrong_abi),
            Err(ManifestError::AbiVersionMismatch {
                found: CHARM_ABI_VERSION + 1,
                expected: CHARM_ABI_VERSION,
            })
        );

        let mut net = base_manifest();
        net.permissions.network = true;
        assert_eq!(
            validate_charm_manifest(&net),
            Err(ManifestError::ForbiddenPermission("network"))
        );

        let mut fs_perm = base_manifest();
        fs_perm.permissions.filesystem = true;
        assert_eq!(
            validate_charm_manifest(&fs_perm),
            Err(ManifestError::ForbiddenPermission("filesystem"))
        );

        let mut clock = base_manifest();
        clock.permissions.wall_clock = true;
        assert_eq!(
            validate_charm_manifest(&clock),
            Err(ManifestError::ForbiddenPermission("wall_clock"))
        );

        let mut mic = base_manifest();
        mic.permissions.ambient_audio = true;
        assert_eq!(
            validate_charm_manifest(&mic),
            Err(ManifestError::ForbiddenPermission("ambient_audio"))
        );
        assert!(!mic.permissions.is_audio_plane_safe());
    }

    #[test]
    fn quality_tiers_order_from_full_to_bypass() {
        assert!(QualityTier::Full < QualityTier::Reduced);
        assert!(QualityTier::Reduced < QualityTier::ShedOverlays);
        assert!(QualityTier::ShedOverlays < QualityTier::BypassDsp);
    }

    #[test]
    fn standard_budget_matches_documented_thresholds() {
        let budget = CharmBudget::standard(48_000, 128);
        assert_eq!(budget.reduced_threshold_pct, 45);
        assert_eq!(budget.shed_overlays_threshold_pct, 60);
        assert_eq!(budget.bypass_threshold_pct, 70);
    }

    #[test]
    fn pact_enforcement_allows_drums_replacement_and_blocks_locked_vocals_or_harmony() {
        let mut desc = SascharmDescriptor {
            manifest: base_manifest(),
            replaced_roles_mask: STEM_ROLE_DRUMS,
            modifies_harmony: false,
            macro_count: 3,
        };
        let mut pact = CharmPactPolicy::default();
        assert_eq!(check_charm_against_pact(&desc, &pact), Ok(()));

        // Replacing locked vocals must fail.
        desc.replaced_roles_mask = STEM_ROLE_VOCALS;
        assert_eq!(
            check_charm_against_pact(&desc, &pact),
            Err(PactViolation::ForbiddenRoleReplacement(STEM_ROLE_VOCALS))
        );

        // Modifying harmony when locked_harmony == true must fail.
        desc.replaced_roles_mask = STEM_ROLE_DRUMS;
        desc.modifies_harmony = true;
        pact.locked_harmony = true;
        assert_eq!(
            check_charm_against_pact(&desc, &pact),
            Err(PactViolation::HarmonyLocked)
        );
    }

    #[test]
    fn fuel_budget_clamps_to_35_pct_and_horizon_computes_exact_downbeat_frames() {
        // Requesting 80% is clamped strictly to MAX_CHARM_CPU_BUDGET_PCT (35%).
        let fuel = CharmFuelBudget::for_block(48_000, 480, 100_000_000, 80);
        assert_eq!(fuel.ceiling_pct, 35);
        assert_eq!(fuel.block_duration_ns, 10_000_000);
        assert_eq!(fuel.max_fuel_per_block, 350_000);

        let horizon = HorizonClockFrame {
            lookahead: MusicalLookaheadFrame {
                sample_rate_hz: 96_000,
                ticks_per_quarter: 960,
                position_tick: 2_880,
                lookahead_ticks: 3_840,
                milli_bpm: 120_000,
                meter_numerator: 4,
                meter_denominator: 4,
                key_root_pc: 2,
                key_is_minor: true,
                energy_permille: 600,
                vocal_occupied: false,
            },
            downbeat_phase_ticks: 960,
            ticks_until_cutoff: 3_840,
            vocal_free_window_ticks: 7_680,
            next_drum_transient_ticks: 480,
            chord_interval_mask: 0b1000_1001,
            presentation_time_ns: 50_000_000,
            output_latency_ns: 5_000_000,
        };
        // 1 beat (960 ticks) at 120 BPM @ 96 kHz = 48,000 frames.
        assert_eq!(horizon.downbeat_offset_frames(), 48_000);
    }

    #[test]
    fn load_shedder_starts_disabled_enforces_10s_hysteresis_and_scrubs_nan_to_dry_rail() {
        let mut shedder = CharmLoadShedder::new_disabled();
        assert!(!shedder.is_enabled());
        shedder.set_enabled(true);

        // Over 35% ceiling demotes immediately to Reduced.
        assert_eq!(
            shedder.observe_block(45, false, false, 1_000_000_000),
            QualityTier::Reduced
        );
        // Low CPU 4 seconds later stays Reduced (10s anti-flutter cooldown).
        assert_eq!(
            shedder.observe_block(10, false, false, 5_000_000_000),
            QualityTier::Reduced
        );
        // At +10.5s, promotes back to Full.
        assert_eq!(
            shedder.observe_block(10, false, false, 11_500_000_000),
            QualityTier::Full
        );

        // Non-finite sample scrubs back to dry rail and sheds immediately to BypassDsp.
        let dry_l = [0.25f32, -0.25];
        let dry_r = [0.1f32, -0.1];
        let mut out_l = [f32::NAN, 1.5];
        let mut out_r = [0.5, -1.5];
        assert!(!shedder.sanitize_and_guard_output(
            &dry_l,
            &dry_r,
            &mut out_l,
            &mut out_r,
            12_000_000_000
        ));
        assert_eq!(out_l, dry_l);
        assert_eq!(out_r, dry_r);
        assert_eq!(shedder.snapshot().quality_tier, QualityTier::BypassDsp);
        assert_eq!(
            shedder.snapshot().shed_reason,
            Some(ShedReason::NonFiniteOutput)
        );
    }

    #[test]
    fn repeated_stalls_back_off_exponentially_and_reset_after_clean_minute() {
        let mut shedder = CharmLoadShedder::new_enabled();
        let mut now = 1_000_000_000u64;

        // 1st stall -> 10s cooldown.
        assert_eq!(
            shedder.observe_block(120, false, true, now),
            QualityTier::BypassDsp
        );
        assert_eq!(shedder.promotion_cooldown_ns(), 10_000_000_000);

        // 2nd stall -> 20s cooldown.
        now += 10_500_000_000;
        assert_eq!(
            shedder.observe_block(5, false, false, now),
            QualityTier::ShedOverlays
        );
        now += 1_000_000;
        assert_eq!(
            shedder.observe_block(150, false, true, now),
            QualityTier::BypassDsp
        );
        assert_eq!(shedder.promotion_cooldown_ns(), 20_000_000_000);

        // At +15s (< 20s), still held in BypassDsp!
        assert_eq!(
            shedder.observe_block(5, false, false, now + 15_000_000_000),
            QualityTier::BypassDsp
        );

        // 3rd stall -> 40s cooldown.
        now += 21_000_000_000;
        assert_eq!(
            shedder.observe_block(150, true, false, now),
            QualityTier::BypassDsp
        );
        assert_eq!(shedder.promotion_cooldown_ns(), 40_000_000_000);

        // Recover step-by-step (3 steps * 40s) back to Full, then run clean for 60s -> resets to 10s.
        for expected in [
            QualityTier::ShedOverlays,
            QualityTier::Reduced,
            QualityTier::Full,
        ] {
            now += 40_500_000_000;
            assert_eq!(shedder.observe_block(5, false, false, now), expected);
        }
        assert_eq!(shedder.promotion_cooldown_ns(), 40_000_000_000);

        // 30s clean at Full: not yet reset.
        assert_eq!(
            shedder.observe_block(5, false, false, now + 30_000_000_000),
            QualityTier::Full
        );
        assert_eq!(shedder.promotion_cooldown_ns(), 40_000_000_000);

        // 60s clean at Full: strike counter resets back to 10s!
        now += 60_500_000_000;
        assert_eq!(
            shedder.observe_block(5, false, false, now),
            QualityTier::Full
        );
        assert_eq!(shedder.promotion_cooldown_ns(), 10_000_000_000);
    }

    #[test]
    fn a_charm_shed_for_load_comes_back_after_the_cooldown_and_a_faulty_one_when_switched_on_again()
    {
        const SECOND: u64 = 1_000_000_000;
        let mut shedder = CharmLoadShedder::new_enabled();
        for block in 0..3 {
            shedder.observe_block(60, false, false, SECOND + block);
        }
        assert_eq!(shedder.snapshot().quality_tier, QualityTier::BypassDsp);
        let protected = shedder.snapshot().protected_blocks;
        assert_eq!(
            shedder.observe_bypassed_block(10 * SECOND),
            QualityTier::BypassDsp
        );
        assert_eq!(
            shedder.observe_bypassed_block(11 * SECOND + 2),
            QualityTier::ShedOverlays
        );
        assert_eq!(shedder.snapshot().protected_blocks, protected + 2);

        for (out_of_fuel, trapped) in [(true, false), (false, true)] {
            shedder.observe_block(5, out_of_fuel, trapped, 20 * SECOND);
            assert_eq!(
                shedder.observe_bypassed_block(1000 * SECOND),
                QualityTier::BypassDsp
            );
            // "On" while it is on is no new chance.
            shedder.set_enabled(true);
            assert_eq!(shedder.snapshot().quality_tier, QualityTier::BypassDsp);
            shedder.set_enabled(false);
            shedder.set_enabled(true);
            assert_eq!(shedder.snapshot().quality_tier, QualityTier::Full);
            assert_eq!(shedder.snapshot().shed_reason, None);
        }
    }
}
