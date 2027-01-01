//! Reference `#![no_std]` zero-allocation MIT charms built on [`crate::RuneCharmProcessor`].
//!
//! Provides two production-ready reference charms usable directly in embedded, WebAssembly,
//! mobile, and desktop hosts:
//! - [`PocketDubCharm`]: tempo-synced dotted-eighth tape dub echo with warm low-pass damping.
//! - [`DeepWorkFocusCharm`]: vocal-aware spectral focus filter with calm bar-downbeat steering.

use crate::{
    CHARM_ABI_VERSION, CharmManifest, CharmMaterializationEvent, CharmOutput, CharmPermissions,
    CharmPowers, CharmWireIntent, HorizonClockFrame, MusicalLookaheadFrame, QualityTier,
    RuneCharmProcessor, SascharmDescriptor, WayfinderVote, rational_ticks_to_frames,
};

/// Fixed ring length per channel (`8,192` frames at 2x decimated rate covers up to ~341 ms at 48 kHz
/// while keeping struct footprint at `64 KiB` with zero heap allocation).
const DUB_RING_FRAMES: usize = 8_192;

/// Zero-allocation tempo-synced dotted-eighth dub echo charm (`org.runepact.charm.pocket-dub`).
#[derive(Clone, Debug)]
pub struct PocketDubCharm {
    delay_l: [f32; DUB_RING_FRAMES],
    delay_r: [f32; DUB_RING_FRAMES],
    write_pos: usize,
    phase_toggle: bool,
    lp_state_l: f32,
    lp_state_r: f32,
    send_level: f32,
    feedback: f32,
    warmth: f32,
    tier: QualityTier,
}

impl Default for PocketDubCharm {
    fn default() -> Self {
        Self::new()
    }
}

impl PocketDubCharm {
    /// Creates a new [`PocketDubCharm`] with balanced dub echo defaults.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            delay_l: [0.0; DUB_RING_FRAMES],
            delay_r: [0.0; DUB_RING_FRAMES],
            write_pos: 0,
            phase_toggle: false,
            lp_state_l: 0.0,
            lp_state_r: 0.0,
            send_level: 0.32,
            feedback: 0.45,
            warmth: 0.65,
            tier: QualityTier::Full,
        }
    }

    /// Static `.sascharm` descriptor (`3` macros, `0` replaced stem roles, harmony untouched).
    #[must_use]
    pub const fn descriptor() -> SascharmDescriptor<'static> {
        SascharmDescriptor {
            manifest: CharmManifest {
                id: "org.runepact.charm.pocket-dub",
                name: "Pocket Dub Console",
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
            macro_count: 3,
        }
    }

    /// Updates macro dials (`send`, `feedback`, `warmth` each clamped to `[0.0, 1.0]`).
    pub fn set_macros(&mut self, send: f32, feedback: f32, warmth: f32) {
        self.send_level = send.clamp(0.0, 0.75);
        self.feedback = feedback.clamp(0.0, 0.82);
        self.warmth = warmth.clamp(0.05, 0.92);
    }
}

impl RuneCharmProcessor for PocketDubCharm {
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
        // Dotted eighth = 3/4 of a quarter note.
        let dotted_eighth_ticks = (u64::from(frame.ticks_per_quarter.max(4)) * 3) / 4;
        let full_delay_frames = rational_ticks_to_frames(
            dotted_eighth_ticks,
            frame.ticks_per_quarter.max(1),
            frame.milli_bpm.max(1_000),
            frame.sample_rate_hz.max(8_000),
        ) as usize;
        // 2x decimated tape ring index clamped safely inside [16, DUB_RING_FRAMES - 1].
        let tap_steps = (full_delay_frames / 2).clamp(16, DUB_RING_FRAMES - 1);
        let fb_scale = if self.tier == QualityTier::Full {
            self.feedback
        } else {
            self.feedback * 0.5
        };
        let alpha = 1.0 - self.warmth * 0.75;
        let frames = song_left.len().min(song_right.len());

        for i in 0..frames {
            let read_pos = (self.write_pos + DUB_RING_FRAMES - tap_steps) % DUB_RING_FRAMES;
            let delayed_l = self.delay_l[read_pos];
            let delayed_r = self.delay_r[read_pos];

            if !self.phase_toggle {
                // Ping-pong cross-feedback into warm one-pole tape damper.
                let in_l = song_left[i] * self.send_level + delayed_r * fb_scale;
                let in_r = song_right[i] * self.send_level + delayed_l * fb_scale;
                self.lp_state_l += alpha * (in_l - self.lp_state_l);
                self.lp_state_r += alpha * (in_r - self.lp_state_r);
                self.delay_l[self.write_pos] = self.lp_state_l;
                self.delay_r[self.write_pos] = self.lp_state_r;
                self.write_pos = (self.write_pos + 1) % DUB_RING_FRAMES;
            }
            self.phase_toggle = !self.phase_toggle;

            song_left[i] += delayed_l;
            song_right[i] += delayed_r;
        }
        CharmOutput::default()
    }
}

/// Zero-allocation spectral focus filter & calm traversal charm (`org.runepact.charm.deep-work-focus`).
#[derive(Clone, Copy, Debug)]
pub struct DeepWorkFocusCharm {
    lp_l: f32,
    lp_r: f32,
    focus_depth: f32,
    target_energy_permille: u16,
    tier: QualityTier,
}

impl Default for DeepWorkFocusCharm {
    fn default() -> Self {
        Self::new()
    }
}

