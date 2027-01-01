//! ~100-line copy-pasteable starter template showing how a developer or coding agent creates
//! and headlessly verifies a zero-allocation `#![no_std]`-compatible `.sascharm` plugin.
//!
//! Run with: `cargo run -p familiar-charm-abi --example starter_charm`
#![forbid(unsafe_code)]

use familiar_charm_abi::{
    CHARM_ABI_VERSION, CHARM_OUTPUT_CEILING_LINEAR, CharmLoadShedder, CharmManifest, CharmOutput,
    CharmPactPolicy, CharmPermissions, CharmPowers, HorizonClockFrame, MusicalLookaheadFrame,
    QualityTier, RuneCharmProcessor, SascharmDescriptor, check_charm_against_pact,
};

/// Minimal beat-pulsing tremolo charm (`org.example.pulse-charm`).
struct BeatPulseCharm {
    depth: f32,
    tier: QualityTier,
}

impl BeatPulseCharm {
    const fn new(depth: f32) -> Self {
        Self {
            depth,
            tier: QualityTier::Full,
        }
    }

    const fn descriptor() -> SascharmDescriptor<'static> {
        SascharmDescriptor {
            manifest: CharmManifest {
                id: "org.example.pulse-charm",
                name: "Beat Pulse Starter",
                abi_version: CHARM_ABI_VERSION,
                powers: CharmPowers {
                    traversal_steering: false,
                    overlay_audio: false,
                    master_fx: true,
                },
                permissions: CharmPermissions {
                    network: false,
                    filesystem: false,
                    wall_clock: false,
                    ambient_audio: false,
                    coarse_context: false,
                    voice_intent: false,
                },
            },
            replaced_roles_mask: 0,
            modifies_harmony: false,
            macro_count: 1,
        }
    }
}

impl RuneCharmProcessor for BeatPulseCharm {
    fn manifest(&self) -> CharmManifest<'_> {
        Self::descriptor().manifest
    }

    fn set_quality(&mut self, tier: QualityTier) {
        self.tier = tier;
    }

    fn process_block(
        &mut self,
        frame: &MusicalLookaheadFrame,
        song_left: &mut [f32],
        song_right: &mut [f32],
        _overlay_left: &mut [f32],
        _overlay_right: &mut [f32],
    ) -> CharmOutput {
        if self.tier == QualityTier::BypassDsp {
            return CharmOutput::default();
        }
        let tpq = u64::from(frame.ticks_per_quarter.max(1));
        let beat_phase = (frame.position_tick % tpq) as f32 / (tpq as f32);
        // Triangle LFO locked to rational beat phase (zero trig, zero heap allocations).
        let tri = 1.0 - (2.0 * beat_phase - 1.0).abs();
        let gain = 1.0 - self.depth * 0.5 * tri;
        for (l, r) in song_left.iter_mut().zip(song_right.iter_mut()) {
            *l *= gain;
            *r *= gain;
        }
        CharmOutput::default()
    }
}

fn main() {
    // 1. Verify real-time least-privilege manifest and artist constitutional pact compliance.
    let pact = CharmPactPolicy::default();
    check_charm_against_pact(&BeatPulseCharm::descriptor(), &pact)
        .expect("starter charm must obey audio-plane and artist pact rules");

    // 2. Drive headless blocks through CharmLoadShedder and verify bounded finite audio.
    let mut charm = BeatPulseCharm::new(0.4);
    let mut shedder = CharmLoadShedder::new_enabled();
    let dry = [0.5f32; 128];
    let mut left = dry;
    let mut right = dry;
    let mut ov_l = [0.0f32; 128];
    let mut ov_r = [0.0f32; 128];

    let horizon = HorizonClockFrame {
        lookahead: MusicalLookaheadFrame {
            sample_rate_hz: 48_000,
            ticks_per_quarter: 960,
            position_tick: 480,
            lookahead_ticks: 3_840,
            milli_bpm: 120_000,
            meter_numerator: 4,
            meter_denominator: 4,
            key_root_pc: 0,
            key_is_minor: false,
            energy_permille: 500,
            vocal_occupied: false,
        },
        downbeat_phase_ticks: 3_360,
        ticks_until_cutoff: 3_840,
        vocal_free_window_ticks: 3_840,
        next_drum_transient_ticks: 480,
        chord_interval_mask: 0b1001_0001,
        presentation_time_ns: 0,
        output_latency_ns: 0,
    };

    let _ = charm.process_horizon_block(&horizon, &mut left, &mut right, &mut ov_l, &mut ov_r);
    let clean = shedder.sanitize_and_guard_output(&dry, &dry, &mut left, &mut right, 1_000_000);
    assert!(clean, "starter charm emitted non-finite samples");
    assert!(
        left.iter()
            .chain(right.iter())
            .all(|s| s.abs() <= CHARM_OUTPUT_CEILING_LINEAR)
    );
}
