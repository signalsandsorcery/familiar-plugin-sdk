![Familiar](docs/images/plugin-sdk.png)

# Familiar

**The start of an SDK for extending a Signals & Sorcery engine: a processor ABI and panel permission checks today.**

Familiar is the component that will let developers extend an engine with their own processors and user interface panels. It is part of
[Signals & Sorcery](https://signalsandsorcery.com/), a platform for creating and playing interactive music, and one of the open-source audio
components its apps are built from. It works on its own in your application.

**Status: [Developer preview](https://signalsandsorcery.com/components/#what-the-status-means).** It runs, and its shape still changes. The workspace contains a processor ABI (WebAssembly and native), an instrument ABI with a Leyline node for it, panel permission checks, and Rune Charms (effects for interactive music) with a sandbox that runs them. None of them is on crates.io yet. This page says for each part whether it exists or is planned.

**Documentation:** [signalsandsorcery.com/components/familiar-plugin-sdk](https://signalsandsorcery.com/components/familiar-plugin-sdk/) · [all components](https://signalsandsorcery.com/components/) · [for agents](https://signalsandsorcery.com/#for-agents) · [llms.txt](https://signalsandsorcery.com/llms.txt)

[What exists today](#what-exists-today) · [Check the workspace](#check-the-workspace) · [Grimoire](https://github.com/signalsandsorcery/grimoire-daw-engine) · [Lab](https://github.com/signalsandsorcery/studio)

## What it does

An engine becomes a platform when other people can add to it without forking it. Familiar is the contract for those
additions. It will cover two kinds:

- **Processors**: custom audio and MIDI nodes that run inside the engine's graph, written in Rust against
  [Leyline](https://github.com/signalsandsorcery/leyline-audio-graph)'s `Node` trait, with parameters, state and latency
  declared up front.
- **Panels**: user interface extensions that sit beside the engine, read its state and change it through
  [Grimoire](https://github.com/signalsandsorcery/grimoire-daw-engine)'s protocol. A panel might be a drum editor, a sample
  browser, a mixing assistant or a controller mapping page.

For both, these parts are planned:

- **A manifest**: name, version, what the extension needs (methods, events, storage), and which engine protocol
  versions it supports.
- **A host contract**: the calls an extension may make, with the engine checking every one. An extension never sees
  more than its manifest asked for.
- **Storage**: a namespaced place for the extension's own data inside a project, using
  [Tapestry](https://github.com/signalsandsorcery/tapestry-session-model)'s app data, so it is saved, versioned and undoable with
  everything else.
- **Testing tools**: a fake engine that answers the host contract, so an extension can be tested with no audio
  hardware and no running engine.
- **Templates and examples**, including a headless panel driven entirely from a script.

## What exists today

- **[`familiar-wasm-abi`](crates/familiar-wasm-abi/src/lib.rs):** a versioned interface for audio processors, native or
  WebAssembly. A processor implements `FamiliarProcessor` and describes its parameters with `ParamDescriptor`;
  `check_abi_version` refuses a processor built for another version.
- **[`familiar-panel-auth`](crates/familiar-panel-auth/src/lib.rs):** permission checks for panels. `PanelCapabilities` lists
  the methods and events a panel may use, and refuses the rest.
- **[`familiar-instrument-abi`](crates/familiar-instrument-abi/src/lib.rs):** a synth-agnostic instrument interface.
  `WebInstrument` covers create, assets, presets, MIDI and block rendering; `BlockAdapter` serves any run length
  (a 128-frame Web Audio quantum, say) from fixed instrument blocks with no allocation, no added latency, and
  silence after a trap. The JS export table for instruments in their own WebAssembly instance is in
  [docs/web-instrument-abi.md](docs/web-instrument-abi.md).
- **[`familiar-leyline-instrument`](crates/familiar-leyline-instrument/src/lib.rs):** `WasmInstrumentNode`, any
  `WebInstrument` as a [Leyline](https://github.com/signalsandsorcery/leyline-audio-graph) node. A new preset
  number under the same node id builds the new instance on the control thread and crossfades to it.
- **[`familiar-charm-abi`](crates/familiar-charm-abi/src/lib.rs):** `#![no_std]` zero-allocation runtime contract
  for interactive music Rune Charms (`RuneCharmProcessor`, artist constitutional `CharmPactPolicy`, 4-stage
  `CharmLoadShedder` with 10-second hysteresis and `-0.3 dBTP` limiting, built-in `PocketDubCharm` &
  `DeepWorkFocusCharm`, and deterministic `.sascharm` wire codecs).
- **[`familiar-charm-wasm`](crates/familiar-charm-wasm/src/lib.rs):** fuel-metered, memory-capped, zero-import
  `wasmi` sandbox host (`WasmCharmSandbox`) for third-party `.sascharm` plugins, rolling back to untouched dry
  audio and engaging Stage-4 bypass if a guest module traps or exhausts instruction fuel.

There is no TypeScript package yet. The panel API is planned.

## Design principles

- **Least privilege.** Extensions declare what they need, and the host enforces it.
- **Headless.** Every panel action is a protocol call, so anything a panel does can be scripted and tested without
  its window.
- **Crash isolation.** Panels run outside the engine. Processors follow the graph's realtime rules, and the plan
  allows hosting them out of process like any plugin.
- **Versioned contracts.** The host contract and the manifest have versions, and an engine refuses an extension it
  can't serve, with a reason.
- **No global state.** An extension gets a context object; it never reaches for globals.
- **Platforms.** Processors target the platforms supported by the Rust engine. Panels are web UI extensions.

## How it fits

Familiar is in the "extend and display" row of Signals & Sorcery, beside
[Glyphwork](https://github.com/signalsandsorcery/glyphwork-audio-ui). It builds on Grimoire's protocol for panels and on
Leyline's `Node` trait for processors, and panels can use Glyphwork's widgets.

What Familiar deliberately doesn't do:

- **No VST3, AU or CLAP authoring.** For plugins that run in any DAW, use crates such as nih-plug or clack. Familiar is
  for extensions of a Signals & Sorcery engine.
- **No engine internals.** Extensions use published contracts only, so the engine can change underneath them.
- **No widget library of its own.** That is Glyphwork.

## The Signals & Sorcery components

Signals & Sorcery is a platform for creating and playing interactive music
([signalsandsorcery.com](https://signalsandsorcery.com)). An artist writes a song in Lab, the desktop app, or in
[Web Lab](https://signalsandsorceryapi.com/lab/), its edition for the browser. Web Lab exports it as one `.sasplay` file or
publishes it, and a listener chooses a path through it in the Minstrel player. Lab's current installers export linear audio;
their interactive export is in the source and comes with a later release.

The apps are built from the open-source components below. Each one is useful on its own, and together they make a
complete engine for audio applications and DAWs. Components meet at small published interfaces (traits, plain data
types, a wire protocol and documented file formats), never at each other's internals, so any one of them can be
replaced by another crate or by your own code.

| Component | Repository | Role |
|---|---|---|
| [Runecraft](https://signalsandsorcery.com/components/runecraft-audio-core/) | [runecraft-audio-core](https://github.com/signalsandsorcery/runecraft-audio-core) | Shared contracts, realtime safety, process isolation and realtime-safe logging: the floor every other component stands on |
| [Orrery](https://signalsandsorcery.com/components/orrery-musical-time/) | [orrery-musical-time](https://github.com/signalsandsorcery/orrery-musical-time) | Tempo and meter, transports, bar, beat and sample maths, timed MIDI |
| [Summoner](https://signalsandsorcery.com/components/summoner-plugin-host/) | [summoner-plugin-host](https://github.com/signalsandsorcery/summoner-plugin-host) | Out-of-process VST3 and Audio Unit plugin hosting with crash isolation |
| [Aethergate](https://signalsandsorcery.com/components/aethergate-audio-platform/) | [aethergate-audio-platform](https://github.com/signalsandsorcery/aethergate-audio-platform) | Audio devices: CoreAudio, cpal, WASAPI and simulated devices |
| [Leyline](https://signalsandsorcery.com/components/leyline-audio-graph/) | [leyline-audio-graph](https://github.com/signalsandsorcery/leyline-audio-graph) | A realtime audio graph with delay compensation and frame-timed events |
| [Cantrips](https://signalsandsorcery.com/components/cantrips-audio-dsp/) | [cantrips-audio-dsp](https://github.com/signalsandsorcery/cantrips-audio-dsp) | Effects, a sampler, time-stretch, meters and a synth kit, on plain audio buffers |
| [Scriptorium](https://signalsandsorcery.com/components/scriptorium-audio-media/) | [scriptorium-audio-media](https://github.com/signalsandsorcery/scriptorium-audio-media) | WAV, AIFF, FLAC and MIDI files, crash-safe recording, streaming from disk and a sample store |
| [Tapestry](https://signalsandsorcery.com/components/tapestry-session-model/) | [tapestry-session-model](https://github.com/signalsandsorcery/tapestry-session-model) | A crash-safe project store (tracks, clips, scenes and undo planned) |
| [Procession](https://signalsandsorcery.com/components/procession-timeline-engine/) | [procession-timeline-engine](https://github.com/signalsandsorcery/procession-timeline-engine) | What plays in each block: regions, notes, automation, launches |
| [Grimoire](https://signalsandsorcery.com/components/grimoire-daw-engine/) | [grimoire-daw-engine](https://github.com/signalsandsorcery/grimoire-daw-engine) | The assembled engine and its headless JSON-RPC protocol |
| [Familiar](https://signalsandsorcery.com/components/familiar-plugin-sdk/) | [familiar-plugin-sdk](https://github.com/signalsandsorcery/familiar-plugin-sdk) | Extension SDK: processors, instruments and panel permission checks (next: a panel API) |
| [Glyphwork](https://signalsandsorcery.com/components/glyphwork-audio-ui/) | [glyphwork-audio-ui](https://github.com/signalsandsorcery/glyphwork-audio-ui) | Audio widgets for web pages: knobs, faders, meters, piano keys, a piano roll, waveforms |

The interactive side has its own repositories.
[Wayfinder](https://github.com/signalsandsorcery/wayfinder-interactive-music) chooses and times the change from one
part of a song to the next, [Minstrel](https://github.com/signalsandsorcery/minstrel-audio-player) is the player,
a developer preview, and the [`.sasplay` contract](https://github.com/signalsandsorcery/runepact-contract) defines the file
between them.

Dependencies point down, never up. A component may depend on components in the rows below it, never on one above
it, and most need far less than everything below them.

```text
Extend and display   Familiar, Glyphwork
The engine           Grimoire
Musical structure    Tapestry, Procession
Signal flow          Leyline
Sound and devices    Cantrips, Scriptorium, Aethergate, Summoner
The floor            Runecraft, Orrery
```

## Check the workspace

The repository pins Rust 1.99.1. One of the four crates uses
[leyline-audio-graph](https://github.com/signalsandsorcery/leyline-audio-graph); Cargo fetches it. From the repository root:

```sh
cargo test --locked --workspace
```

## Questions, bugs and changes

Ask in [Discussions](https://github.com/orgs/signalsandsorcery/discussions). Report a bug in [this repository's issues](https://github.com/signalsandsorcery/familiar-plugin-sdk/issues).
Before you send a change, read [how to contribute](https://github.com/signalsandsorcery/.github/blob/main/CONTRIBUTING.md). A security problem goes by
[this way](https://github.com/signalsandsorcery/.github/blob/main/SECURITY.md), not into an issue.

## Licence

MIT. See [LICENSE](LICENSE).
