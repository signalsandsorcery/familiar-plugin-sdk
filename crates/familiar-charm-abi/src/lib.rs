//! `familiar-charm-abi`: runtime plugin contract for interactive music charms.
//!
//! Defines the ABI version, least-privilege permission envelope, lookahead musical
//! context frame, graduated 4-stage load-shedding tiers, and the zero-allocation
//! [`RuneCharmProcessor`] trait used by audio hosts to protect base audio playback.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// Current ABI version for interactive charm processors.
pub const CHARM_ABI_VERSION: u32 = 1;

/// Maximum safe stereo frames per charm render call without splitting.
pub const MAX_CHARM_BLOCK_FRAMES: usize = 4096;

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
    /// Maximum microseconds allowed before Stage 2 (`Reduced`).
    pub reduced_threshold_pct: u8,
    /// Maximum percentage of callback duration before Stage 3 (`ShedOverlays`).
    pub shed_overlays_threshold_pct: u8,
    /// Maximum percentage of callback duration before Stage 4 (`BypassDsp`).
    pub bypass_threshold_pct: u8,
}

impl CharmBudget {
    /// Standard default thresholds protecting base playback continuity.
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

/// Zero-allocation audio-plane processor implemented by every runtime charm.
pub trait RuneCharmProcessor {
    /// Returns the charm's static manifest.
    fn manifest(&self) -> CharmManifest<'_>;

    /// Notifies the charm of a quality tier transition before rendering.
    fn set_quality(&mut self, tier: QualityTier);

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
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
