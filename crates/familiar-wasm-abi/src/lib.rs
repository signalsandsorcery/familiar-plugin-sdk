//! `familiar-wasm-abi`: versioned `no_std` DSP processor ABI (`FAMILIAR_ABI_V1`).
//!
//! Kept strictly separate from panel authority checks (`familiar-panel-auth`). Enables one Rust DSP
//! processor to target native `leyline::Node` and `wasm32` (`AudioWorklet` / iOS `wasmi`).
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::print_stderr, clippy::print_stdout)]

/// ABI magic version (`"FAMP"` + v1).
pub const FAMILIAR_ABI_V1: u32 = 0x4641_4D01;

/// ABI magic version (`"FAMP"` + v2: sample-accurate parameter automation, note/MPE events, and multi-bus I/O).
pub const FAMILIAR_ABI_V2: u32 = 0x4641_4D02;

/// Maximum number of planar channels supported by zero-allocation sub-block slicing in [`FamiliarProcessor::process_events`].
pub const MAX_PROCESSOR_CHANNELS: usize = 32;

/// ABI compatibility error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiError {
    /// Processor reported an unsupported ABI version.
    UnsupportedAbiVersion {
        /// Version reported by the processor.
        found: u32,
        /// Version required by the host.
        expected: u32,
    },
}

impl core::fmt::Display for AbiError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            AbiError::UnsupportedAbiVersion { found, expected } => write!(
                f,
                "the processor reports ABI {found:#010x} and this host needs {expected:#010x}. Build the processor against \
                 the host's version of familiar-wasm-abi"
            ),
        }
    }
}

impl core::error::Error for AbiError {}

/// Parameter descriptor exposed by a Familiar processor.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamDescriptor {
    /// Stable parameter ID.
    pub id: u32,
    /// Minimum normalized/plain value.
    pub min: f32,
    /// Maximum value.
    pub max: f32,
    /// Default value.
    pub default: f32,
}

/// Static processor metadata returned at instantiation.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessorInfo {
    /// Must equal [`FAMILIAR_ABI_V1`].
    pub abi_version: u32,
    /// Number of audio input channels (`0` for synths/generators).
    pub audio_inputs: u16,
    /// Number of audio output channels.
    pub audio_outputs: u16,
    /// Declared algorithmic latency in samples (for `Leyline` PDC).
    pub latency_samples: u32,
    /// Number of parameters.
    pub param_count: u32,
}

/// Validates a processor's ABI version against [`FAMILIAR_ABI_V1`].
pub fn check_abi_version(info: ProcessorInfo) -> Result<(), AbiError> {
    if info.abi_version != FAMILIAR_ABI_V1 {
        return Err(AbiError::UnsupportedAbiVersion {
            found: info.abi_version,
            expected: FAMILIAR_ABI_V1,
        });
    }
    Ok(())
}

/// Validates a processor's ABI version against [`FAMILIAR_ABI_V1`] or [`FAMILIAR_ABI_V2`], returning the matched version.
pub fn check_abi_v1_or_v2(info: ProcessorInfo) -> Result<u32, AbiError> {
    if info.abi_version == FAMILIAR_ABI_V1 || info.abi_version == FAMILIAR_ABI_V2 {
        Ok(info.abi_version)
    } else {
        Err(AbiError::UnsupportedAbiVersion {
            found: info.abi_version,
            expected: FAMILIAR_ABI_V2,
        })
    }
}

/// Multi-bus channel counts declared by a [`FAMILIAR_ABI_V2`] processor.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusLayout {
    /// Main input bus channel count (`0` for generators).
    pub main_inputs: u16,
    /// Auxiliary / sidechain input bus channel count (`0` when unused).
    pub sidechain_inputs: u16,
    /// Main output bus channel count.
    pub main_outputs: u16,
    /// Auxiliary output bus channel count (`0` when unused).
    pub aux_outputs: u16,
}

/// Sample-stamped parameter automation point within an audio block (`FAMILIAR_ABI_V2`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedParam {
    /// 0-indexed frame offset within the block.
    pub frame: u32,
    /// Stable parameter ID.
    pub id: u32,
    /// Target parameter value.
    pub value: f32,
}

/// MIDI or per-note MPE expression event delivered to a [`FAMILIAR_ABI_V2`] processor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProcessorNoteEvent {
    /// 3-byte MIDI 1.0 channel message (`[status, data1, data2]`).
    Midi([u8; 3]),
    /// Per-note expression (`note_id`, `kind`: 0=Tuning, 1=Volume, 2=Pan, 3=Timbre, 4=Pressure, `value`).
    NoteExpression {
        /// Active note identifier.
        note_id: u32,
        /// Expression dimension code.
        kind: u8,
        /// Expression value.
        value: f32,
    },
}

