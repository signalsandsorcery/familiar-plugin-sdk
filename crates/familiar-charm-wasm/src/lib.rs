//! `familiar-charm-wasm`: fuel-metered, memory-capped, zero-import `wasmi` sandbox host for
//! third-party `.sascharm` Rune Charm plugins.
//!
//! Enforces four hard safety invariants to guarantee uninterrupted base-audio playback:
//! 1. **Air-gapped capability isolation:** Any `.wasm` module declaring host imports (`wasi_*`,
//!    `env.*`, clocks, network, filesystem) is rejected before instantiation.
//! 2. **Constitutional Artist Pact enforcement:** The `.sascharm` header descriptor is validated
//!    against the active work's [`CharmPactPolicy`] via [`check_charm_against_pact`] at load time.
//! 3. **Bounded linear memory:** A guest's memory is capped via `wasmi::StoreLimits` (default
//!    `16` Wasm pages = `1 MiB` including the host's 2-page audio I/O arena). It is fixed once the charm is
//!    loaded: `memory.grow` and `table.grow` answer `-1` from then on, because growing allocates.
//! 4. **Deterministic instruction-fuel metering & dry-audio rollback:** Every block execution runs
//!    under a strict `wasmi` instruction-fuel cap. If a third-party charm hits an infinite loop,
//!    runs out of fuel, or traps mid-block, [`WasmCharmSandbox`] rolls `song_left` and
//!    `song_right` back to their untouched dry samples and reports `out_of_fuel` to
//!    [`CharmLoadShedder`] so Stage-4 bypass engages. The fuel follows the length of the block, and because fuel is
//!    not time, the time that the block took counts as well. What is shed fades out over 50 ms.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use familiar_charm_abi::wire::{
    HORIZON_FRAME_WIRE_BYTES, SascharmWireError, encode_horizon_frame,
    encode_sascharm_fixed_header, unpack_charm_output, unpack_sascharm_container,
};
use familiar_charm_abi::{
    CHARM_OUTPUT_CEILING_LINEAR, CHARM_WASM_EXPORT_PROCESS_BLOCK, CHARM_WASM_EXPORT_SET_QUALITY,
    CharmFuelBudget, CharmLoadShedder, CharmManifest, CharmMaterializationEvent, CharmOutput,
    CharmPactPolicy, CharmPermissions, CharmPowers, CharmWireIntent, HorizonClockFrame,
    MAX_CHARM_BLOCK_FRAMES, MAX_CHARM_CPU_BUDGET_PCT, MusicalLookaheadFrame, PactViolation,
    QualityTier, RuneCharmProcessor, SascharmDescriptor, check_charm_against_pact,
};
use wasmi::{
    CompilationMode, Config, Engine, Error as WasmiError, Instance, Linker, Memory, Module, Store,
    StoreLimits, StoreLimitsBuilder, TrapCode, TypedFunc,
};

/// Size of one WebAssembly linear-memory page in bytes (`64 KiB`).
const WASM_PAGE_BYTES: usize = 65_536;

/// Number of dedicated Wasm pages reserved for the host/guest block audio arena (`128 KiB`).
const HOST_ARENA_PAGES: u64 = 2;

/// Default fuel that a guest burns in a second when its instructions are the slow ones.
///
/// With it, a block of 64 frames at 48 kHz gets 90,000 units: [`MAX_CHARM_CPU_BUDGET_PCT`] of the callback. A longer
/// block gets more in proportion, a higher rate less. Most instructions are many times faster than this.
pub const DEFAULT_FUEL_PER_SECOND: u64 = 192_857_143;

/// Share of a block's fuel above which a charm is asked to do less, so that it is not stopped without a warning.
const FUEL_WARNING_PCT: u64 = 80;

/// Fuel for the module's `start` function, which runs once, at load time.
const START_FUEL: u64 = 50_000;

/// Length of every fade, as a part of a second: 50 ms.
const FADES_PER_SECOND: u32 = 20;

/// Mutable stereo song and additive overlay buffers for a single charm render block.
pub struct CharmBlockBuffers<'a> {
    /// Left channel of the base song bus (modified in place if `master_fx` is permitted).
    pub song_left: &'a mut [f32],
    /// Right channel of the base song bus (modified in place if `master_fx` is permitted).
    pub song_right: &'a mut [f32],
    /// Left channel of the additive overlay bus.
    pub overlay_left: &'a mut [f32],
    /// Right channel of the additive overlay bus.
    pub overlay_right: &'a mut [f32],
}
/// Default maximum total Wasm linear-memory pages (`16` pages = `1 MiB`).
pub const DEFAULT_MAX_MEMORY_PAGES: u32 = 16;

/// Most entries a charm's tables may have.
const MAX_TABLE_ELEMENTS: usize = 10_000;

/// Interpreter value stack in bytes, all of it reserved at load time.
const VALUE_STACK_BYTES: usize = 256 * 1024;

/// Deepest nesting of guest calls; one more traps.
const MAX_CALL_DEPTH: usize = 1000;

