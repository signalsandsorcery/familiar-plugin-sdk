//! `familiar-leyline-instrument`: a [`WebInstrument`] as a [`leyline::Node`].
//!
//! [`WasmInstrumentNode`] owns no audio-thread allocations: its state holds the instrument, a
//! [`BlockAdapter`] and a fixed event array, all made on the control thread by `make_state`.
//!
//! **Preset swaps.** A node's identity is its instrument factory and its `preset` number. Publishing a
//! description where the same [`NodeId`](leyline::NodeId) carries another preset makes leyline build the new
//! state on the control thread (creating the instance and loading the preset there, where parsing and
//! allocation are allowed), then fade the old instance out and the new one in on a block boundary. No preset
//! is ever loaded on the audio thread.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::print_stderr, clippy::print_stdout)]

use std::sync::Arc;

pub use familiar_instrument_abi::{
    BlockAdapter, DEFAULT_POLYPHONY, InstrumentError, Midi, TimedMidi, WebInstrument,
};
use leyline::{Env, EventPorts, Incoming, Node, Ports, Process, ResetCause};
use leyline_notes::NoteEvent;

/// Events one run may carry to the instrument before the rest are delivered at the run's start.
pub const MAX_EVENTS_PER_RUN: usize = 256;

/// Makes a ready instrument on the control thread (created, assets staged, preset loaded), or `None` if it
/// cannot; the node is then silent.
pub type InstrumentFactory<I> = Arc<dyn Fn(&Env) -> Option<I> + Send + Sync>;

/// Like [`InstrumentFactory`], but also receives the node's `preset` identifier on every `make_state`.
pub type PresetInstrumentFactory<I> = Arc<dyn Fn(&Env, u64) -> Option<I> + Send + Sync>;

/// The audio-thread state of one instrument instance.
pub struct InstrumentState<I> {
    instrument: Option<I>,
    adapter: BlockAdapter,
    events: [TimedMidi; MAX_EVENTS_PER_RUN],
}

impl<I: WebInstrument> InstrumentState<I> {
    /// A state around `instrument`, silent if it is `None` or its block size cannot be served.
    pub fn new(instrument: Option<I>) -> Self {
        let adapter = instrument
            .as_ref()
            .and_then(|i| BlockAdapter::for_instrument(i).ok());
        let silent = adapter.is_none();
        Self {
            instrument: if silent { None } else { instrument },
            adapter: adapter.unwrap_or_else(|| BlockAdapter::new(1).expect("1 is served")),
            events: [TimedMidi {
                frame: 0,
                midi: Midi::new(0, 0, 0),
            }; MAX_EVENTS_PER_RUN],
        }
    }

    /// The instrument, if the state has one.
    pub fn instrument(&self) -> Option<&I> {
        self.instrument.as_ref()
    }

    /// The fault that silenced the instrument, if any.
    pub fn fault(&self) -> Option<InstrumentError> {
        self.adapter.fault()
    }
}

/// Processes one run for an instrument whose graph uses event type `E`.
///
/// `to_note` picks the note events out of `E`. Event input 0 feeds the instrument and audio output 0 (stereo)
/// receives it. A reset releases every note on every channel, except the one an instance gets when it is
/// replaced: it keeps sounding while the graph fades it out. Use this from your own `Node` when your graph
/// has an event type other than [`NoteEvent`].
pub fn process_instrument<I: WebInstrument, E: Copy + 'static>(
    state: &mut InstrumentState<I>,
    cx: &mut Process<'_, E>,
    to_note: impl Fn(&E) -> Option<NoteEvent>,
) {
    let mut p = cx.parts();
    let mut out = p.outputs.port(0);
    let Some(instrument) = state.instrument.as_mut() else {
        out.fill(0.0);
        return;
    };
    let mut n = 0;
    let mut push = |frame: u32, midi: Midi, instrument: &mut I| {
        if n < MAX_EVENTS_PER_RUN {
            state.events[n] = TimedMidi { frame, midi };
            n += 1;
        } else {
            instrument.midi(midi);
        }
    };
    if !p.events_in.is_empty() {
        for e in p.events_in.port(0) {
            match e.kind {
                Incoming::Event(ref ev) => {
                    if let Some([s, d1, d2]) = to_note(ev).and_then(|note| note.to_midi1()) {
                        push(e.frame, Midi::new(s, d1, d2), instrument);
                    }
                }
                // A replaced instance keeps its notes while the graph fades it out.
                Incoming::Reset(ResetCause::Leaving) => {}
                Incoming::Reset(_) => {
                    for ch in 0..16 {
                        push(e.frame, Midi::all_notes_off(ch), instrument);
                    }
                }
            }
        }
    }
    let mut channels = out.iter_mut();
    let (Some(left), Some(right)) = (channels.next(), channels.next()) else {
        return;
    };
    // A fault is already silence in `left` and `right`, and is kept in the state for the host to read.
    let _ = state
        .adapter
        .render(instrument, &state.events[..n], left, right);
}

