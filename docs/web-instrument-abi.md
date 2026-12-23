# Web Instrument ABI (`WEB_INSTRUMENT_ABI_V1`)

How a host loads an instrument that lives in **its own WebAssembly instance**, with its own
`WebAssembly.Memory`, and drives it through [`familiar-instrument-abi`](../crates/familiar-instrument-abi/src/lib.rs)'s
`WebInstrument` trait.

The contract is synth-agnostic. Any module exporting the table below can be hosted: a Rust synth, a C++ synth
built with Emscripten, a sampler. The host and the instrument share no memory and no code. They exchange
only numbers, MIDI bytes, preset file bytes, asset file bytes and blocks of `f32` samples.

## Export table

All handles are `i32` pointers into the instrument's own memory. Integers are `i32`, samples `f32`.

| Export | Signature | Thread | Meaning |
|---|---|---|---|
| `memory` | `WebAssembly.Memory` | – | The instrument's memory. Fixed size recommended, so views stay valid. |
| `malloc` / `free` | `(len) -> ptr` / `(ptr)` | control | Scratch buffers for preset and asset bytes. Emscripten builds export them as `_malloc` / `_free`. |
| `wasm_synth_get_block_size` | `() -> i32` | any | Frames per `process_32` call, 1 to 128. |
| `wasm_synth_create` | `(sample_rate: f32) -> handle` | control | A new instance; 0 on failure. |
| `wasm_synth_destroy` | `(handle)` | control | Frees the instance. |
| `wasm_synth_stage_asset` | `(rel_path: ptr, bytes: ptr, len) -> i32` | control | Writes an asset under the instrument's data root. Non-zero is success. Paths follow `is_safe_asset_path`. |
| `wasm_synth_refresh_assets` | `(handle)` | control | Rescans staged assets. |
| `wasm_synth_set_polyphony` | `(handle, voices)` | control | Voice limit. Hosts start at `DEFAULT_POLYPHONY` (16). |
| `wasm_synth_load_preset` | `(handle, bytes: ptr, len) -> i32` | control | Loads a preset file. Non-zero is success. A VST2 `.fxp` chunk header may be present. |
| `wasm_synth_midi_event` | `(handle, status, data1, data2)` | audio | One MIDI 1.0 message, heard from the next block. |
| `wasm_synth_process_32` | `(handle, out_l: ptr, out_r: ptr)` | audio | Renders one block into two buffers in the instrument's memory. |

"Control" calls may parse and allocate inside the instrument's memory. Call them before an instance is heard
(on a standby instance), never on the instance the audio callback is rendering.

## Host side

1. Compile the module on the main thread (`WebAssembly.compile`) and pass the `WebAssembly.Module` to the
   `AudioWorkletNode` in `processorOptions`, so the worklet instantiates it synchronously.
2. Allocate two block buffers in the instrument's memory once (`malloc(4 * block)` each). Never allocate in the
   audio callback.
3. Per render quantum, use `BlockAdapter` (Rust) or the same loop in JS: deliver the events falling in the next
   block, call `wasm_synth_process_32`, copy the block out of the instrument's memory, repeat.
4. Wrap `wasm_synth_process_32` in `try { } catch (e) { if (e instanceof WebAssembly.RuntimeError) ... }`.
   A trap faults only that instrument's memory: silence the slot and report it. This is what
   `InstrumentError::Trapped` stands for.

## Preset swaps

Loading a preset parses files and builds tables: milliseconds of work. Do it on a standby instance, then
crossfade from the old instance to the new one on a block boundary. `familiar-leyline-instrument`'s
`WasmInstrumentNode` gets this from leyline: a new preset number under the same node id builds the new
instance on the control thread and fades between the two.

## Licensing boundary

This ABI and the crates implementing the host side are MIT. An instrument module keeps its own license. A
GPL instrument (for example a headless build of a GPL synth) is distributed as its own module, with its own
source offer, and is loaded at runtime through this table. Nothing from it is compiled into the host.