/// Sample-stamped note or MPE event within an audio block (`FAMILIAR_ABI_V2`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedNoteEvent {
    /// 0-indexed frame offset within the block.
    pub frame: u32,
    /// Note or expression payload.
    pub event: ProcessorNoteEvent,
}

/// Portable processor trait implemented by Rust DSP nodes and wrapped by either `leyline::Node`
/// or `wasm32` C-ABI exports.
pub trait FamiliarProcessor {
    /// Static metadata.
    fn info(&self) -> ProcessorInfo;
    /// Parameter descriptors.
    fn params(&self) -> &[ParamDescriptor];
    /// Called off the audio thread before processing starts.
    fn prepare(&mut self, sample_rate: u32, max_frames: usize);
    /// Sets a parameter value (audio-thread safe, no allocation). A value that is not finite is ignored: one bad
    /// automation point must not silence a processor for good.
    fn set_param(&mut self, id: u32, value: f32);
    /// Processes one planar block (`inputs[ch][..frames]` -> `outputs[ch][..frames]`).
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize);

    /// Multi-bus I/O layout (`FAMILIAR_ABI_V2`). Defaults to a single main input/output bus matching [`FamiliarProcessor::info`].
    fn bus_layout(&self) -> BusLayout {
        let info = self.info();
        BusLayout {
            main_inputs: info.audio_inputs,
            sidechain_inputs: 0,
            main_outputs: info.audio_outputs,
            aux_outputs: 0,
        }
    }

    /// Delivers one MIDI or per-note MPE expression event (`FAMILIAR_ABI_V2`). Default is a no-op for pure audio FX.
    fn on_note_event(&mut self, _event: ProcessorNoteEvent) {}

    /// Processes `frames` with sample-accurate parameter automation (`params`, sorted by `frame`) and
    /// note/expression events (`notes`, sorted by `frame`) (`FAMILIAR_ABI_V2`).
    ///
    /// By default, splits `[0..frames)` at exact event offsets without heap allocation and invokes
    /// [`FamiliarProcessor::set_param`], [`FamiliarProcessor::on_note_event`], and [`FamiliarProcessor::process`].
    fn process_events(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
        params: &[TimedParam],
        notes: &[TimedNoteEvent],
    ) {
        if params.is_empty() && notes.is_empty() {
            self.process(inputs, outputs, frames);
            return;
        }
        let in_ch = inputs.len().min(MAX_PROCESSOR_CHANNELS);
        let out_ch = outputs.len().min(MAX_PROCESSOR_CHANNELS);
        let mut p_idx = 0usize;
        let mut n_idx = 0usize;
        let mut pos = 0usize;

        while pos < frames {
            while let Some(p) = params.get(p_idx).filter(|p| (p.frame as usize) <= pos) {
                self.set_param(p.id, p.value);
                p_idx += 1;
            }
            while let Some(n) = notes.get(n_idx).filter(|n| (n.frame as usize) <= pos) {
                self.on_note_event(n.event);
                n_idx += 1;
            }
            let next_p = params
                .get(p_idx)
                .map(|p| (p.frame as usize).min(frames))
                .unwrap_or(frames);
            let next_n = notes
                .get(n_idx)
                .map(|n| (n.frame as usize).min(frames))
                .unwrap_or(frames);
            let end = next_p.min(next_n).max(pos + 1).min(frames);
            let seg = end - pos;

            let mut in_slices: [&[f32]; MAX_PROCESSOR_CHANNELS] = [&[]; MAX_PROCESSOR_CHANNELS];
            for (c, slot) in in_slices.iter_mut().enumerate().take(in_ch) {
                let ch_buf = inputs[c];
                *slot = if pos < ch_buf.len() {
                    let hi = end.min(ch_buf.len());
                    &ch_buf[pos..hi]
                } else {
                    &[]
                };
            }
            // Split output slices cleanly for `[pos..end)` across `out_ch` channels.
            let mut out_tmp: [&mut [f32]; MAX_PROCESSOR_CHANNELS] = Default::default();
            for (c, out_buf) in outputs.iter_mut().enumerate().take(out_ch) {
                if pos < out_buf.len() {
                    let hi = end.min(out_buf.len());
                    out_tmp[c] = &mut out_buf[pos..hi];
                }
            }
            self.process(&in_slices[..in_ch], &mut out_tmp[..out_ch], seg);
            pos = end;
        }
        for p in &params[p_idx..] {
            self.set_param(p.id, p.value);
        }
        for n in &notes[n_idx..] {
            self.on_note_event(n.event);
        }
    }
}

