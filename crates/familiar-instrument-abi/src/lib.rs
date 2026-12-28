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

/// ABI magic version (`"FWI"` + v2: sample-accurate events, parameters, per-note expression, and multi-bus output).
pub const WEB_INSTRUMENT_ABI_V2: u32 = 0x4657_4902;

/// Maximum number of stereo output buses [`BlockAdapter::render_multi_bus`] buffers without allocation.
pub const MAX_OUTPUT_BUSES: usize = 8;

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

/// Per-note expression dimension (MPE / microtonal / CLAP / VST3 note expression).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteExpressionKind {
    /// Pitch offset in semitones from the note's MIDI key (`-120.0..=+120.0`).
    Tuning = 0,
    /// Per-note linear gain multiplier (`0.0..=4.0`, `1.0` = unity).
    Volume = 1,
    /// Per-note stereo pan (`-1.0` = left, `0.0` = center, `+1.0` = right).
    Pan = 2,
    /// Per-note brightness / timbre (`0.0..=1.0`, MPE CC74).
    Timbre = 3,
    /// Per-note pressure / aftertouch (`0.0..=1.0`).
    Pressure = 4,
}

/// Per-note expression change targeting an active note identifier.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteExpression {
    /// Host-assigned note identifier matching `NoteEvent::On::id`.
    pub note_id: u32,
    /// Expression dimension.
    pub kind: NoteExpressionKind,
    /// Expression value.
    pub value: f32,
}

/// Continuous instrument parameter change (`WEB_INSTRUMENT_ABI_V2`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamChange {
    /// Stable parameter identifier.
    pub id: u32,
    /// Parameter value.
    pub value: f32,
}

/// Payload of a sample-stamped [`TimedInstrumentEvent`] (`WEB_INSTRUMENT_ABI_V2`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InstrumentEventKind {
    /// MIDI 1.0 channel message.
    Midi(Midi),
    /// Continuous parameter automation point.
    Param(ParamChange),
    /// Per-note microtonal / MPE expression point.
    Expression(NoteExpression),
}

/// Sample-accurate event delivered within an audio run (`0` is the run's first frame).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedInstrumentEvent {
    /// Frame offset within the run.
    pub frame: u32,
    /// Event payload.
    pub kind: InstrumentEventKind,
}

impl TimedInstrumentEvent {
    /// Wraps a MIDI message at `frame`.
    pub const fn midi(frame: u32, midi: Midi) -> Self {
        Self {
            frame,
            kind: InstrumentEventKind::Midi(midi),
        }
    }

    /// Wraps a parameter change at `frame`.
    pub const fn param(frame: u32, id: u32, value: f32) -> Self {
        Self {
            frame,
            kind: InstrumentEventKind::Param(ParamChange { id, value }),
        }
    }

    /// Wraps a per-note expression at `frame`.
    pub const fn expression(
        frame: u32,
        note_id: u32,
        kind: NoteExpressionKind,
        value: f32,
    ) -> Self {
        Self {
            frame,
            kind: InstrumentEventKind::Expression(NoteExpression {
                note_id,
                kind,
                value,
            }),
        }
    }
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

    /// Informs the instrument of the host's sample rate (e.g. `44_100` to `768_000` Hz) and maximum run size
    /// before audio rendering begins (`WEB_INSTRUMENT_ABI_V2`). Default is a no-op for V1 instruments.
    fn prepare(&mut self, _sample_rate: u32, _max_block: usize) {}

    /// Sets a continuous parameter on the audio thread (`WEB_INSTRUMENT_ABI_V2`). Non-finite values are ignored.
    fn set_param(&mut self, _id: u32, _value: f32) {}

    /// Applies a per-note microtonal or MPE expression (`WEB_INSTRUMENT_ABI_V2`).
    fn note_expression(&mut self, _expr: NoteExpression) {}

    /// Number of stereo output buses exposed by the instrument (`1..=MAX_OUTPUT_BUSES`). Defaults to `1`.
    fn output_buses(&self) -> usize {
        1
    }