/// A module whose one export, `r`, calls itself for ever: `(module (func $r (export "r") (call $r)))`.
const DEEPEST_CALL: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic, version
    0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // type () -> ()
    0x03, 0x02, 0x01, 0x00, // one function of that type
    0x07, 0x05, 0x01, 0x01, 0x72, 0x00, 0x00, // export "r"
    0x0a, 0x06, 0x01, 0x04, 0x00, 0x10, 0x00, 0x0b, // call 0
];

/// Resource limits applied to a sandboxed `.sascharm` instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WasmSandboxLimits {
    /// Fuel that this computer burns in a second at worst. A block gets the fuel of
    /// [`MAX_CHARM_CPU_BUDGET_PCT`] of its own length ([`CharmFuelBudget::for_block`]).
    pub fuel_per_second: u64,
    /// Maximum total 64-KiB linear-memory pages allowed (including the 2-page audio I/O arena).
    pub max_memory_pages: u32,
}

impl Default for WasmSandboxLimits {
    fn default() -> Self {
        Self {
            fuel_per_second: DEFAULT_FUEL_PER_SECOND,
            max_memory_pages: DEFAULT_MAX_MEMORY_PAGES,
        }
    }
}

/// Errors returned while packaging or loading a `.sascharm` module.
#[derive(Debug)]
pub enum WasmCharmError {
    /// Container header or payload failed wire validation.
    Wire(SascharmWireError),
    /// Charm descriptor violated ABI rules or the work's [`CharmPactPolicy`].
    Pact(PactViolation),
    /// Module declared one or more forbidden host imports (`module::name`).
    ForbiddenImport {
        /// Imported module namespace.
        module: String,
        /// Imported item name.
        name: String,
    },
    /// Module failed to export linear `"memory"`.
    MissingMemoryExport,
    /// Guest linear memory exceeded [`WasmSandboxLimits::max_memory_pages`] or refused arena growth.
    MemoryLimitExceeded,
    /// Required `sascharm_process_block_v1` export was missing or had the wrong signature.
    InvalidProcessExport(WasmiError),
    /// Optional `sascharm_set_quality_v1` export had an invalid signature.
    InvalidSetQualityExport(WasmiError),
    /// Underlying `wasmi` validation or instantiation error.
    Wasmi(WasmiError),
}

impl core::fmt::Display for WasmCharmError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Wire(e) => write!(f, "invalid .sascharm container: {e:?}"),
            Self::Pact(v) => write!(f, "charm refused by artist pact policy: {v:?}"),
            Self::ForbiddenImport { module, name } => {
                write!(f, "forbidden Wasm import `{module}::{name}` on audio plane")
            }
            Self::MissingMemoryExport => write!(f, "charm module must export linear `memory`"),
            Self::MemoryLimitExceeded => {
                write!(f, "charm linear memory exceeds sandbox page limit")
            }
            Self::InvalidProcessExport(e) => {
                write!(
                    f,
                    "missing or invalid `{CHARM_WASM_EXPORT_PROCESS_BLOCK}`: {e}"
                )
            }
            Self::InvalidSetQualityExport(e) => {
                write!(
                    f,
                    "invalid `{CHARM_WASM_EXPORT_SET_QUALITY}` signature: {e}"
                )
            }
            Self::Wasmi(e) => write!(f, "Wasm compilation/instantiation failed: {e}"),
        }
    }
}

impl std::error::Error for WasmCharmError {}

/// Packages a [`SascharmDescriptor`] and a compiled `.wasm` binary into a `.sascharm` v1 container.
pub fn pack_sascharm_v1(
    desc: &SascharmDescriptor<'_>,
    wasm_bytes: &[u8],
) -> Result<Vec<u8>, SascharmWireError> {
    if wasm_bytes.len() < 8 || wasm_bytes[0..4] != *b"\0asm" {
        return Err(SascharmWireError::InvalidWasmMagic);
    }
    let fixed = encode_sascharm_fixed_header(desc).ok_or(SascharmWireError::InvalidIdentity)?;
    let id_bytes = desc.manifest.id.as_bytes();
    let name_bytes = desc.manifest.name.as_bytes();
    let mut out =
        Vec::with_capacity(fixed.len() + id_bytes.len() + name_bytes.len() + wasm_bytes.len());
    out.extend_from_slice(&fixed);
    out.extend_from_slice(id_bytes);
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(wasm_bytes);
    Ok(out)
}

/// A stereo pair on its way between the charm's signal and the dry one, so that neither change is a click.
///
/// A charm that comes back is faded in. One that is stopped has nothing left to fade out, so the distance it left
/// between its last sample and the dry one is faded instead.
struct Rail {
    /// How much of the charm is heard.
    wet: f32,
    /// Distance to the dry signal when the charm was stopped, and how much of it is left.
    residual: [f32; 2],
    left: f32,
    /// The distance at the end of the last block.
    last: [f32; 2],
}

impl Rail {
    const fn new() -> Self {
        Self {
            wet: 1.0,
            residual: [0.0; 2],
            left: 0.0,
            last: [0.0; 2],
        }
    }

