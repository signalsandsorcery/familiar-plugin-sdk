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
    BlockAdapter, DEFAULT_POLYPHONY, InstrumentError, InstrumentEventKind, MAX_OUTPUT_BUSES, Midi,
    NoteExpression, NoteExpressionKind, ParamChange, TimedInstrumentEvent, TimedMidi,
    WEB_INSTRUMENT_ABI_V1, WEB_INSTRUMENT_ABI_V2, WebInstrument,
};
use leyline::{Env, EventPorts, Incoming, Node, Ports, Process, ResetCause};
use leyline_notes::{Expression, NoteEvent};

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
    events: [TimedInstrumentEvent; MAX_EVENTS_PER_RUN],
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
            events: [TimedInstrumentEvent::midi(0, Midi::new(0, 0, 0)); MAX_EVENTS_PER_RUN],
        }
    }

    /// Creates a state and invokes [`WebInstrument::prepare`] with `sample_rate` and `max_block`.
    pub fn new_prepared(mut instrument: Option<I>, sample_rate: u32, max_block: usize) -> Self {
        if let Some(ref mut inst) = instrument {
            inst.prepare(sample_rate, max_block);
        }
        Self::new(instrument)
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

fn map_expression(kind: Expression) -> Option<NoteExpressionKind> {
    match kind {
        Expression::Tuning => Some(NoteExpressionKind::Tuning),
        Expression::Pressure => Some(NoteExpressionKind::Pressure),
        Expression::Timbre => Some(NoteExpressionKind::Timbre),
        Expression::Volume => Some(NoteExpressionKind::Volume),
        Expression::Pan => Some(NoteExpressionKind::Pan),
        _ => None,
    }
}

/// Processes one run for an instrument whose graph uses event type `E`.
///
/// `to_note` picks the note events out of `E`. Event input 0 feeds the instrument and audio output 0 (stereo)
/// receives it (plus auxiliary stereo output ports `1..` when multi-bus output is enabled). A reset releases
/// every note on every channel, except the one an instance gets when it is replaced: it keeps sounding while
/// the graph fades it out.
pub fn process_instrument<I: WebInstrument, E: Copy + 'static>(
    state: &mut InstrumentState<I>,
    cx: &mut Process<'_, E>,
    to_note: impl Fn(&E) -> Option<NoteEvent>,
) {
    process_instrument_with_params(state, cx, to_note, |_| None);
}