    /// Returns `true` if [`WebInstrument::render_subblock`] accepts variable lengths `1..=block_size()` so
    /// [`BlockAdapter::render_events`] can split sub-blocks at exact sample offsets (`0` jitter).
    fn supports_variable_subblocks(&self) -> bool {
        false
    }

    /// Renders `1..=block_size()` frames into `left` and `right` (`WEB_INSTRUMENT_ABI_V2`).
    /// Only called with lengths `< block_size()` when [`WebInstrument::supports_variable_subblocks`] is `true`.
    fn render_subblock(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), InstrumentError> {
        self.render_block(left, right)
    }

    /// Renders `frames` (`1..=block_size()`) across one or more stereo output buses (`WEB_INSTRUMENT_ABI_V2`).
    /// By default renders bus 0 via [`WebInstrument::render_subblock`] and writes silence to auxiliary buses.
    fn render_buses(
        &mut self,
        buses: &mut [(&mut [f32], &mut [f32])],
        frames: usize,
    ) -> Result<(), InstrumentError> {
        let Some((first, rest)) = buses.split_first_mut() else {
            return Ok(());
        };
        let n = frames.min(first.0.len()).min(first.1.len());
        self.render_subblock(&mut first.0[..n], &mut first.1[..n])?;
        for (l, r) in rest.iter_mut() {
            let m = frames.min(l.len()).min(r.len());
            l[..m].fill(0.0);
            r[..m].fill(0.0);
        }
        Ok(())
    }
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

    fn deliver_event<I: WebInstrument + ?Sized>(instrument: &mut I, kind: InstrumentEventKind) {
        match kind {
            InstrumentEventKind::Midi(m) => instrument.midi(m),
            InstrumentEventKind::Param(p) => {
                if p.value.is_finite() {
                    instrument.set_param(p.id, p.value);
                }
            }
            InstrumentEventKind::Expression(ex) => {
                if ex.value.is_finite() {
                    instrument.note_expression(ex);
                }
            }
        }
    }