    /// Without the charm (`on` is false), `out` holds the dry signal.
    fn fade(&mut self, step: f32, on: bool, dry: [&[f32]; 2], out: [&mut [f32]; 2]) {
        let Some(end) = out[0].len().checked_sub(1) else {
            return;
        };
        if !on && self.wet > 0.0 {
            self.residual = self.last;
            self.left = 1.0;
            self.wet = 0.0;
        }
        let moving = self.left > 0.0 || (on && self.wet < 1.0);
        for (side, (dry, out)) in dry.into_iter().zip(out).enumerate() {
            if moving {
                let (mut wet, mut left) = (self.wet, self.left);
                for (&dry, out) in dry.iter().zip(out.iter_mut()) {
                    if on {
                        wet = (wet + step).min(1.0);
                    }
                    left = (left - step).max(0.0);
                    let most = CHARM_OUTPUT_CEILING_LINEAR.max(dry.abs());
                    let mixed = dry + (*out - dry) * wet + self.residual[side] * left;
                    *out = mixed.clamp(-most, most);
                }
                if side == 1 {
                    (self.wet, self.left) = (wet, left);
                }
            }
            self.last[side] = out[end] - dry[end];
        }
    }
}

type ProcessBlockFn = TypedFunc<(i32, i32, i32, i32, i32, i32), i64>;
type SetQualityFn = TypedFunc<i32, ()>;

struct SandboxHostState {
    limits: StoreLimits,
}

/// Fuel-metered, memory-capped `wasmi` sandbox hosting a single `.sascharm` plugin.
///
/// Compiles the whole module and makes its stacks and dry-rollback buffers at load time, and fixes the guest's
/// memory and tables there, so [`RuneCharmProcessor::process_horizon_block`] performs **zero heap allocations**
/// on the real-time audio thread, the first block included.
pub struct WasmCharmSandbox {
    id: String,
    name: String,
    abi_version: u32,
    powers: CharmPowers,
    permissions: CharmPermissions,
    replaced_roles_mask: u8,
    modifies_harmony: bool,
    macro_count: u8,
    limits: WasmSandboxLimits,
    store: Store<SandboxHostState>,
    _instance: Instance,
    memory: Memory,
    process_fn: ProcessBlockFn,
    set_quality_fn: Option<SetQualityFn>,
    arena_base: usize,
    dry_backup_left: Box<[f32; MAX_CHARM_BLOCK_FRAMES]>,
    dry_backup_right: Box<[f32; MAX_CHARM_BLOCK_FRAMES]>,
    song_rail: Rail,
    overlay_rail: Rail,
    last_block_cpu_pct: u16,
    last_block_out_of_fuel: bool,
    last_block_trapped: bool,
    /// The tier the guest was told last.
    told_tier: Option<QualityTier>,
}

/// Makes the engine allocate its stacks now, at their full size, by calling as deep as a guest can.
fn reserve_stacks(engine: &Engine) -> Result<(), WasmiError> {
    let module = Module::new(engine, DEEPEST_CALL)?;
    let mut store = Store::new(engine, ());
    store.set_fuel(1_000_000)?;
    let instance = <Linker<()>>::new(engine).instantiate_and_start(&mut store, &module)?;
    let deepest = instance.get_typed_func::<(), ()>(&store, "r")?;
    // It always ends in a trap: that is the full depth.
    let _ = deepest.call(&mut store, ());
    Ok(())
}

impl WasmCharmSandbox {
    /// Validates and instantiates a `.sascharm` container against `pact` and `limits`.
    pub fn from_sascharm_bytes(
        container_bytes: &[u8],
        pact: &CharmPactPolicy,
        limits: WasmSandboxLimits,
    ) -> Result<Self, WasmCharmError> {
        let (desc, wasm_bytes) =
            unpack_sascharm_container(container_bytes).map_err(WasmCharmError::Wire)?;
        Self::from_descriptor_and_wasm(&desc, wasm_bytes, pact, limits)
    }

    /// Validates `desc` against `pact` and instantiates a raw `.wasm` payload inside the sandbox.
    pub fn from_descriptor_and_wasm(
        desc: &SascharmDescriptor<'_>,
        wasm_bytes: &[u8],
        pact: &CharmPactPolicy,
        limits: WasmSandboxLimits,
    ) -> Result<Self, WasmCharmError> {
        check_charm_against_pact(desc, pact).map_err(WasmCharmError::Pact)?;

        let mut config = Config::default();
        config.consume_fuel(true);
        // The default translates a function when it is first called, which would be in the audio callback.
        config.compilation_mode(CompilationMode::Eager);
        config.set_max_stack_height(VALUE_STACK_BYTES);
        config.set_min_stack_height(VALUE_STACK_BYTES);
        config.set_max_recursion_depth(MAX_CALL_DEPTH);
        config.set_max_cached_stacks(1);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, wasm_bytes).map_err(WasmCharmError::Wasmi)?;

        // Enforce strict air-gapped isolation: zero host imports permitted on the audio plane.
        if let Some(imp) = module.imports().next() {
            return Err(WasmCharmError::ForbiddenImport {
                module: imp.module().to_owned(),
                name: imp.name().to_owned(),
            });
        }

        let max_bytes = usize::try_from(limits.max_memory_pages)
            .unwrap_or(16)
            .saturating_mul(WASM_PAGE_BYTES);
        let store_limits = StoreLimitsBuilder::new()
            .memory_size(max_bytes)
            .memories(1)
            .tables(2)
            .table_elements(MAX_TABLE_ELEMENTS)
            .instances(1)
            .build();