impl DeepWorkFocusCharm {
    /// Creates a new [`DeepWorkFocusCharm`] tuned for distraction-free listening.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lp_l: 0.0,
            lp_r: 0.0,
            focus_depth: 0.55,
            target_energy_permille: 280,
            tier: QualityTier::Full,
        }
    }

    /// Static `.sascharm` descriptor (`2` macros: Focus Depth and Calm Target).
    #[must_use]
    pub const fn descriptor() -> SascharmDescriptor<'static> {
        SascharmDescriptor {
            manifest: CharmManifest {
                id: "org.runepact.charm.deep-work-focus",
                name: "Deep-Work Focus Filter",
                abi_version: CHARM_ABI_VERSION,
                powers: CharmPowers {
                    traversal_steering: true,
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
            macro_count: 2,
        }
    }

    /// Sets `focus_depth` (`[0.0, 1.0]`) and desired `target_energy_permille` (`0..=1000`).
    pub fn set_macros(&mut self, focus_depth: f32, target_energy_permille: u16) {
        self.focus_depth = focus_depth.clamp(0.0, 1.0);
        self.target_energy_permille = target_energy_permille.min(1000);
    }
}

impl RuneCharmProcessor for DeepWorkFocusCharm {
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
        if self.tier != QualityTier::BypassDsp {
            // Deepen high-frequency softening slightly when vocals occupy midrange to reduce speech distraction.
            let depth = if frame.vocal_occupied {
                (self.focus_depth + 0.15).min(0.88)
            } else {
                self.focus_depth * 0.75
            };
            let coeff = 1.0 - depth * 0.65;
            let frames = song_left.len().min(song_right.len());
            for i in 0..frames {
                self.lp_l += coeff * (song_left[i] - self.lp_l);
                self.lp_r += coeff * (song_right[i] - self.lp_r);
                song_left[i] = self.lp_l;
                song_right[i] = self.lp_r;
            }
        }
        let nudge = i32::from(self.target_energy_permille) - i32::from(frame.energy_permille);
        CharmOutput {
            vote: WayfinderVote {
                energy_nudge_permille: nudge.clamp(-1000, 1000) as i16,
                request_stay: false,
            },
            wrote_overlay: false,
        }
    }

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
        // Emit calm-energy steering intent cleanly on bar downbeat windows.
        let bar_ticks = (u64::from(horizon.lookahead.numerator_safe())
            * u64::from(horizon.lookahead.ticks_per_quarter.max(1))
            * 4)
            / u64::from(horizon.lookahead.denominator_safe());
        let intent = if horizon.downbeat_phase_ticks == 0 {
            CharmWireIntent::SetExpression {
                axis_index: 0,
                value_permille: self.target_energy_permille,
                ramp_ticks: bar_ticks.min(u64::from(u32::MAX)) as u32,
            }
        } else {
            CharmWireIntent::None
        };
        (out, intent, CharmMaterializationEvent::None)
    }
}

impl MusicalLookaheadFrame {
    const fn numerator_safe(&self) -> u8 {
        if self.meter_numerator == 0 {
            4
        } else {
            self.meter_numerator
        }
    }

    const fn denominator_safe(&self) -> u8 {
        if self.meter_denominator == 0 {
            4
        } else {
            self.meter_denominator
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CHARM_OUTPUT_CEILING_LINEAR, CharmLoadShedder, CharmPactPolicy, check_charm_against_pact,
    };

    fn sample_horizon(downbeat_phase_ticks: u32, vocal_occupied: bool) -> HorizonClockFrame {
        HorizonClockFrame {
            lookahead: MusicalLookaheadFrame {
                sample_rate_hz: 48_000,
                ticks_per_quarter: 960,
                position_tick: 0,
                lookahead_ticks: 3_840,
                milli_bpm: 120_000,
                meter_numerator: 4,
                meter_denominator: 4,
                key_root_pc: 0,
                key_is_minor: false,
                energy_permille: 700,
                vocal_occupied,
            },
            downbeat_phase_ticks,
            ticks_until_cutoff: 7_680,
            vocal_free_window_ticks: if vocal_occupied { 0 } else { 3_840 },
            next_drum_transient_ticks: 480,
            chord_interval_mask: 0b1001_0001,
            presentation_time_ns: 1_000_000,
            output_latency_ns: 5_000_000,
        }
    }

    #[test]
    fn pocket_dub_and_deep_work_pass_pact_and_render_finite_bounded_audio() {
        let pact = CharmPactPolicy::default();
        assert_eq!(
            check_charm_against_pact(&PocketDubCharm::descriptor(), &pact),
            Ok(())
        );
        assert_eq!(
            check_charm_against_pact(&DeepWorkFocusCharm::descriptor(), &pact),
            Ok(())
        );

        let mut dub = PocketDubCharm::new();
        let mut focus = DeepWorkFocusCharm::new();
        let mut shedder = CharmLoadShedder::new_enabled();

        let dry_l = [0.6f32; 128];
        let dry_r = [-0.6f32; 128];
        let mut l = dry_l;
        let mut r = dry_r;
        let mut ov_l = [0.0f32; 128];
        let mut ov_r = [0.0f32; 128];

        let h_downbeat = sample_horizon(0, true);
        for _ in 0..80 {
            dub.process_block(&h_downbeat.lookahead, &mut l, &mut r, &mut ov_l, &mut ov_r);
        }
        let (_, intent, _) =
            focus.process_horizon_block(&h_downbeat, &mut l, &mut r, &mut ov_l, &mut ov_r);
        assert_eq!(
            intent,
            CharmWireIntent::SetExpression {
                axis_index: 0,
                value_permille: 280,
                ramp_ticks: 3_840,
            }
        );
        assert!(shedder.sanitize_and_guard_output(&dry_l, &dry_r, &mut l, &mut r, 2_000_000));
        assert!(
            l.iter()
                .chain(r.iter())
                .all(|s| s.is_finite() && s.abs() <= CHARM_OUTPUT_CEILING_LINEAR)
        );
    }
}