    /// Renders `min(left.len(), right.len())` frames while delivering MIDI, parameter, and per-note expression
    /// events (`events`, sorted by `frame`).
    ///
    /// When `instrument.supports_variable_subblocks()` is `true`, blocks are split at exact event `frame`
    /// boundaries for 1-sample-accurate automation and note timing; otherwise fixed `block_size()` quanta are used.
    pub fn render_events<I: WebInstrument + ?Sized>(
        &mut self,
        instrument: &mut I,
        events: &[TimedInstrumentEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), InstrumentError> {
        let frames = left.len().min(right.len());
        if let Some(fault) = self.fault {
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            return Err(fault);
        }
        if instrument.supports_variable_subblocks() {
            // Drain any leftover buffered fixed-block tail first if switching modes.
            let len = self.len;
            let mut next = 0usize;
            let mut i = 0usize;
            while self.pos < len && i < frames {
                let take = (len - self.pos).min(frames - i);
                left[i..i + take].copy_from_slice(&self.left[self.pos..self.pos + take]);
                right[i..i + take].copy_from_slice(&self.right[self.pos..self.pos + take]);
                self.pos += take;
                i += take;
            }
            while i < frames {
                while let Some(e) = events.get(next).filter(|e| (e.frame as usize) <= i) {
                    Self::deliver_event(instrument, e.kind);
                    next += 1;
                }
                let next_event_frame = events
                    .get(next)
                    .map(|e| (e.frame as usize).min(frames))
                    .unwrap_or(frames);
                let step = (next_event_frame - i).clamp(1, len.min(frames - i));
                let (l, r) = (&mut left[i..i + step], &mut right[i..i + step]);
                if let Err(fault) = instrument.render_subblock(l, r) {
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
                i += step;
            }
            for e in &events[next..] {
                Self::deliver_event(instrument, e.kind);
            }
            return Ok(());
        }

        let len = self.len;
        let mut next = 0;
        let mut i = 0;
        while i < frames {
            if self.pos == len {
                let horizon = i + len;
                while let Some(e) = events.get(next).filter(|e| (e.frame as usize) < horizon) {
                    Self::deliver_event(instrument, e.kind);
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
            Self::deliver_event(instrument, e.kind);
        }
        Ok(())
    }

    /// Renders `frames` across multiple stereo output buses (`1..=MAX_OUTPUT_BUSES`) while delivering
    /// sample-stamped [`TimedInstrumentEvent`]s (`WEB_INSTRUMENT_ABI_V2`).
    pub fn render_multi_bus<I: WebInstrument + ?Sized>(
        &mut self,
        instrument: &mut I,
        events: &[TimedInstrumentEvent],
        buses: &mut [(&mut [f32], &mut [f32])],
        frames: usize,
    ) -> Result<(), InstrumentError> {
        if buses.is_empty() {
            return Ok(());
        }
        let frames = buses
            .iter()
            .fold(frames, |acc, (l, r)| acc.min(l.len()).min(r.len()));
        if let Some(fault) = self.fault {
            for (l, r) in buses.iter_mut() {
                l[..frames].fill(0.0);
                r[..frames].fill(0.0);
            }
            return Err(fault);
        }
        let len = self.len;
        let subblock = instrument.supports_variable_subblocks();
        let mut scratch_l = [[0.0f32; MAX_BLOCK]; MAX_OUTPUT_BUSES];
        let mut scratch_r = [[0.0f32; MAX_BLOCK]; MAX_OUTPUT_BUSES];
        let bus_count = buses.len().min(MAX_OUTPUT_BUSES);
        let mut next = 0usize;
        let mut i = 0usize;
        while i < frames {
            let step = if subblock {
                while let Some(e) = events.get(next).filter(|e| (e.frame as usize) <= i) {
                    Self::deliver_event(instrument, e.kind);
                    next += 1;
                }
                let next_ev = events
                    .get(next)
                    .map(|e| (e.frame as usize).min(frames))
                    .unwrap_or(frames);
                (next_ev - i).clamp(1, len.min(frames - i))
            } else {
                let horizon = i + len;
                while let Some(e) = events.get(next).filter(|e| (e.frame as usize) < horizon) {
                    Self::deliver_event(instrument, e.kind);
                    next += 1;
                }
                len
            };

            let mut tmp: [(&mut [f32], &mut [f32]); MAX_OUTPUT_BUSES] = {
                let [l0, l1, l2, l3, l4, l5, l6, l7] = &mut scratch_l;
                let [r0, r1, r2, r3, r4, r5, r6, r7] = &mut scratch_r;
                [
                    (&mut l0[..step], &mut r0[..step]),
                    (&mut l1[..step], &mut r1[..step]),
                    (&mut l2[..step], &mut r2[..step]),
                    (&mut l3[..step], &mut r3[..step]),
                    (&mut l4[..step], &mut r4[..step]),
                    (&mut l5[..step], &mut r5[..step]),
                    (&mut l6[..step], &mut r6[..step]),
                    (&mut l7[..step], &mut r7[..step]),
                ]
            };
            if let Err(fault) = instrument.render_buses(&mut tmp[..bus_count], step) {
                self.fault = Some(fault);
                for (l, r) in buses.iter_mut() {
                    l[i..frames].fill(0.0);
                    r[i..frames].fill(0.0);
                }
                return Err(fault);
            }
            let copy_n = step.min(frames - i);
            for b in 0..bus_count {
                for s in tmp[b].0[..copy_n]
                    .iter_mut()
                    .chain(tmp[b].1[..copy_n].iter_mut())
                {
                    if !s.is_finite() {
                        *s = 0.0;
                    }
                }
                buses[b].0[i..i + copy_n].copy_from_slice(&tmp[b].0[..copy_n]);
                buses[b].1[i..i + copy_n].copy_from_slice(&tmp[b].1[..copy_n]);
            }
            for (l, r) in buses.iter_mut().skip(bus_count) {
                l[i..i + copy_n].fill(0.0);
                r[i..i + copy_n].fill(0.0);
            }
            i += copy_n;
        }
        for e in &events[next..] {
            Self::deliver_event(instrument, e.kind);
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

    struct V2Synth {
        sample_rate: u32,
        max_block: usize,
        gain: f32,
        tuning: f32,
        aux_level: f32,
    }

    impl WebInstrument for V2Synth {
        fn block_size(&self) -> usize {
            32
        }
        fn stage_asset(&mut self, _: &str, _: &[u8]) -> Result<(), InstrumentError> {
            Ok(())
        }
        fn refresh_assets(&mut self) {}
        fn set_polyphony(&mut self, _: u32) {}
        fn load_preset(&mut self, _: &[u8]) -> Result<(), InstrumentError> {
            Ok(())
        }
        fn midi(&mut self, _: Midi) {}
        fn render_block(&mut self, l: &mut [f32], r: &mut [f32]) -> Result<(), InstrumentError> {
            self.render_subblock(l, r)
        }
        fn prepare(&mut self, sample_rate: u32, max_block: usize) {
            self.sample_rate = sample_rate;
            self.max_block = max_block;
        }
        fn set_param(&mut self, id: u32, value: f32) {
            match id {
                0 => self.gain = value,
                1 => self.aux_level = value,
                _ => {}
            }
        }
        fn note_expression(&mut self, expr: NoteExpression) {
            if expr.kind == NoteExpressionKind::Tuning {
                self.tuning = expr.value;
            }
        }
        fn output_buses(&self) -> usize {
            2
        }
        fn supports_variable_subblocks(&self) -> bool {
            true
        }
        fn render_subblock(&mut self, l: &mut [f32], r: &mut [f32]) -> Result<(), InstrumentError> {
            l.fill(self.gain);
            r.fill(self.tuning);
            Ok(())
        }
        fn render_buses(
            &mut self,
            buses: &mut [(&mut [f32], &mut [f32])],
            frames: usize,
        ) -> Result<(), InstrumentError> {
            if let Some((b0, rest)) = buses.split_first_mut() {
                self.render_subblock(&mut b0.0[..frames], &mut b0.1[..frames])?;
                if let Some(b1) = rest.first_mut() {
                    b1.0[..frames].fill(self.aux_level);
                    b1.1[..frames].fill(-self.aux_level);
                }
            }
            Ok(())
        }
    }

    #[test]
    fn v2_sample_accurate_subblock_events_and_multi_bus() {
        assert_eq!(WEB_INSTRUMENT_ABI_V2, 0x4657_4902);
        let mut s = V2Synth {
            sample_rate: 0,
            max_block: 0,
            gain: 0.25,
            tuning: 0.0,
            aux_level: 0.1,
        };
        s.prepare(192_000, 128);
        assert_eq!((s.sample_rate, s.max_block), (192_000, 128));

        let mut adapter = BlockAdapter::for_instrument(&s).unwrap();
        let (mut l0, mut r0) = ([0.0f32; 64], [0.0f32; 64]);
        let events = [
            TimedInstrumentEvent::param(17, 0, 0.75),
            TimedInstrumentEvent::expression(41, 9, NoteExpressionKind::Tuning, 0.5),
        ];
        adapter
            .render_events(&mut s, &events, &mut l0, &mut r0)
            .unwrap();
        // Exact sample-accurate split at frame 17 and frame 41 (not quantized to 32-frame blocks!)
        assert!(l0[..17].iter().all(|&x| x == 0.25));
        assert!(l0[17..].iter().all(|&x| x == 0.75));
        assert!(r0[..41].iter().all(|&x| x == 0.0));
        assert!(r0[41..].iter().all(|&x| x == 0.5));

        let (mut l1, mut r1) = ([0.0f32; 64], [0.0f32; 64]);
        let bus_events = [TimedInstrumentEvent::param(10, 1, 0.9)];
        let mut buses = [(&mut l0[..], &mut r0[..]), (&mut l1[..], &mut r1[..])];
        adapter
            .render_multi_bus(&mut s, &bus_events, &mut buses, 64)
            .unwrap();
        assert!(l1[..10].iter().all(|&x| (x - 0.1).abs() < 1e-6));
        assert!(l1[10..].iter().all(|&x| (x - 0.9).abs() < 1e-6));
        assert!(r1[10..].iter().all(|&x| (x + 0.9).abs() < 1e-6));
    }
}