        let mut store = Store::new(
            &engine,
            SandboxHostState {
                limits: store_limits,
            },
        );
        store.limiter(|state| &mut state.limits);
        // Grant bounded startup fuel in case the module has a Wasm `start` section.
        store.set_fuel(START_FUEL).map_err(WasmCharmError::Wasmi)?;

        let linker = <Linker<SandboxHostState>>::new(&engine);
        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(WasmCharmError::Wasmi)?;

        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or(WasmCharmError::MissingMemoryExport)?;

        let current_pages = memory.size(&store);
        if current_pages.saturating_add(HOST_ARENA_PAGES) > u64::from(limits.max_memory_pages) {
            return Err(WasmCharmError::MemoryLimitExceeded);
        }
        let prev_pages = memory
            .grow(&mut store, HOST_ARENA_PAGES)
            .map_err(|_| WasmCharmError::MemoryLimitExceeded)?;
        let arena_base = usize::try_from(prev_pages)
            .map_err(|_| WasmCharmError::MemoryLimitExceeded)?
            .saturating_mul(WASM_PAGE_BYTES);

        // From here on nothing of the guest's grows: growing allocates, and the guest runs in the audio callback.
        let loaded_bytes = memory.data(&store).len();
        store.data_mut().limits = StoreLimitsBuilder::new()
            .memory_size(loaded_bytes)
            .table_elements(0)
            .build();
        reserve_stacks(&engine).map_err(WasmCharmError::Wasmi)?;

        let process_fn = instance
            .get_typed_func::<(i32, i32, i32, i32, i32, i32), i64>(
                &store,
                CHARM_WASM_EXPORT_PROCESS_BLOCK,
            )
            .map_err(WasmCharmError::InvalidProcessExport)?;

        let set_quality_fn = match instance.get_export(&store, CHARM_WASM_EXPORT_SET_QUALITY) {
            Some(_) => Some(
                instance
                    .get_typed_func::<i32, ()>(&store, CHARM_WASM_EXPORT_SET_QUALITY)
                    .map_err(WasmCharmError::InvalidSetQualityExport)?,
            ),
            None => None,
        };