/// Like [`process_instrument`], also extracting sample-stamped parameter automation events via `to_param`.
pub fn process_instrument_with_params<I: WebInstrument, E: Copy + 'static>(
    state: &mut InstrumentState<I>,
    cx: &mut Process<'_, E>,
    to_note: impl Fn(&E) -> Option<NoteEvent>,
    to_param: impl Fn(&E) -> Option<ParamChange>,
) {
    let frames = cx.frames();
    let mut p = cx.parts();
    let out_ports = p.outputs.len();
    if out_ports == 0 {
        return;
    }
    let Some(instrument) = state.instrument.as_mut() else {
        for port_idx in 0..out_ports {
            p.outputs.port(port_idx).fill(0.0);
        }
        return;
    };
    let mut n = 0;
    let mut push = |ev: TimedInstrumentEvent, instrument: &mut I| {
        if n < MAX_EVENTS_PER_RUN {
            state.events[n] = ev;
            n += 1;
        } else {
            match ev.kind {
                InstrumentEventKind::Midi(m) => instrument.midi(m),
                InstrumentEventKind::Param(pc) => {
                    if pc.value.is_finite() {
                        instrument.set_param(pc.id, pc.value);
                    }
                }
                InstrumentEventKind::Expression(ex) => {
                    if ex.value.is_finite() {
                        instrument.note_expression(ex);
                    }
                }
            }
        }
    };
    if !p.events_in.is_empty() {
        for e in p.events_in.port(0) {
            match e.kind {
                Incoming::Event(ref ev) => {
                    if let Some(pc) = to_param(ev) {
                        push(
                            TimedInstrumentEvent {
                                frame: e.frame,
                                kind: InstrumentEventKind::Param(pc),
                            },
                            instrument,
                        );
                    } else if let Some(note) = to_note(ev) {
                        if let NoteEvent::Expression { id, kind, value } = note {
                            if let Some(mapped) = map_expression(kind) {
                                push(
                                    TimedInstrumentEvent::expression(e.frame, id.0, mapped, value),
                                    instrument,
                                );
                            }
                        } else if let Some([s, d1, d2]) = note.to_midi1() {
                            push(
                                TimedInstrumentEvent::midi(e.frame, Midi::new(s, d1, d2)),
                                instrument,
                            );
                        }
                    }
                }
                // A replaced instance keeps its notes while the graph fades it out.
                Incoming::Reset(ResetCause::Leaving) => {}
                Incoming::Reset(_) => {
                    for ch in 0..16 {
                        push(
                            TimedInstrumentEvent::midi(e.frame, Midi::all_notes_off(ch)),
                            instrument,
                        );
                    }
                }
            }
        }
    }
    if out_ports == 1 {
        let mut out = p.outputs.port(0);
        let mut channels = out.iter_mut();
        let (Some(left), Some(right)) = (channels.next(), channels.next()) else {
            return;
        };
        let _ = state
            .adapter
            .render_events(instrument, &state.events[..n], left, right);
        return;
    }

    let bus_count = out_ports.min(MAX_OUTPUT_BUSES);
    let mut tmp_l = [[0.0f32; 128]; MAX_OUTPUT_BUSES];
    let mut tmp_r = [[0.0f32; 128]; MAX_OUTPUT_BUSES];
    let mut done = 0usize;
    let mut ev_idx = 0usize;
    while done < frames {
        let chunk = (frames - done).min(128);
        let chunk_end = (done + chunk) as u32;
        let start_ev = ev_idx;
        let mut local_events =
            [TimedInstrumentEvent::midi(0, Midi::new(0, 0, 0)); MAX_EVENTS_PER_RUN];
        let mut local_n = 0usize;
        while ev_idx < n && state.events[ev_idx].frame < chunk_end {
            let mut cev = state.events[ev_idx];
            cev.frame = cev.frame.saturating_sub(done as u32);
            local_events[local_n] = cev;
            local_n += 1;
            ev_idx += 1;
        }
        let _ = start_ev;
        let mut buses: [(&mut [f32], &mut [f32]); MAX_OUTPUT_BUSES] = {
            let [l0, l1, l2, l3, l4, l5, l6, l7] = &mut tmp_l;
            let [r0, r1, r2, r3, r4, r5, r6, r7] = &mut tmp_r;
            [
                (&mut l0[..chunk], &mut r0[..chunk]),
                (&mut l1[..chunk], &mut r1[..chunk]),
                (&mut l2[..chunk], &mut r2[..chunk]),
                (&mut l3[..chunk], &mut r3[..chunk]),
                (&mut l4[..chunk], &mut r4[..chunk]),
                (&mut l5[..chunk], &mut r5[..chunk]),
                (&mut l6[..chunk], &mut r6[..chunk]),
                (&mut l7[..chunk], &mut r7[..chunk]),
            ]
        };
        let _ = state.adapter.render_multi_bus(
            instrument,
            &local_events[..local_n],
            &mut buses[..bus_count],
            chunk,
        );
        for (b, bus) in buses.iter().enumerate().take(bus_count) {
            let mut port = p.outputs.port(b);
            let mut chs = port.iter_mut();
            if let (Some(l), Some(r)) = (chs.next(), chs.next()) {
                l[done..done + chunk].copy_from_slice(&bus.0[..chunk]);
                r[done..done + chunk].copy_from_slice(&bus.1[..chunk]);
            }
        }
        for b in bus_count..out_ports {
            p.outputs.port(b).fill(0.0);
        }
        done += chunk;
    }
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

const STEREO_BUS_COUNTS: [u16; MAX_OUTPUT_BUSES] = [2; MAX_OUTPUT_BUSES];

/// A [`WebInstrument`] as a leyline node: one note event input, one or more stereo audio outputs.
pub struct WasmInstrumentNode<I> {
    factory: Factory<I>,
    preset: u64,
    output_buses: usize,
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
            output_buses: 1,
        }
    }

    /// A node whose instances `factory` makes with the node's `preset` passed directly to every `make_state`.
    pub fn with_preset_factory(factory: PresetInstrumentFactory<I>, preset: u64) -> Self {
        Self {
            factory: Factory::Preset(factory),
            preset,
            output_buses: 1,
        }
    }

    /// Configures the number of stereo output ports (`1..=MAX_OUTPUT_BUSES`) exposed to `leyline`.
    pub fn with_output_buses(mut self, buses: usize) -> Self {
        self.output_buses = buses.clamp(1, MAX_OUTPUT_BUSES);
        self
    }

    /// The same instrument with another preset: publishing it under the same id crossfades to a new instance.
    pub fn with_preset(&self, preset: u64) -> Self {
        Self {
            factory: self.factory.clone(),
            preset,
            output_buses: self.output_buses,
        }
    }

    /// The preset number.
    pub fn preset(&self) -> u64 {
        self.preset
    }

    /// Number of stereo output buses exposed by this node.
    pub fn output_buses(&self) -> usize {
        self.output_buses
    }
}

