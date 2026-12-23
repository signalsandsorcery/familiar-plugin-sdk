//! `familiar-instrument-abi`: a synth-agnostic instrument ABI (`WEB_INSTRUMENT_ABI_V1`).
//!
//! An instrument is a sound generator that the host drives with MIDI and reads stereo audio from, in blocks
//! of its own size. The same trait fronts a Rust synth, a synth in another WebAssembly instance (reached
//! through the JS table described in `docs/web-instrument-abi.md`), or a synth hosted out of process.
//!
//! [`BlockAdapter`] turns any run length the host asks for (a 128-frame Web Audio quantum, or the shorter
//! runs a graph cuts) into whole instrument blocks, without allocating and without adding latency.
//!
//! This crate knows nothing about any particular synth. It contains no code from one.
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::print_stderr, clippy::print_stdout)]

/// ABI magic version (`"FWI"` + v1).
pub const WEB_INSTRUMENT_ABI_V1: u32 = 0x4657_4901;

/// The largest instrument block [`BlockAdapter`] accepts, in frames: one Web Audio render quantum.
pub const MAX_BLOCK: usize = 128;

/// The voice limit a host should give a new instance, to stay inside a laptop's or phone's 2.67 ms budget.
pub const DEFAULT_POLYPHONY: u32 = 16;

/// One MIDI 1.0 channel message.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Midi {
    /// Status byte, for example `0x90` for a note on, channel 1.
    pub status: u8,
    /// First data byte.
    pub data1: u8,
    /// Second data byte (0 for two-byte messages).
    pub data2: u8,
}

impl Midi {
    /// A message from its three bytes.
    pub const fn new(status: u8, data1: u8, data2: u8) -> Self {
        Self {
            status,
            data1,
            data2,
        }
    }

    /// Controller 123, All Notes Off, on `channel` (0 to 15; higher channels wrap).
    pub const fn all_notes_off(channel: u8) -> Self {
        Self::new(0xB0 | (channel & 0x0F), 123, 0)
    }

    /// The three bytes.
    pub const fn bytes(self) -> [u8; 3] {
        [self.status, self.data1, self.data2]
    }
}

/// A MIDI message at a frame of the run it is delivered with (0 is the run's first frame).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedMidi {
    /// Frame within the run.
    pub frame: u32,
    /// The message.
    pub midi: Midi,
}

/// Why an instrument call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstrumentError {
    /// The instrument could not read the preset bytes.
    BadPreset,
    /// The asset path is unsafe, or the instrument refused the asset.
    BadAsset,
    /// The instrument trapped or faulted. It will not be called again by [`BlockAdapter`].
    Trapped,
    /// The instrument reported a block size [`BlockAdapter`] cannot serve.
    BadBlockSize {
        /// The size it reported.
        found: usize,
    },
}

impl core::fmt::Display for InstrumentError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            InstrumentError::BadPreset => write!(f, "the instrument could not read the preset"),
            InstrumentError::BadAsset => write!(
                f,
                "the asset was refused: give a relative path without `..`, a leading `/` or a backslash"
            ),
            InstrumentError::Trapped => write!(
                f,
                "the instrument trapped and is silenced. Create a new instance to hear it again"
            ),
            InstrumentError::BadBlockSize { found } => write!(
                f,
                "the instrument renders blocks of {found} frames; the host serves 1 to {MAX_BLOCK}"
            ),
        }
    }
}

impl core::error::Error for InstrumentError {}

/// A sound generator driven by MIDI, rendering stereo audio in fixed blocks.
///
/// **Threads.** [`stage_asset`](WebInstrument::stage_asset), [`refresh_assets`](WebInstrument::refresh_assets)
/// and [`load_preset`](WebInstrument::load_preset) may parse and allocate: call them off the audio thread, or
/// on an instance that is not yet heard. [`midi`](WebInstrument::midi) and
/// [`render_block`](WebInstrument::render_block) are audio-thread calls and must not block.
pub trait WebInstrument {
    /// Frames per [`render_block`](WebInstrument::render_block) call. Constant for the instance's life.
    fn block_size(&self) -> usize;
    /// Makes `bytes` available to the instrument at `rel_path` (a wavetable, a tuning file).
    fn stage_asset(&mut self, rel_path: &str, bytes: &[u8]) -> Result<(), InstrumentError>;
    /// Tells the instrument staged assets changed, so it rescans them.
    fn refresh_assets(&mut self);
    /// Sets the voice limit.
    fn set_polyphony(&mut self, voices: u32);
    /// Loads a preset from its file bytes. Notes held before are released.
    fn load_preset(&mut self, bytes: &[u8]) -> Result<(), InstrumentError>;
    /// Delivers one MIDI message, heard from the next rendered block.
    fn midi(&mut self, midi: Midi);
    /// Renders exactly [`block_size`](WebInstrument::block_size) frames into `left` and `right`.
    fn render_block(&mut self, left: &mut [f32], right: &mut [f32]) -> Result<(), InstrumentError>;
}