        Ok(Self {
            id: desc.manifest.id.to_owned(),
            name: desc.manifest.name.to_owned(),
            abi_version: desc.manifest.abi_version,
            powers: desc.manifest.powers,
            permissions: desc.manifest.permissions,
            replaced_roles_mask: desc.replaced_roles_mask,
            modifies_harmony: desc.modifies_harmony,
            macro_count: desc.macro_count,
            limits,
            store,
            _instance: instance,
            memory,
            process_fn,
            set_quality_fn,
            arena_base,
            dry_backup_left: Box::new([0.0; MAX_CHARM_BLOCK_FRAMES]),
            dry_backup_right: Box::new([0.0; MAX_CHARM_BLOCK_FRAMES]),
            song_rail: Rail::new(),
            overlay_rail: Rail::new(),
            last_block_cpu_pct: 0,
            last_block_out_of_fuel: false,
            last_block_trapped: false,
            told_tier: None,
        })
    }

    /// Returns the validated `.sascharm` descriptor.
    #[must_use]
    pub fn descriptor(&self) -> SascharmDescriptor<'_> {
        SascharmDescriptor {
            manifest: self.manifest(),
            replaced_roles_mask: self.replaced_roles_mask,
            modifies_harmony: self.modifies_harmony,
            macro_count: self.macro_count,
        }
    }

    /// What the last block cost, in percent of the callback (`0..=1000`): above [`MAX_CHARM_CPU_BUDGET_PCT`] it is too
    /// much. It is the block's fuel, counted so that four fifths of the allowance are at that limit, or after
    /// [`WasmCharmSandbox::process_guarded_block`] the time the block took, whichever is more.
    #[must_use]
    pub const fn last_block_cpu_pct(&self) -> u16 {
        self.last_block_cpu_pct
    }

    /// True if the most recent block exhausted its instruction-fuel budget.
    #[must_use]
    pub const fn last_block_out_of_fuel(&self) -> bool {
        self.last_block_out_of_fuel
    }

    /// True if the most recent block trapped for any reason (fuel, OOB memory, unreachable, integer divide-by-zero).
    #[must_use]
    pub const fn last_block_trapped(&self) -> bool {
        self.last_block_trapped
    }

    /// Runs a single horizon block for `shedder`: what it cost in fuel and in time, and whether it failed.
    ///
    /// `clock` gives the time in nanoseconds and never goes back. Fuel is not time: a few instructions take many times
    /// longer than the rest. A host without a clock in its callback may give the time of the audio, and then fuel
    /// alone counts.
    ///
    /// The song goes on whatever happens. A charm that is stopped, switched off or loses its overlay fades out over
    /// 50 ms, and one that comes back fades in, as long as the host calls this for every block, those of a charm that
    /// is switched off too.
    pub fn process_guarded_block(
        &mut self,
        shedder: &mut CharmLoadShedder,
        horizon: &HorizonClockFrame,
        buffers: CharmBlockBuffers<'_>,
        mut clock: impl FnMut() -> u64,
    ) -> (CharmOutput, CharmWireIntent, CharmMaterializationEvent) {
        let CharmBlockBuffers {
            song_left,
            song_right,
            overlay_left,
            overlay_right,
        } = buffers;
        let frames = song_left
            .len()
            .min(song_right.len())
            .min(overlay_left.len())
            .min(overlay_right.len())
            .min(MAX_CHARM_BLOCK_FRAMES);
        let song_left = &mut song_left[..frames];
        let song_right = &mut song_right[..frames];
        let overlay_left = &mut overlay_left[..frames];
        let overlay_right = &mut overlay_right[..frames];
        self.dry_backup_left[..frames].copy_from_slice(song_left);
        self.dry_backup_right[..frames].copy_from_slice(song_right);

        let begun = clock();
        let mut result = nothing();
        let mut heard = false;
        if shedder.is_enabled() {
            if shedder.snapshot().quality_tier == QualityTier::BypassDsp {
                // This block stays dry; a charm that was shed for load may run again from the next.
                shedder.observe_bypassed_block(begun);
            } else {
                result = self.process_horizon_block(
                    horizon,
                    song_left,
                    song_right,
                    overlay_left,
                    overlay_right,
                );
                let now = clock();
                let took = u128::from(now.saturating_sub(begun)) * 100;
                let period = u128::from(self.budget(horizon, frames).block_duration_ns.max(1));
                let elapsed_pct = (took / period).min(1000) as u16;
                self.last_block_cpu_pct = self.last_block_cpu_pct.max(elapsed_pct);
                let tier = shedder.observe_block(
                    self.last_block_cpu_pct,
                    self.last_block_out_of_fuel,
                    self.last_block_trapped && !self.last_block_out_of_fuel,
                    now,
                );
                // The overlay is added to the song later, so a bad sample in it is as loud as one in the song. Its
                // dry signal is silence.
                let silence = &[0.0; MAX_CHARM_BLOCK_FRAMES][..frames];
                heard = tier != QualityTier::BypassDsp
                    && shedder.sanitize_and_guard_output(
                        &self.dry_backup_left[..frames],
                        &self.dry_backup_right[..frames],
                        song_left,
                        song_right,
                        now,
                    )
                    && shedder.sanitize_and_guard_output(
                        silence,
                        silence,
                        overlay_left,
                        overlay_right,
                        now,
                    );
                self.set_quality(shedder.snapshot().quality_tier);
            }
        }
        if !heard {
            song_left.copy_from_slice(&self.dry_backup_left[..frames]);
            song_right.copy_from_slice(&self.dry_backup_right[..frames]);
            result = nothing();
        }
        let overlay_heard = heard && shedder.snapshot().quality_tier != QualityTier::ShedOverlays;
        if !overlay_heard {
            overlay_left.fill(0.0);
            overlay_right.fill(0.0);
        }
        let step = FADES_PER_SECOND as f32 / rate_of(horizon) as f32;
        let dry = [
            &self.dry_backup_left[..frames],
            &self.dry_backup_right[..frames],
        ];
        self.song_rail
            .fade(step, heard, dry, [song_left, song_right]);
        let silence = &[0.0; MAX_CHARM_BLOCK_FRAMES][..frames];
        self.overlay_rail.fade(
            step,
            overlay_heard,
            [silence, silence],
            [overlay_left, overlay_right],
        );
        result
    }

    /// What a block of `frames` may burn.
    fn budget(&self, horizon: &HorizonClockFrame, frames: usize) -> CharmFuelBudget {
        CharmFuelBudget::for_block(
            rate_of(horizon),
            frames,
            self.limits.fuel_per_second,
            MAX_CHARM_CPU_BUDGET_PCT,
        )
    }
}

/// A frame without a sample rate is taken as 48 kHz.
const fn rate_of(horizon: &HorizonClockFrame) -> u32 {
    match horizon.lookahead.sample_rate_hz {
        0 => 48_000,
        rate => rate,
    }
}

/// What a charm says that did not run.
fn nothing() -> (CharmOutput, CharmWireIntent, CharmMaterializationEvent) {
    (
        CharmOutput::default(),
        CharmWireIntent::None,
        CharmMaterializationEvent::None,
    )
}

fn write_f32_slice_le(dst: &mut [u8], src: &[f32]) {
    for (chunk, &sample) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.iter()) {
        *chunk = sample.to_le_bytes();
    }
}

fn read_f32_slice_le(src: &[u8], dst: &mut [f32]) {
    for (&chunk, out) in src.as_chunks::<4>().0.iter().zip(dst.iter_mut()) {
        *out = f32::from_le_bytes(chunk);
    }
}