enum Factory<I> {
    Legacy(InstrumentFactory<I>),
    Preset(PresetInstrumentFactory<I>),
}

impl<I> Clone for Factory<I> {
    fn clone(&self) -> Self {
        match self {
            Factory::Legacy(f) => Factory::Legacy(f.clone()),
            Factory::Preset(f) => Factory::Preset(f.clone()),
        }
    }
}

impl<I> Factory<I> {
    fn ptr_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Factory::Legacy(a), Factory::Legacy(b)) => Arc::ptr_eq(a, b),
            (Factory::Preset(a), Factory::Preset(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    fn make(&self, env: &Env, preset: u64) -> Option<I> {
        match self {
            Factory::Legacy(f) => f(env),
            Factory::Preset(f) => f(env, preset),
        }
    }
}

/// A [`WebInstrument`] as a leyline node: one note event input, one stereo audio output.
pub struct WasmInstrumentNode<I> {
    factory: Factory<I>,
    preset: u64,
}

impl<I> WasmInstrumentNode<I> {
    /// A node whose instances `factory` makes, playing preset number `preset`.
    ///
    /// The number is the host's own (a manifest index, a content hash); it only has to change when the
    /// preset does. Prefer [`WasmInstrumentNode::with_preset_factory`] so the factory receives `preset`
    /// directly without external mutable state.
    pub fn new(factory: InstrumentFactory<I>, preset: u64) -> Self {
        Self {
            factory: Factory::Legacy(factory),
            preset,
        }
    }

    /// A node whose instances `factory` makes with the node's `preset` passed directly to every `make_state`.
    pub fn with_preset_factory(factory: PresetInstrumentFactory<I>, preset: u64) -> Self {
        Self {
            factory: Factory::Preset(factory),
            preset,
        }
    }

    /// The same instrument with another preset: publishing it under the same id crossfades to a new instance.
    pub fn with_preset(&self, preset: u64) -> Self {
        Self {
            factory: self.factory.clone(),
            preset,
        }
    }

    /// The preset number.
    pub fn preset(&self) -> u64 {
        self.preset
    }
}

impl<I: WebInstrument + Send + 'static> Node for WasmInstrumentNode<I> {
    type State = InstrumentState<I>;
    type Event = NoteEvent;

    fn ports(&self) -> Ports<'_> {
        Ports::new(&[], &[2])
    }

    fn event_ports(&self) -> EventPorts {
        EventPorts::new(1, 0)
    }

    /// An instrument is silent until its first note, so its insertion need not fade.
    fn fade_on_insert(&self) -> bool {
        false
    }

    /// A preset swap fades the old instance out and the new one in.
    fn fade_on_replace(&self) -> bool {
        true
    }

    fn compatible_with(&self, older: &Self) -> bool {
        self.preset == older.preset && self.factory.ptr_eq(&older.factory)
    }

    fn make_state(&self, env: &Env) -> Self::State {
        InstrumentState::new(self.factory.make(env, self.preset))
    }

    fn process(&self, state: &mut Self::State, cx: &mut Process<'_, NoteEvent>) {
        process_instrument(state, cx, |e| Some(*e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leyline::{Config, Description, Io, NodeId, Offline, Time, When};
    use leyline_notes::NoteId;
    use std::sync::Mutex;

    /// Plays a constant `level` (its preset) on both channels while any note is held; logs every message.
    struct Level {
        level: f32,
        held: u32,
        log: Arc<Mutex<Vec<[u8; 3]>>>,
    }

    impl WebInstrument for Level {
        fn block_size(&self) -> usize {
            32
        }
        fn stage_asset(&mut self, _: &str, _: &[u8]) -> Result<(), InstrumentError> {
            Ok(())
        }
        fn refresh_assets(&mut self) {}
        fn set_polyphony(&mut self, _: u32) {}
        fn load_preset(&mut self, bytes: &[u8]) -> Result<(), InstrumentError> {
            self.level = f32::from(*bytes.first().ok_or(InstrumentError::BadPreset)?) / 10.0;
            Ok(())
        }
        fn midi(&mut self, m: Midi) {
            self.log.lock().expect("unpoisoned").push(m.bytes());
            match m.status & 0xF0 {
                0x90 if m.data2 > 0 => self.held += 1,
                0x80 | 0x90 => self.held = self.held.saturating_sub(1),
                0xB0 if m.data1 == 123 => self.held = 0,
                _ => {}
            }
        }
        fn render_block(&mut self, l: &mut [f32], r: &mut [f32]) -> Result<(), InstrumentError> {
            let v = if self.held > 0 { self.level } else { 0.0 };
            l.fill(v);
            r.fill(v);
            Ok(())
        }
    }

    fn factory(
        log: Arc<Mutex<Vec<[u8; 3]>>>,
        made: Arc<Mutex<Vec<u8>>>,
    ) -> InstrumentFactory<Level> {
        // The preset bytes stand for a file the control thread has already fetched.
        Arc::new(move |_env: &Env| {
            let preset = made.lock().expect("unpoisoned").last().copied()?;
            let mut i = Level {
                level: 0.0,
                held: 0,
                log: log.clone(),
            };
            i.load_preset(&[preset]).ok()?;
            Some(i)
        })
    }

    fn render(engine: &mut Offline<WasmInstrumentNode<Level>>, blocks: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for _ in 0..blocks {
            let (mut l, mut r) = ([0.0f32; 128], [0.0f32; 128]);
            let mut outputs: [&mut [f32]; 2] = [&mut l, &mut r];
            engine.render(Io::new(128, &[], &mut outputs));
            assert_eq!(l, r);
            out.extend(l);
        }
        out
    }

    #[test]
    fn notes_play_through_the_graph_and_a_preset_swap_crossfades() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let presets = Arc::new(Mutex::new(vec![5u8]));
        let make = factory(log.clone(), presets.clone());
        let mut engine = Offline::new(Config::new(48_000, 128)).expect("a valid config");
        let synth = NodeId(1);
        let node = WasmInstrumentNode::new(make, 1);
        let mut desc = Description::new();
        desc.add(synth, node.with_preset(1))
            .connect_sends(synth.port(0))
            .connect_output(synth.port(0), 0);
        engine
            .control
            .publish(desc, When::AtFrame(0))
            .expect("compiles");
        let on = NoteEvent::On {
            id: NoteId(1),
            channel: 0,
            key: 60,
            velocity: 0.8,
        };
        engine
            .control
            .send(synth, 0, on, Time::Processing(64))
            .expect("queued");
        let first = render(&mut engine, 2);
        assert!(
            first[..64].iter().all(|s| *s == 0.0),
            "silent before the note"
        );
        assert!(
            first[64..].iter().all(|s| (*s - 0.5).abs() < 1e-6),
            "the note from its block"
        );
        assert_eq!(log.lock().expect("unpoisoned")[0], [0x90, 60, 102]);

        // Swap to preset 9 with the note still held: the new instance hears no note, so the swap fades to 0
        // and the old instance's 0.5 is gone once the fade ends.
        presets.lock().expect("unpoisoned").push(9);
        let mut desc = Description::new();
        desc.add(synth, node.with_preset(2))
            .connect_sends(synth.port(0))
            .connect_output(synth.port(0), 0);
        engine
            .control
            .publish(desc, When::AtFrame(256))
            .expect("compiles");
        let after = render(&mut engine, 40);
        assert!(
            after.first().is_some_and(|s| *s > 0.0),
            "fades rather than cuts"
        );
        assert!(
            after.windows(2).all(|w| w[1] <= w[0] + 1e-6),
            "a monotonic fade"
        );
        assert_eq!(after.last().copied(), Some(0.0));
    }

    #[test]
    fn a_factory_that_fails_gives_a_silent_node() {
        let state: InstrumentState<Level> = InstrumentState::new(None);
        assert!(state.instrument().is_none() && state.fault().is_none());
    }

    #[test]
    fn preset_factory_receives_node_preset_on_make_state() {
        let seen = Arc::new(Mutex::new(Vec::<u64>::new()));
        let seen_c = seen.clone();
        let make: PresetInstrumentFactory<Level> = Arc::new(move |_env: &Env, preset: u64| {
            seen_c.lock().expect("unpoisoned").push(preset);
            let mut i = Level {
                level: 0.0,
                held: 0,
                log: Arc::new(Mutex::new(Vec::new())),
            };
            i.load_preset(&[(preset.min(10)) as u8]).ok()?;
            Some(i)
        });
        let node = WasmInstrumentNode::with_preset_factory(make, 3);
        let swapped = node.with_preset(7);
        let mut engine = Offline::new(Config::new(48_000, 128)).expect("valid config");
        let synth = NodeId(1);

        let mut d1 = Description::new();
        d1.add(synth, node)
            .connect_sends(synth.port(0))
            .connect_output(synth.port(0), 0);
        engine.control.publish(d1, When::AtFrame(0)).expect("ok");
        let _ = render(&mut engine, 1);

        let mut d2 = Description::new();
        d2.add(synth, swapped)
            .connect_sends(synth.port(0))
            .connect_output(synth.port(0), 0);
        engine.control.publish(d2, When::AtFrame(128)).expect("ok");
        let _ = render(&mut engine, 1);

        assert_eq!(*seen.lock().expect("unpoisoned"), vec![3, 7]);
    }
}