/// Is `rel_path` a path an instrument may stage an asset at?
///
/// It must be non-empty, relative, and free of `..` segments, backslashes and NUL bytes, so a staged asset can
/// never land outside the instrument's own data directory.
pub fn is_safe_asset_path(rel_path: &str) -> bool {
    !rel_path.is_empty()
        && !rel_path.starts_with('/')
        && !rel_path.contains('\\')
        && !rel_path.contains('\0')
        && rel_path
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "..")
}

/// Length of a VST2 `fxChunkSet` (`.fxp` opaque chunk) header, in bytes.
pub const FXP_CHUNK_HEADER: usize = 60;

/// The opaque chunk inside a VST2 `.fxp` preset file, or `bytes` unchanged if it is not one.
///
/// A chunk preset starts with `CcnK` at byte 0 and `FPCh` at byte 8, has its big-endian chunk size at byte 56
/// and its chunk at byte 60. A chunk size larger than the file is cut to what the file holds.
pub fn unwrap_fxp_chunk(bytes: &[u8]) -> &[u8] {
    if bytes.len() < FXP_CHUNK_HEADER || &bytes[0..4] != b"CcnK" || &bytes[8..12] != b"FPCh" {
        return bytes;
    }
    let size = u32::from_be_bytes([bytes[56], bytes[57], bytes[58], bytes[59]]) as usize;
    let body = &bytes[FXP_CHUNK_HEADER..];
    &body[..size.min(body.len())]
}

/// Serves any run length from an instrument that renders fixed blocks, with no allocation and no added
/// latency.
///
/// **Timing.** Before it renders a block that will be heard from run frame `i`, the adapter delivers every
/// event whose frame is below `i + block_size`. An event is therefore heard at the start of the block it
/// falls in: never late, and early by less than one block (0.67 ms for 32 frames at 48 kHz). When runs are
/// multiples of the block size, as 128-frame quanta are for 32-frame blocks, every run starts on a block.
/// When they are not, the adapter keeps the rest of a block for the next run, and events for frames it has
/// already rendered are heard from the next block.
///
/// **Faults.** If [`WebInstrument::render_block`] fails, the adapter writes silence from then on and never
/// calls the instrument again, so one trapped instrument cannot take the rest of the graph down.
pub struct BlockAdapter {
    left: [f32; MAX_BLOCK],
    right: [f32; MAX_BLOCK],
    len: usize,
    pos: usize,
    fault: Option<InstrumentError>,
}

impl BlockAdapter {
    /// An adapter for instrument blocks of `block_size` frames (1 to [`MAX_BLOCK`]).
    pub fn new(block_size: usize) -> Result<Self, InstrumentError> {
        if block_size == 0 || block_size > MAX_BLOCK {
            return Err(InstrumentError::BadBlockSize { found: block_size });
        }
        Ok(Self {
            left: [0.0; MAX_BLOCK],
            right: [0.0; MAX_BLOCK],
            len: block_size,
            pos: block_size,
            fault: None,
        })
    }

    /// An adapter for `instrument`'s block size.
    pub fn for_instrument<I: WebInstrument + ?Sized>(
        instrument: &I,
    ) -> Result<Self, InstrumentError> {
        Self::new(instrument.block_size())
    }

    /// The instrument block size, in frames.
    pub fn block_size(&self) -> usize {
        self.len
    }

    /// The fault that silenced the instrument, if any.
    pub fn fault(&self) -> Option<InstrumentError> {
        self.fault
    }

    /// Drops the rest of the block already rendered, so the next run starts with a fresh block (after a
    /// preset load, for example).
    pub fn discard_buffered(&mut self) {
        self.pos = self.len;
    }

