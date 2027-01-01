//! What a guest can do to the audio callback: nothing but use up its fuel.

use familiar_charm_abi::{
    CHARM_ABI_VERSION, CHARM_OUTPUT_CEILING_LINEAR, CharmLoadShedder, CharmManifest,
    CharmPactPolicy, CharmPermissions, CharmPowers, HorizonClockFrame, MusicalLookaheadFrame,
    QualityTier, SascharmDescriptor, ShedReason,
};
use familiar_charm_wasm::{CharmBlockBuffers, WasmCharmSandbox, WasmSandboxLimits};
use runecraft_rt::alloc_guard::{GuardedAlloc, allocation_count};
use std::sync::Mutex;

#[global_allocator]
static COUNTING: GuardedAlloc = GuardedAlloc;

/// The allocation count is the process's, so these tests take turns.
static TURN: Mutex<()> = Mutex::new(());

const FRAMES: usize = 128;
const BLOCK_NS: u64 = 2_666_667;
const SECOND: u64 = 1_000_000_000;

/// Halves the left channel.
const HALVE: &str = "
    (loop $next
        (f32.store (local.get $sl) (f32.mul (f32.const 0.5) (f32.load (local.get $sl))))
        (local.set $sl (i32.add (local.get $sl) (i32.const 4)))
        (local.set $n (i32.sub (local.get $n) (i32.const 1)))
        (br_if $next (local.get $n)))";

/// A charm whose block function is `body`, with `items` beside it. `$block` counts the blocks, from 1.
fn try_charm(items: &str, body: &str) -> Result<WasmCharmSandbox, String> {
    let wasm = wat::parse_str(format!(
        r#"(module
            (memory (export "memory") 1)
            (global $block (mut i32) (i32.const 0))
            {items}
            (func (export "sascharm_process_block_v1")
                (param $frame i32) (param $sl i32) (param $sr i32)
                (param $ol i32) (param $or i32) (param $n i32) (result i64)
                (global.set $block (i32.add (global.get $block) (i32.const 1)))
                {body}
                (i64.const -1)))"#
    ))
    .expect("valid WAT");
    let desc = SascharmDescriptor {
        manifest: CharmManifest {
            id: "org.example.realtime",
            name: "Realtime",
            abi_version: CHARM_ABI_VERSION,
            powers: CharmPowers {
                traversal_steering: false,
                overlay_audio: true,
                master_fx: true,
            },
            permissions: CharmPermissions::default(),
        },
        replaced_roles_mask: 0,
        modifies_harmony: false,
        macro_count: 0,
    };
    WasmCharmSandbox::from_descriptor_and_wasm(
        &desc,
        &wasm,
        &CharmPactPolicy::default(),
        WasmSandboxLimits::default(),
    )
    .map_err(|e| e.to_string())
}

fn charm(items: &str, body: &str) -> WasmCharmSandbox {
    try_charm(items, body).expect("the charm loads")
}

struct Player {
    shedder: CharmLoadShedder,
    song: [[f32; FRAMES]; 2],
    overlay: [[f32; FRAMES]; 2],
}

impl Player {
    fn new() -> Self {
        Self {
            shedder: CharmLoadShedder::new_enabled(),
            song: [[0.0; FRAMES]; 2],
            overlay: [[0.0; FRAMES]; 2],
        }
    }

    /// Plays a block of a song that is 0.5 throughout.
    fn block(&mut self, charm: &mut WasmCharmSandbox, now_ns: u64) -> QualityTier {
        let frame = HorizonClockFrame {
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
                energy_permille: 500,
                vocal_occupied: false,
            },
            downbeat_phase_ticks: 0,
            ticks_until_cutoff: 3_840,
            vocal_free_window_ticks: 3_840,
            next_drum_transient_ticks: 960,
            chord_interval_mask: 0,
            presentation_time_ns: 0,
            output_latency_ns: 0,
        };
        self.song = [[0.5; FRAMES]; 2];
        self.overlay = [[0.0; FRAMES]; 2];
        let [song_left, song_right] = &mut self.song;
        let [overlay_left, overlay_right] = &mut self.overlay;
        charm.process_guarded_block(
            &mut self.shedder,
            &frame,
            CharmBlockBuffers {
                song_left,
                song_right,
                overlay_left,
                overlay_right,
            },
            now_ns,
        );
        self.shedder.snapshot().quality_tier
    }
}

#[test]
fn no_block_allocates_whatever_the_guest_does_not_even_the_first() {
    let _turn = TURN.lock();
    let deep = "(func $deep (param i32) (result i32)
        (if (result i32) (local.get 0)
            (then (i32.add (i32.const 1) (call $deep (i32.sub (local.get 0) (i32.const 1)))))
            (else (i32.const 0))))";
    let late = "(func $late (param f32) (result f32) (f32.sqrt (local.get 0)))";
    let quality = r#"(func (export "sascharm_set_quality_v1") (param i32) (drop (memory.grow (i32.const 1))))"#;
    let table = "(table $t 1 funcref)";
    for (what, items, body) in [
        ("plain audio", "", HALVE),
        ("being told its quality", quality, HALVE),
        (
            "growing its memory",
            "",
            "(drop (memory.grow (i32.const 1)))",
        ),
        (
            "growing its table",
            table,
            "(drop (table.grow $t (ref.null func) (i32.const 64)))",
        ),
        (
            "calling deeper in every block",
            deep,
            "(drop (call $deep (i32.mul (global.get $block) (i32.const 90))))",
        ),
        (
            "calling a function for the first time in block 5",
            late,
            "(if (i32.eq (global.get $block) (i32.const 5)) (then (drop (call $late (f32.const 2)))))",
        ),
        ("trapping", "", "(unreachable)"),
        ("never returning", "", "(loop $for_ever (br $for_ever))"),
    ] {
        let mut charm = charm(items, body);
        let mut player = Player::new();
        let before = allocation_count();
        for block in 0..10 {
            player.block(&mut charm, block * BLOCK_NS);
        }
        assert_eq!(allocation_count() - before, 0, "{what}");
    }
}