/// Validates `proc.info()` against `host_abi` (must equal [`FAMILIAR_ABI_V1`]) and processes one block.
pub fn validate_and_process<P: FamiliarProcessor>(
    proc: &mut P,
    host_abi: u32,
    inputs: &[&[f32]],
    outputs: &mut [&mut [f32]],
    frames: usize,
) -> Result<(), AbiError> {
    let info = proc.info();
    if info.abi_version != host_abi {
        return Err(AbiError::UnsupportedAbiVersion {
            found: info.abi_version,
            expected: host_abi,
        });
    }
    check_abi_version(info)?;
    proc.process(inputs, outputs, frames);
    Ok(())
}

/// Validates `proc.info()` against `host_abi` (accepting [`FAMILIAR_ABI_V1`] or [`FAMILIAR_ABI_V2`]) and
/// runs [`FamiliarProcessor::process_events`] with sample-accurate automation and note events.
pub fn validate_and_process_v2<P: FamiliarProcessor>(
    proc: &mut P,
    host_abi: u32,
    inputs: &[&[f32]],
    outputs: &mut [&mut [f32]],
    frames: usize,
    params: &[TimedParam],
    notes: &[TimedNoteEvent],
) -> Result<(), AbiError> {
    let info = proc.info();
    if info.abi_version != host_abi {
        return Err(AbiError::UnsupportedAbiVersion {
            found: info.abi_version,
            expected: host_abi,
        });
    }
    check_abi_v1_or_v2(info)?;
    proc.process_events(inputs, outputs, frames, params, notes);
    Ok(())
}

/// Portable stereo gain processor implementing [`FamiliarProcessor`] for `AudioWorklet` / `leyline`.
#[derive(Clone, Copy, Debug)]
pub struct GainProcessor {
    gain: f32,
}

impl Default for GainProcessor {
    fn default() -> Self {
        Self { gain: 1.0 }
    }
}

impl FamiliarProcessor for GainProcessor {
    fn info(&self) -> ProcessorInfo {
        ProcessorInfo {
            abi_version: FAMILIAR_ABI_V1,
            audio_inputs: 2,
            audio_outputs: 2,
            latency_samples: 0,
            param_count: 1,
        }
    }

    fn params(&self) -> &[ParamDescriptor] {
        &[ParamDescriptor {
            id: 0,
            min: 0.0,
            max: 2.0,
            default: 1.0,
        }]
    }

    fn prepare(&mut self, _sample_rate: u32, _max_frames: usize) {}