    /// Renders `min(left.len(), right.len())` frames, delivering `events` (sorted by frame) on the way.
    ///
    /// Every event is delivered, also those at or past the run's end. Samples that are not finite are written
    /// as 0. Returns the fault if the instrument is silenced; the run's audio is then silence from the fault on.
    pub fn render<I: WebInstrument + ?Sized>(
        &mut self,
        instrument: &mut I,
        events: &[TimedMidi],
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), InstrumentError> {
        let frames = left.len().min(right.len());
        if let Some(fault) = self.fault {
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            return Err(fault);
        }
        let len = self.len;
        let mut next = 0;
        let mut i = 0;
        while i < frames {
            if self.pos == len {
                let horizon = i + len;
                while let Some(e) = events.get(next).filter(|e| (e.frame as usize) < horizon) {
                    instrument.midi(e.midi);
                    next += 1;
                }
                let (l, r) = (&mut self.left[..len], &mut self.right[..len]);
                if let Err(fault) = instrument.render_block(l, r) {
                    self.fault = Some(fault);
                    self.pos = len;
                    left[i..frames].fill(0.0);
                    right[i..frames].fill(0.0);
                    return Err(fault);
                }
                for s in l.iter_mut().chain(r.iter_mut()) {
                    if !s.is_finite() {
                        *s = 0.0;
                    }
                }
                self.pos = 0;
            }
            let take = (len - self.pos).min(frames - i);
            left[i..i + take].copy_from_slice(&self.left[self.pos..self.pos + take]);
            right[i..i + take].copy_from_slice(&self.right[self.pos..self.pos + take]);
            self.pos += take;
            i += take;
        }
        for e in &events[next..] {
            instrument.midi(e.midi);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    extern crate std;
    use super::*;
    use alloc::vec::Vec;

    /// Renders block `n` as all `n` on the left and all `-n` on the right, and logs each message with the
    /// number of the block it was delivered before.
    struct Fake {
        block: usize,
        blocks: usize,
        heard: Vec<(usize, Midi)>,
        trap_at: Option<usize>,
        nan_at: Option<usize>,
    }

    impl Fake {
        fn new(block: usize) -> Self {
            Self {
                block,
                blocks: 0,
                heard: Vec::new(),
                trap_at: None,
                nan_at: None,
            }
        }
    }

    impl WebInstrument for Fake {
        fn block_size(&self) -> usize {
            self.block
        }
        fn stage_asset(&mut self, rel_path: &str, _: &[u8]) -> Result<(), InstrumentError> {
            is_safe_asset_path(rel_path)
                .then_some(())
                .ok_or(InstrumentError::BadAsset)
        }
        fn refresh_assets(&mut self) {}
        fn set_polyphony(&mut self, _: u32) {}
        fn load_preset(&mut self, _: &[u8]) -> Result<(), InstrumentError> {
            Ok(())
        }
        fn midi(&mut self, midi: Midi) {
            self.heard.push((self.blocks, midi));
        }
        fn render_block(&mut self, l: &mut [f32], r: &mut [f32]) -> Result<(), InstrumentError> {
            assert_eq!((l.len(), r.len()), (self.block, self.block));
            if self.trap_at == Some(self.blocks) {
                return Err(InstrumentError::Trapped);
            }
            let v = self.blocks as f32;
            l.fill(v);
            r.fill(-v);
            if self.nan_at == Some(self.blocks) {
                l[1] = f32::NAN;
                r[1] = f32::INFINITY;
            }
            self.blocks += 1;
            Ok(())
        }
    }

    fn note(frame: u32, key: u8) -> TimedMidi {
        TimedMidi {
            frame,
            midi: Midi::new(0x90, key, 100),
        }
    }

    /// Renders runs of the given lengths and returns the joined left channel.
    fn runs(fake: &mut Fake, lengths: &[usize]) -> Vec<f32> {
        let mut adapter = BlockAdapter::for_instrument(fake).expect("a served size");
        let mut out = Vec::new();
        for &n in lengths {
            let (mut l, mut r) = (alloc::vec![9.0; n], alloc::vec![9.0; n]);
            adapter.render(fake, &[], &mut l, &mut r).expect("no fault");
            assert!(
                l.iter()
                    .zip(&r)
                    .all(|(a, b)| *a == -*b || (*a == 0.0 && *b == 0.0))
            );
            out.extend(l);
        }
        out
    }

    #[test]
    fn a_quantum_is_four_blocks_of_32() {
        let mut fake = Fake::new(32);
        let out = runs(&mut fake, &[128]);
        assert_eq!(fake.blocks, 4);
        for (b, chunk) in out.chunks(32).enumerate() {
            assert!(chunk.iter().all(|s| *s == b as f32), "block {b}");
        }
    }

    #[test]
    fn uneven_runs_hear_the_same_stream_as_one_long_run() {
        let whole = runs(&mut Fake::new(32), &[256]);
        for split in [&[100, 28, 128][..], &[1, 31, 33, 191], &[7; 36][..]] {
            let n: usize = split.iter().sum();
            assert_eq!(runs(&mut Fake::new(32), split), whole[..n], "{split:?}");
        }
    }

    #[test]
    fn an_event_is_heard_from_the_start_of_the_block_it_falls_in() {
        let mut fake = Fake::new(32);
        let mut a = BlockAdapter::for_instrument(&fake).expect("a served size");
        let (mut l, mut r) = ([0.0; 128], [0.0; 128]);
        let events = [
            note(0, 60),
            note(31, 61),
            note(32, 62),
            note(100, 63),
            note(500, 64),
        ];
        a.render(&mut fake, &events, &mut l, &mut r)
            .expect("no fault");
        let blocks: Vec<(usize, u8)> = fake.heard.iter().map(|(b, m)| (*b, m.data1)).collect();
        // The event past the run's end is not lost: it is delivered after the last block.
        assert_eq!(blocks, [(0, 60), (0, 61), (1, 62), (3, 63), (4, 64)]);
    }

    #[test]
    fn a_trap_silences_the_instrument_for_good() {
        let mut fake = Fake::new(32);
        fake.trap_at = Some(2);
        let mut a = BlockAdapter::for_instrument(&fake).expect("a served size");
        let (mut l, mut r) = ([9.0; 128], [9.0; 128]);
        assert_eq!(
            a.render(&mut fake, &[], &mut l, &mut r),
            Err(InstrumentError::Trapped)
        );
        assert_eq!(&l[32..64], &[1.0; 32]);
        assert!(l[64..].iter().chain(&r[64..]).all(|s| *s == 0.0));
        let (mut l, mut r) = ([9.0; 128], [9.0; 128]);
        assert_eq!(
            a.render(&mut fake, &[note(0, 60)], &mut l, &mut r),
            Err(InstrumentError::Trapped)
        );
        assert!(l.iter().chain(&r).all(|s| *s == 0.0));
        assert_eq!(
            (fake.blocks, fake.heard.len()),
            (2, 0),
            "never called again"
        );
        assert_eq!(a.fault(), Some(InstrumentError::Trapped));
    }

    #[test]
    fn samples_that_are_no_number_are_written_as_zero() {
        let mut fake = Fake::new(32);
        fake.nan_at = Some(1);
        let out = runs(&mut fake, &[64]);
        assert_eq!((out[33], out[34]), (0.0, 1.0));
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn discarding_starts_the_next_run_on_a_fresh_block() {
        let mut fake = Fake::new(32);
        let mut a = BlockAdapter::for_instrument(&fake).expect("a served size");
        let (mut l, mut r) = ([0.0; 16], [0.0; 16]);
        a.render(&mut fake, &[], &mut l, &mut r).expect("no fault");
        a.discard_buffered();
        a.render(&mut fake, &[], &mut l, &mut r).expect("no fault");
        assert_eq!(l, [1.0; 16]);
    }

    #[test]
    fn block_sizes_outside_one_to_a_quantum_are_refused() {
        for (size, ok) in [(0, false), (1, true), (32, true), (128, true), (129, false)] {
            assert_eq!(BlockAdapter::new(size).is_ok(), ok, "{size}");
        }
        let words = std::string::ToString::to_string(&InstrumentError::BadBlockSize { found: 256 });
        assert!(words.contains("256") && words.contains("128"));
    }

    #[test]
    fn an_fxp_chunk_is_unwrapped_and_anything_else_is_left() {
        let mut fxp = Vec::from(*b"CcnK\0\0\0\0FPCh");
        fxp.resize(56, 0);
        fxp.extend(5u32.to_be_bytes());
        fxp.extend(b"hello world");
        assert_eq!(unwrap_fxp_chunk(&fxp), b"hello");
        fxp[56..60].copy_from_slice(&1000u32.to_be_bytes());
        assert_eq!(
            unwrap_fxp_chunk(&fxp),
            b"hello world",
            "a size past the end is cut"
        );
        assert_eq!(unwrap_fxp_chunk(b"sub3 raw state"), b"sub3 raw state");
        assert_eq!(
            unwrap_fxp_chunk(&fxp[..59]),
            &fxp[..59],
            "too short for a header"
        );
    }

    #[test]
    fn asset_paths_stay_inside_the_data_directory() {
        for ok in ["wavetables/a.wt", "a.wt", "tuning/12-edo.scl"] {
            assert!(is_safe_asset_path(ok), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a//b",
            "a\\b",
            "a\0b",
            "a/",
        ] {
            assert!(!is_safe_asset_path(bad), "{bad:?}");
        }
    }

    #[test]
    fn all_notes_off_is_controller_123() {
        assert_eq!(Midi::all_notes_off(3).bytes(), [0xB3, 123, 0]);
        assert_eq!(Midi::all_notes_off(19).status, 0xB3);
    }
}