impl<I: WebInstrument + Send + 'static> Node for WasmInstrumentNode<I> {
    type State = InstrumentState<I>;
    type Event = NoteEvent;

    fn ports(&self) -> Ports<'_> {
        Ports::new(&[], &STEREO_BUS_COUNTS[..self.output_buses])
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
        self.preset == older.preset
            && self.output_buses == older.output_buses
            && self.factory.ptr_eq(&older.factory)
    }

    fn make_state(&self, env: &Env) -> Self::State {
        InstrumentState::new_prepared(
            self.factory.make(env, self.preset),
            env.sample_rate,
            env.max_block as usize,
        )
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

    struct ExpressiveMultiBus {
        prepared: Arc<Mutex<(u32, usize)>>,
        tuning: f32,
        held: bool,
    }

    impl WebInstrument for ExpressiveMultiBus {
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
        fn prepare(&mut self, sample_rate: u32, max_block: usize) {
            *self.prepared.lock().expect("unpoisoned") = (sample_rate, max_block);
        }
        fn midi(&mut self, m: Midi) {
            if (m.status & 0xF0) == 0x90 && m.data2 > 0 {
                self.held = true;
            }
        }
        fn note_expression(&mut self, expr: NoteExpression) {
            if expr.kind == NoteExpressionKind::Tuning {
                self.tuning = expr.value;
            }
        }
        fn supports_variable_subblocks(&self) -> bool {
            true
        }
        fn render_block(&mut self, l: &mut [f32], r: &mut [f32]) -> Result<(), InstrumentError> {
            self.render_subblock(l, r)
        }
        fn render_subblock(&mut self, l: &mut [f32], r: &mut [f32]) -> Result<(), InstrumentError> {
            let v = if self.held { 0.25 + self.tuning } else { 0.0 };
            l.fill(v);
            r.fill(v);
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
                    let aux = if self.held { 0.75 } else { 0.0 };
                    b1.0[..frames].fill(aux);
                    b1.1[..frames].fill(-aux);
                }
            }
            Ok(())
        }
    }

    #[test]
    fn v2_prepare_sample_rate_mpe_expression_and_multi_bus_through_leyline() {
        let prepared = Arc::new(Mutex::new((0u32, 0usize)));
        let prep_c = prepared.clone();
        let make: PresetInstrumentFactory<ExpressiveMultiBus> = Arc::new(move |_env, _preset| {
            Some(ExpressiveMultiBus {
                prepared: prep_c.clone(),
                tuning: 0.0,
                held: false,
            })
        });
        let node = WasmInstrumentNode::with_preset_factory(make, 1).with_output_buses(2);
        let mut cfg = Config::new(192_000, 64);
        cfg.output_channels = 4;
        let mut engine = Offline::new(cfg).expect("192 kHz 4-out config");
        let synth = NodeId(1);
        let mut desc = Description::new();
        desc.add(synth, node)
            .connect_sends(synth.port(0))
            .connect_output(synth.port(0), 0)
            .connect_output(synth.port(1), 2);
        engine.control.publish(desc, When::AtFrame(0)).unwrap();

        assert_eq!(*prepared.lock().expect("unpoisoned"), (192_000, 64));

        // Send microtonal tuned note-on at sample 19 inside the 64-frame block!
        for ev in NoteEvent::tuned_on(NoteId(7), 0, 60, 0.8, 0.5) {
            engine
                .control
                .send(synth, 0, ev, Time::Processing(19))
                .unwrap();
        }
        let (mut l0, mut r0, mut l1, mut r1) =
            ([0.0f32; 64], [0.0f32; 64], [0.0f32; 64], [0.0f32; 64]);
        let mut outs: [&mut [f32]; 4] = [&mut l0, &mut r0, &mut l1, &mut r1];
        engine.render(Io::new(64, &[], &mut outs));

        // Sample-accurate at frame 19 on both stereo buses!
        assert!(l0[..19].iter().all(|&x| x == 0.0));
        assert!(l0[19..].iter().all(|&x| (x - 0.75).abs() < 1e-6));
        assert!(l1[..19].iter().all(|&x| x == 0.0));
        assert!(l1[19..].iter().all(|&x| (x - 0.75).abs() < 1e-6));
        assert!(r1[19..].iter().all(|&x| (x + 0.75).abs() < 1e-6));
    }
}
