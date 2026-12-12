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

/// Portable processor trait implemented by Rust DSP nodes and wrapped by either `leyline::Node`
/// or `wasm32` C-ABI exports.
pub trait FamiliarProcessor {
    /// Static metadata.
    fn info(&self) -> ProcessorInfo;
    /// Parameter descriptors.
    fn params(&self) -> &[ParamDescriptor];
    /// Called off the audio thread before processing starts.
    fn prepare(&mut self, sample_rate: u32, max_frames: usize);
    /// Sets a parameter value (audio-thread safe, no allocation).
    fn set_param(&mut self, id: u32, value: f32);
    /// Processes one planar block (`inputs[ch][..frames]` -> `outputs[ch][..frames]`).
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize);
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
        if id == 0 {
            self.gain = value.clamp(0.0, 2.0);
        }
    }

    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize) {
        for (inp, out) in inputs.iter().zip(outputs.iter_mut()) {
            let n = frames.min(inp.len()).min(out.len());
            for i in 0..n {
                out[i] = inp[i] * self.gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct GainNode {
        gain: f32,
    }

    impl FamiliarProcessor for GainNode {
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
            if id == 0 {
                self.gain = value.clamp(0.0, 2.0);
            }
        }
        fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize) {
            for (inp, out) in inputs.iter().zip(outputs.iter_mut()) {
                for i in 0..frames {
                    out[i] = inp[i] * self.gain;
                }
            }
        }
    }

    #[test]
    fn validates_abi_version_and_processes_planar_block() {
        let mut node = GainNode { gain: 1.0 };
        assert!(check_abi_version(node.info()).is_ok());
        assert_eq!(
            check_abi_version(ProcessorInfo {
                abi_version: 0x4641_4D99,
                ..node.info()
            }),
            Err(AbiError::UnsupportedAbiVersion {
                found: 0x4641_4D99,
                expected: FAMILIAR_ABI_V1
            })
        );

        node.prepare(48_000, 128);
        node.set_param(0, 0.5);
        let in_l = [1.0f32; 4];
        let in_r = [-0.5f32; 4];
        let mut out_l = [0.0f32; 4];
        let mut out_r = [0.0f32; 4];
        node.process(&[&in_l, &in_r], &mut [&mut out_l, &mut out_r], 4);
        assert_eq!(out_l, [0.5; 4]);
        assert_eq!(out_r, [-0.25; 4]);
    }
}