#[test]
fn calls_deeper_than_the_limit_trap_and_the_song_goes_on() {
    let _turn = TURN.lock();
    let mut charm = charm("(func $r (call $r))", "(call $r)");
    let mut player = Player::new();
    let before = allocation_count();
    assert_eq!(player.block(&mut charm, 0), QualityTier::BypassDsp);
    assert_eq!(allocation_count() - before, 0);
    assert!(charm.last_block_trapped() && !charm.last_block_out_of_fuel());
    assert_eq!(player.song, [[0.5; FRAMES]; 2]);
}

#[test]
fn memory_and_tables_are_fixed_once_the_charm_is_loaded() {
    let _turn = TURN.lock();
    for refused in [
        "(memory.grow (i32.const 1))",
        "(table.grow $t (ref.null func) (i32.const 1))",
    ] {
        let mut charm = charm(
            "(table $t 1 funcref)",
            &format!("(if (i32.ne {refused} (i32.const -1)) (then (unreachable)))"),
        );
        assert_eq!(Player::new().block(&mut charm, 0), QualityTier::Full);
    }
    let error = try_charm("(table 10000000 funcref)", "").err();
    assert!(error.is_some(), "a table of 80 MB loads");
}

#[test]
fn a_bad_overlay_sample_never_reaches_the_mix() {
    let _turn = TURN.lock();
    for side in ["$ol", "$or"] {
        for bad in ["nan", "inf", "-inf"] {
            let store =
                format!("{HALVE} (f32.store offset=508 (local.get {side}) (f32.const {bad}))");
            let mut charm = charm("", &store);
            let mut player = Player::new();
            assert_eq!(player.block(&mut charm, 0), QualityTier::BypassDsp);
            assert_eq!(
                player.shedder.snapshot().shed_reason,
                Some(ShedReason::NonFiniteOutput)
            );
            assert_eq!(player.overlay, [[0.0; FRAMES]; 2], "{side} {bad}");
            assert_eq!(player.song, [[0.5; FRAMES]; 2], "{side} {bad}");
        }
    }
    let mut loud = charm("", "(f32.store (local.get $ol) (f32.const 1000))");
    let mut player = Player::new();
    assert_eq!(player.block(&mut loud, 0), QualityTier::Full);
    assert_eq!(player.overlay[0][0], CHARM_OUTPUT_CEILING_LINEAR);
}

#[test]
fn a_heavy_charm_returns_after_the_cooldown_and_a_runaway_one_does_not() {
    let _turn = TURN.lock();
    // About half of the fuel in each of the first three blocks, then next to none.
    let busy = "(if (i32.le_u (global.get $block) (i32.const 3)) (then
        (local.set $n (i32.const 30000))
        (loop $busy
            (local.set $n (i32.sub (local.get $n) (i32.const 1)))
            (br_if $busy (local.get $n)))))";
    let mut heavy = charm("", busy);
    let mut player = Player::new();
    let mut tiers = Vec::new();
    for block in 0..(40 * SECOND / BLOCK_NS) {
        let tier = player.block(&mut heavy, block * BLOCK_NS);
        if tiers.last() != Some(&tier) {
            tiers.push(tier);
        }
    }
    use QualityTier::{BypassDsp, Full, Reduced, ShedOverlays};
    assert_eq!(
        tiers,
        [
            Reduced,
            ShedOverlays,
            BypassDsp,
            ShedOverlays,
            Reduced,
            Full
        ]
    );

    let mut runaway = charm("", "(loop $for_ever (br $for_ever))");
    let mut player = Player::new();
    for second in 0..60 {
        assert_eq!(player.block(&mut runaway, second * SECOND), BypassDsp);
    }
    assert_eq!(player.shedder.snapshot().protected_blocks, 60);
}

#[test]
fn a_guest_is_told_its_quality_once_for_each_change() {
    let _turn = TURN.lock();
    let quality = r#"(global $told (mut i32) (i32.const 0))
        (func (export "sascharm_set_quality_v1") (param i32)
            (global.set $told (i32.add (global.get $told) (i32.const 1))))"#;
    let mut charm = charm(
        quality,
        "(if (i32.gt_u (global.get $told) (i32.const 1)) (then (unreachable)))",
    );
    let mut player = Player::new();
    for block in 0..5 {
        assert_eq!(
            player.block(&mut charm, block * BLOCK_NS),
            QualityTier::Full
        );
    }
}