impl RuneCharmProcessor for WasmCharmSandbox {
    fn manifest(&self) -> CharmManifest<'_> {
        CharmManifest {
            id: &self.id,
            name: &self.name,
            abi_version: self.abi_version,
            powers: self.powers,
            permissions: self.permissions,
        }
    }

    fn failed(&self) -> bool {
        self.last_block_trapped
    }

    fn set_quality(&mut self, tier: QualityTier) {
        if self.told_tier.replace(tier) == Some(tier) {
            return;
        }
        if let Some(func) = &self.set_quality_fn {
            let _ = self.store.set_fuel(10_000);
            let _ = func.call(&mut self.store, i32::from(tier as u8));
        }
    }

    fn process_block(
        &mut self,
        frame: &MusicalLookaheadFrame,
        song_left: &mut [f32],
        song_right: &mut [f32],
        overlay_left: &mut [f32],
        overlay_right: &mut [f32],
    ) -> CharmOutput {
        let horizon = HorizonClockFrame {
            lookahead: *frame,
            downbeat_phase_ticks: 0,
            ticks_until_cutoff: frame.lookahead_ticks,
            vocal_free_window_ticks: if frame.vocal_occupied {
                0
            } else {
                frame.lookahead_ticks
            },
            next_drum_transient_ticks: frame.ticks_per_quarter,
            chord_interval_mask: 0b1001_0001,
            presentation_time_ns: 0,
            output_latency_ns: 0,
        };
        self.process_horizon_block(&horizon, song_left, song_right, overlay_left, overlay_right)
            .0
    }

    fn process_horizon_block(
        &mut self,
        horizon: &HorizonClockFrame,
        song_left: &mut [f32],
        song_right: &mut [f32],
        overlay_left: &mut [f32],
        overlay_right: &mut [f32],
    ) -> (CharmOutput, CharmWireIntent, CharmMaterializationEvent) {
        let frames = song_left
            .len()
            .min(song_right.len())
            .min(overlay_left.len())
            .min(overlay_right.len())
            .min(MAX_CHARM_BLOCK_FRAMES);
        if frames == 0 {
            return (
                CharmOutput::default(),
                CharmWireIntent::None,
                CharmMaterializationEvent::None,
            );
        }

        // Snapshot dry audio into pre-allocated scratch arrays before invoking guest Wasm.
        self.dry_backup_left[..frames].copy_from_slice(&song_left[..frames]);
        self.dry_backup_right[..frames].copy_from_slice(&song_right[..frames]);

        let byte_len = frames * 4;
        let frame_off = self.arena_base;
        let song_l_off = frame_off + HORIZON_FRAME_WIRE_BYTES;
        let song_r_off = song_l_off + byte_len;
        let ov_l_off = song_r_off + byte_len;
        let ov_r_off = ov_l_off + byte_len;
        let arena_end = ov_r_off + byte_len;

        let encoded_frame = encode_horizon_frame(horizon);
        {
            let mem = self.memory.data_mut(&mut self.store);
            if arena_end > mem.len() {
                self.last_block_trapped = true;
                return (
                    CharmOutput::default(),
                    CharmWireIntent::None,
                    CharmMaterializationEvent::None,
                );
            }
            mem[frame_off..song_l_off].copy_from_slice(&encoded_frame);
            write_f32_slice_le(&mut mem[song_l_off..song_r_off], &song_left[..frames]);
            write_f32_slice_le(&mut mem[song_r_off..ov_l_off], &song_right[..frames]);
            mem[ov_l_off..ov_r_off].fill(0);
            mem[ov_r_off..arena_end].fill(0);
        }

        let ceiling = self.budget(horizon, frames).max_fuel_per_block.max(1);
        let _ = self.store.set_fuel(ceiling);

        let call_res = self.process_fn.call(
            &mut self.store,
            (
                frame_off as i32,
                song_l_off as i32,
                song_r_off as i32,
                ov_l_off as i32,
                ov_r_off as i32,
                frames as i32,
            ),
        );

        let remaining = self.store.get_fuel().unwrap_or(0);
        let consumed = ceiling.saturating_sub(remaining);
        // Rounded up: one unit above the warning is above the budget.
        let warning = u128::from(ceiling) * u128::from(FUEL_WARNING_PCT);
        self.last_block_cpu_pct =
            (u128::from(consumed) * 100 * u128::from(MAX_CHARM_CPU_BUDGET_PCT)).div_ceil(warning)
                as u16;

        match call_res {
            Ok(raw_out) => {
                self.last_block_out_of_fuel = false;
                self.last_block_trapped = false;
                let out = unpack_charm_output(raw_out);
                let mem = self.memory.data(&self.store);
                if self.powers.master_fx {
                    read_f32_slice_le(&mem[song_l_off..song_r_off], &mut song_left[..frames]);
                    read_f32_slice_le(&mem[song_r_off..ov_l_off], &mut song_right[..frames]);
                }
                if self.powers.overlay_audio && out.wrote_overlay {
                    read_f32_slice_le(&mem[ov_l_off..ov_r_off], &mut overlay_left[..frames]);
                    read_f32_slice_le(&mem[ov_r_off..arena_end], &mut overlay_right[..frames]);
                }
                let intent = if self.powers.traversal_steering && out.vote.request_stay {
                    CharmWireIntent::LatchHold { latched: true }
                } else if self.powers.traversal_steering && out.vote.energy_nudge_permille != 0 {
                    let target = (i32::from(horizon.lookahead.energy_permille)
                        + i32::from(out.vote.energy_nudge_permille))
                    .clamp(0, 1000) as u16;
                    CharmWireIntent::SetExpression {
                        axis_index: 0,
                        value_permille: target,
                        ramp_ticks: horizon.lookahead.ticks_per_quarter,
                    }
                } else {
                    CharmWireIntent::None
                };
                (out, intent, CharmMaterializationEvent::None)
            }
            Err(err) => {
                let is_fuel = err.as_trap_code() == Some(TrapCode::OutOfFuel);
                self.last_block_out_of_fuel = is_fuel;
                self.last_block_trapped = true;
                // Roll dry buffers back bit-for-bit so partial guest writes never leak to speakers.
                song_left[..frames].copy_from_slice(&self.dry_backup_left[..frames]);
                song_right[..frames].copy_from_slice(&self.dry_backup_right[..frames]);
                overlay_left[..frames].fill(0.0);
                overlay_right[..frames].fill(0.0);
                (
                    CharmOutput::default(),
                    CharmWireIntent::None,
                    CharmMaterializationEvent::None,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use familiar_charm_abi::{CHARM_ABI_VERSION, STEM_ROLE_VOCALS, ShedReason};

    fn test_descriptor() -> SascharmDescriptor<'static> {
        SascharmDescriptor {
            manifest: CharmManifest {
                id: "org.signalsandsorcery.wasm-gain-test",
                name: "Wasm Gain & Stay Test Charm",
                abi_version: CHARM_ABI_VERSION,
                powers: CharmPowers {
                    traversal_steering: true,
                    overlay_audio: false,
                    master_fx: true,
                },
                permissions: CharmPermissions::default(),
            },
            replaced_roles_mask: 0,
            modifies_harmony: false,
            macro_count: 1,
        }
    }

    fn sample_horizon() -> HorizonClockFrame {
        HorizonClockFrame {
            lookahead: MusicalLookaheadFrame {
                sample_rate_hz: 48_000,
                ticks_per_quarter: 960,
                position_tick: 960,
                lookahead_ticks: 3_840,
                milli_bpm: 120_000,
                meter_numerator: 4,
                meter_denominator: 4,
                key_root_pc: 0,
                key_is_minor: false,
                energy_permille: 500,
                vocal_occupied: false,
            },
            downbeat_phase_ticks: 2_880,
            ticks_until_cutoff: 3_840,
            vocal_free_window_ticks: 3_840,
            next_drum_transient_ticks: 960,
            chord_interval_mask: 0b1001_0001,
            presentation_time_ns: 1_000_000,
            output_latency_ns: 5_000_000,
        }
    }

    #[test]
    fn valid_sascharm_processes_audio_and_emits_wire_intent() {
        // Halves every stereo sample (`* 0.5`) and returns `request_stay = true` (`1 << 16 = 65536`).
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func (export "sascharm_process_block_v1")
                    (param $frame i32) (param $sl i32) (param $sr i32)
                    (param $ol i32) (param $or i32) (param $n i32)
                    (result i64)
                    (local $i i32)
                    (local $off i32)
                    (block $done
                        (loop $loop
                            (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
                            (local.set $off (i32.shl (local.get $i) (i32.const 2)))
                            (f32.store
                                (i32.add (local.get $sl) (local.get $off))
                                (f32.mul
                                    (f32.load (i32.add (local.get $sl) (local.get $off)))
                                    (f32.const 0.5)))
                            (f32.store
                                (i32.add (local.get $sr) (local.get $off))
                                (f32.mul
                                    (f32.load (i32.add (local.get $sr) (local.get $off)))
                                    (f32.const 0.5)))
                            (local.set $i (i32.add (local.get $i) (i32.const 1)))
                            (br $loop)
                        )
                    )
                    (i64.const 65536)
                )
            )
        "#;
        let wasm = wat::parse_str(wat).expect("valid WAT");
        let container = pack_sascharm_v1(&test_descriptor(), &wasm).expect("pack container");
        let mut sandbox = WasmCharmSandbox::from_sascharm_bytes(
            &container,
            &CharmPactPolicy::default(),
            WasmSandboxLimits::default(),
        )
        .expect("sandbox loads valid .sascharm");

        let mut shedder = CharmLoadShedder::new_enabled();
        let mut left = [0.8f32; 64];
        let mut right = [-0.6f32; 64];
        let mut ov_l = [0.0f32; 64];
        let mut ov_r = [0.0f32; 64];

        let (out, intent, _) = sandbox.process_guarded_block(
            &mut shedder,
            &sample_horizon(),
            CharmBlockBuffers {
                song_left: &mut left,
                song_right: &mut right,
                overlay_left: &mut ov_l,
                overlay_right: &mut ov_r,
            },
            || 1_000_000,
        );

        assert!(out.vote.request_stay);
        assert_eq!(intent, CharmWireIntent::LatchHold { latched: true });
        assert!((left[0] - 0.4).abs() < 1e-6);
        assert!((right[63] + 0.3).abs() < 1e-6);
        assert!(!sandbox.last_block_out_of_fuel());
        assert_eq!(shedder.snapshot().quality_tier, QualityTier::Full);
    }

    #[test]
    fn infinite_loop_wasm_charm_traps_on_fuel_restores_dry_audio_and_sheds_to_bypass() {
        // Corrupts sample 0 to `999.0`, then spins in an infinite loop!
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func (export "sascharm_process_block_v1")
                    (param $frame i32) (param $sl i32) (param $sr i32)
                    (param $ol i32) (param $or i32) (param $n i32)
                    (result i64)
                    (f32.store (local.get $sl) (f32.const 999.0))
                    (loop $spin (br $spin))
                    (i64.const 0)
                )
            )
        "#;
        let wasm = wat::parse_str(wat).expect("valid WAT");
        let container = pack_sascharm_v1(&test_descriptor(), &wasm).expect("pack");
        let mut sandbox = WasmCharmSandbox::from_sascharm_bytes(
            &container,
            &CharmPactPolicy::default(),
            WasmSandboxLimits {
                max_memory_pages: 8,
                ..WasmSandboxLimits::default()
            },
        )
        .expect("sandbox instantiates");

        let mut shedder = CharmLoadShedder::new_enabled();
        let dry_l = [0.42f32; 64];
        let dry_r = [-0.24f32; 64];
        let mut left = dry_l;
        let mut right = dry_r;
        let mut ov_l = [0.0f32; 64];
        let mut ov_r = [0.0f32; 64];

        sandbox.process_guarded_block(
            &mut shedder,
            &sample_horizon(),
            CharmBlockBuffers {
                song_left: &mut left,
                song_right: &mut right,
                overlay_left: &mut ov_l,
                overlay_right: &mut ov_r,
            },
            || 2_000_000,
        );

        assert!(sandbox.last_block_out_of_fuel());
        assert_eq!(
            left, dry_l,
            "dry left audio must survive infinite loop untouched"
        );
        assert_eq!(
            right, dry_r,
            "dry right audio must survive infinite loop untouched"
        );
        assert_eq!(shedder.snapshot().quality_tier, QualityTier::BypassDsp);
        assert_eq!(shedder.snapshot().shed_reason, Some(ShedReason::OutOfFuel));
    }

    #[test]
    fn forbidden_wasi_or_host_imports_are_rejected_before_instantiation() {
        let wat = r#"
            (module
                (import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))
                (memory (export "memory") 1)
                (func (export "sascharm_process_block_v1")
                    (param i32 i32 i32 i32 i32 i32) (result i64)
                    (i64.const 0))
            )
        "#;
        let wasm = wat::parse_str(wat).expect("valid WAT");
        let container = pack_sascharm_v1(&test_descriptor(), &wasm).expect("pack");
        let err = WasmCharmSandbox::from_sascharm_bytes(
            &container,
            &CharmPactPolicy::default(),
            WasmSandboxLimits::default(),
        )
        .err()
        .expect("must refuse host imports");
        assert!(matches!(
            err,
            WasmCharmError::ForbiddenImport { module, name }
                if module == "wasi_snapshot_preview1" && name == "fd_write"
        ));
    }

    #[test]
    fn artist_pact_refuses_charm_targeting_locked_vocals_at_load_time() {
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func (export "sascharm_process_block_v1")
                    (param i32 i32 i32 i32 i32 i32) (result i64)
                    (i64.const 0))
            )
        "#;
        let wasm = wat::parse_str(wat).expect("valid WAT");
        let mut desc = test_descriptor();
        desc.replaced_roles_mask = STEM_ROLE_VOCALS;
        let container = pack_sascharm_v1(&desc, &wasm).expect("pack");
        let err = WasmCharmSandbox::from_sascharm_bytes(
            &container,
            &CharmPactPolicy::default(),
            WasmSandboxLimits::default(),
        )
        .err()
        .expect("must refuse locked vocals replacement");
        assert!(matches!(
            err,
            WasmCharmError::Pact(PactViolation::ForbiddenRoleReplacement(_))
        ));
    }

    #[test]
    fn guest_memory_grow_beyond_page_limit_is_denied_cleanly() {
        // Attempts to grow 100 pages (6.4 MiB) against an 8-page ceiling; returns -1 on refusal.
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func (export "sascharm_process_block_v1")
                    (param i32 i32 i32 i32 i32 i32) (result i64)
                    (if (i32.ne (memory.grow (i32.const 100)) (i32.const -1))
                        (then (unreachable))
                    )
                    (i64.const 0)
                )
            )
        "#;
        let wasm = wat::parse_str(wat).expect("valid WAT");
        let container = pack_sascharm_v1(&test_descriptor(), &wasm).expect("pack");
        let mut sandbox = WasmCharmSandbox::from_sascharm_bytes(
            &container,
            &CharmPactPolicy::default(),
            WasmSandboxLimits {
                max_memory_pages: 8,
                ..WasmSandboxLimits::default()
            },
        )
        .expect("instantiates within 8-page ceiling");

        let mut left = [0.25f32; 32];
        let mut right = [0.25f32; 32];
        let mut ov_l = [0.0f32; 32];
        let mut ov_r = [0.0f32; 32];
        sandbox.process_horizon_block(
            &sample_horizon(),
            &mut left,
            &mut right,
            &mut ov_l,
            &mut ov_r,
        );
        assert!(
            !sandbox.last_block_trapped(),
            "memory.grow returned -1 cleanly without crashing"
        );
    }
}