    fn set_param(&mut self, id: u32, value: f32) {
        if id == 0 && value.is_finite() {
            self.gain = value.clamp(0.0, 2.0);
        }
    }

    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize) {
        for (ch, out) in outputs.iter_mut().enumerate() {
            let frames = frames.min(out.len());
            let inp = inputs.get(ch).copied().unwrap_or_default();
            let n = frames.min(inp.len());
            for (o, i) in out[..n].iter_mut().zip(inp) {
                *o = i * self.gain;
            }
            // What no input feeds is silent, never what the buffer held before.
            out[n..frames].fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One stereo block of `frames` ones and minus ones through `node`; the outputs held 9.0 before.
    fn block(node: &mut GainProcessor, frames: usize) -> ([f32; 4], [f32; 4]) {
        let (l, r) = ([1.0f32; 4], [-1.0f32; 4]);
        let (mut out_l, mut out_r) = ([9.0f32; 4], [9.0f32; 4]);
        node.process(&[&l, &r], &mut [&mut out_l, &mut out_r], frames);
        (out_l, out_r)
    }

    #[test]
    fn another_abi_version_is_refused_with_both_versions() {
        let info = GainProcessor::default().info();
        assert_eq!(check_abi_version(info), Ok(()));
        let old = ProcessorInfo {
            abi_version: 0x4641_4D99,
            ..info
        };
        assert_eq!(
            check_abi_version(old),
            Err(AbiError::UnsupportedAbiVersion {
                found: 0x4641_4D99,
                expected: FAMILIAR_ABI_V1
            })
        );
    }

    /// A processor that says another version, and counts the blocks it was given.
    struct Other {
        version: u32,
        blocks: usize,
    }

    impl FamiliarProcessor for Other {
        fn info(&self) -> ProcessorInfo {
            ProcessorInfo {
                abi_version: self.version,
                audio_inputs: 0,
                audio_outputs: 0,
                latency_samples: 0,
                param_count: 0,
            }
        }
        fn params(&self) -> &[ParamDescriptor] {
            &[]
        }
        fn prepare(&mut self, _: u32, _: usize) {}
        fn set_param(&mut self, _: u32, _: f32) {}
        fn process(&mut self, _: &[&[f32]], _: &mut [&mut [f32]], _: usize) {
            self.blocks += 1;
        }
    }

    #[test]
    fn a_refused_processor_never_gets_a_block() {
        let next = FAMILIAR_ABI_V1 + 1;
        for (version, host, runs) in [
            (FAMILIAR_ABI_V1, FAMILIAR_ABI_V1, true),
            (next, FAMILIAR_ABI_V1, false),
            (FAMILIAR_ABI_V1, next, false),
            // Both sides agree on a version this crate does not know.
            (next, next, false),
        ] {
            let mut p = Other { version, blocks: 0 };
            let done = validate_and_process(&mut p, host, &[], &mut [], 0);
            assert_eq!(done.is_ok(), runs, "{version:x} on {host:x}");
            assert_eq!(p.blocks, usize::from(runs), "{version:x} on {host:x}");
        }
    }

    #[test]
    fn the_gain_scales_each_channel_and_keeps_its_range() {
        let mut node = GainProcessor::default();
        node.prepare(48_000, 128);
        assert_eq!(block(&mut node, 4), ([1.0; 4], [-1.0; 4]), "1 at first");
        for (set, heard) in [(0.5, 0.5), (0.0, 0.0), (5.0, 2.0), (-1.0, 0.0)] {
            node.set_param(0, set);
            assert_eq!(block(&mut node, 4), ([heard; 4], [-heard; 4]), "{set}");
        }
        node.set_param(0, 0.25);
        node.set_param(1, 2.0);
        assert_eq!(
            block(&mut node, 4).0,
            [0.25; 4],
            "an unknown id changes nothing"
        );
    }

    #[test]
    fn a_value_that_is_no_number_changes_nothing() {
        let mut node = GainProcessor::default();
        node.set_param(0, 0.5);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            node.set_param(0, bad);
            assert_eq!(block(&mut node, 4), ([0.5; 4], [-0.5; 4]), "{bad}");
        }
    }

    #[test]
    fn what_no_input_feeds_is_silent_and_what_was_not_asked_for_is_left() {
        let mut node = GainProcessor::default();
        assert_eq!(block(&mut node, 2).0, [1.0, 1.0, 9.0, 9.0], "2 of 4 frames");
        let short = [1.0f32; 2];
        let (mut a, mut b) = ([9.0f32; 4], [9.0f32; 4]);
        node.process(&[&short], &mut [&mut a, &mut b], 4);
        assert_eq!(a, [1.0, 1.0, 0.0, 0.0], "a short input");
        assert_eq!(b, [0.0; 4], "an output without an input");
        node.process(&[&short], &mut [&mut a], 1_000);
        assert_eq!(
            a,
            [1.0, 1.0, 0.0, 0.0],
            "more frames than there is room for"
        );
    }

    #[test]
    fn the_descriptors_match_what_the_processor_says_and_does() {
        let mut node = GainProcessor::default();
        let params = *node.params().first().expect("one parameter");
        assert_eq!(node.info().param_count as usize, node.params().len());
        assert!(params.min <= params.default && params.default <= params.max);
        let before = block(&mut node, 4);
        node.set_param(params.id, params.default);
        assert_eq!(
            block(&mut node, 4),
            before,
            "the default is what it starts at"
        );
        node.set_param(params.id, params.max);
        assert_eq!(block(&mut node, 4).0, [params.max; 4]);
    }

    #[test]
    fn a_version_refusal_names_both_versions() {
        extern crate alloc;
        use alloc::string::ToString;
        let refused: &dyn core::error::Error = &AbiError::UnsupportedAbiVersion {
            found: 0x4641_4D02,
            expected: FAMILIAR_ABI_V1,
        };
        let words = refused.to_string();
        assert!(words.contains("0x46414d02") && words.contains("0x46414d01"));
    }

    #[test]
    fn v2_sample_accurate_param_slicing_and_abi_negotiation() {
        let mut gain = GainProcessor::default();
        gain.prepare(384_000, 64);
        assert_eq!(check_abi_v1_or_v2(gain.info()), Ok(FAMILIAR_ABI_V1));
        assert_eq!(
            gain.bus_layout(),
            BusLayout {
                main_inputs: 2,
                sidechain_inputs: 0,
                main_outputs: 2,
                aux_outputs: 0,
            }
        );

        let in_l = [1.0f32; 8];
        let in_r = [-1.0f32; 8];
        let (mut out_l, mut out_r) = ([0.0f32; 8], [0.0f32; 8]);
        let params = [
            TimedParam {
                frame: 3,
                id: 0,
                value: 0.5,
            },
            TimedParam {
                frame: 6,
                id: 0,
                value: 1.5,
            },
        ];
        validate_and_process_v2(
            &mut gain,
            FAMILIAR_ABI_V1,
            &[&in_l, &in_r],
            &mut [&mut out_l, &mut out_r],
            8,
            &params,
            &[],
        )
        .unwrap();
        assert_eq!(out_l, [1.0, 1.0, 1.0, 0.5, 0.5, 0.5, 1.5, 1.5]);
        assert_eq!(out_r, [-1.0, -1.0, -1.0, -0.5, -0.5, -0.5, -1.5, -1.5]);
    }
}
