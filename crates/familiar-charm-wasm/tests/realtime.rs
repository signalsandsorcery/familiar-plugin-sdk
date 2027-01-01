//! What a guest can do to the audio callback: nothing but use up its fuel.

use familiar_charm_abi::{
    CHARM_ABI_VERSION, CHARM_OUTPUT_CEILING_LINEAR, CharmLoadShedder, CharmManifest,
    CharmPactPolicy, CharmPermissions, CharmPowers, HorizonClockFrame, MusicalLookaheadFrame,
    QualityTier, SascharmDescriptor, ShedReason,
};
use familiar_charm_abi::{MAX_CHARM_CPU_BUDGET_PCT, RuneCharmProcessor};
use familiar_charm_wasm::{CharmBlockBuffers, WasmCharmSandbox, WasmSandboxLimits};
use runecraft_rt::alloc_guard::{GuardedAlloc, RealtimeScope, prime_thread};

#[global_allocator]
static COUNTING: GuardedAlloc = GuardedAlloc;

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

fn horizon() -> HorizonClockFrame {
    HorizonClockFrame {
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
    }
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

    /// Plays a block of a song that is 0.5 throughout. The charm takes no time.
    fn block(&mut self, charm: &mut WasmCharmSandbox, now_ns: u64) -> QualityTier {
        self.slow_block(charm, now_ns, 0)
    }

    /// The same, and the charm takes `took_ns`.
    fn slow_block(
        &mut self,
        charm: &mut WasmCharmSandbox,
        now_ns: u64,
        took_ns: u64,
    ) -> QualityTier {
        let frame = horizon();
        self.song = [[0.5; FRAMES]; 2];
        self.overlay = [[0.0; FRAMES]; 2];
        let [song_left, song_right] = &mut self.song;
        let [overlay_left, overlay_right] = &mut self.overlay;
        prime_thread();
        let mut times = [now_ns, now_ns + took_ns].into_iter();
        {
            let _rt = RealtimeScope::enter();
            charm.process_guarded_block(
                &mut self.shedder,
                &frame,
                CharmBlockBuffers {
                    song_left,
                    song_right,
                    overlay_left,
                    overlay_right,
                },
                || times.next().expect("the clock is read twice"),
            );
        }
        self.shedder.snapshot().quality_tier
    }
}

#[test]
fn no_block_allocates_whatever_the_guest_does_not_even_the_first() {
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
        for block in 0..10 {
            player.block(&mut charm, block * BLOCK_NS);
        }
        let _ = what;
    }
}

#[test]
fn calls_deeper_than_the_limit_trap_and_the_song_goes_on() {
    let mut charm = charm("(func $r (call $r))", "(call $r)");
    let mut player = Player::new();
    assert_eq!(player.block(&mut charm, 0), QualityTier::BypassDsp);
    assert!(charm.last_block_trapped() && !charm.last_block_out_of_fuel());
    assert_eq!(player.song, [[0.5; FRAMES]; 2]);
}

#[test]
fn memory_and_tables_are_fixed_once_the_charm_is_loaded() {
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
    // Nine tenths of the fuel in each of the first three blocks, then next to none.
    let busy = format!(
        "(if (i32.le_u (global.get $block) (i32.const 3)) (then {}))",
        rounds(most_rounds(48_000, FRAMES) / 10 * 9)
    );
    let mut heavy = charm("", &busy);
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

/// A guest that goes round a loop `rounds` times in a block.
fn rounds(rounds: u32) -> String {
    format!(
        "(local.set $n (i32.const {rounds}))
        (loop $busy
            (local.set $n (i32.sub (local.get $n) (i32.const 1)))
            (br_if $busy (local.get $n)))"
    )
}

/// Whether a guest of so many rounds gets through a block, and what it cost.
fn cost(charm: &mut WasmCharmSandbox, rate: u32, frames: usize) -> (bool, u16) {
    let mut frame = horizon();
    frame.lookahead.sample_rate_hz = rate;
    let [mut a, mut b, mut c, mut d] = [[0.0; 1024]; 4];
    charm.process_horizon_block(
        &frame,
        &mut a[..frames],
        &mut b[..frames],
        &mut c[..frames],
        &mut d[..frames],
    );
    assert_eq!(charm.failed(), charm.last_block_trapped());
    (!charm.last_block_out_of_fuel(), charm.last_block_cpu_pct())
}

/// The most rounds that a block of this length has fuel for.
fn most_rounds(rate: u32, frames: usize) -> u32 {
    let (mut fits, mut too_many) = (1, 2_000_000);
    while too_many - fits > 1 {
        let middle = u32::midpoint(fits, too_many);
        if cost(&mut charm("", &rounds(middle)), rate, frames).0 {
            fits = middle;
        } else {
            too_many = middle;
        }
    }
    fits
}

#[test]
fn a_block_gets_fuel_for_its_length_and_a_charm_is_warned_before_it_has_none_left() {
    let short = most_rounds(48_000, 64);
    for (rate, frames, times) in [
        (48_000, 128, 2.0),
        (48_000, 256, 4.0),
        (48_000, 512, 8.0),
        (96_000, 128, 1.0),
        (44_100, 64, 48_000.0 / 44_100.0),
        (0, 64, 1.0),
    ] {
        let ratio = f64::from(most_rounds(rate, frames)) / f64::from(short);
        assert!(
            (ratio / times - 1.0).abs() < 0.001,
            "{rate} {frames}: {ratio}"
        );
    }
    let limit = u16::from(MAX_CHARM_CPU_BUDGET_PCT);
    let at = |share: f64| {
        cost(
            &mut charm("", &rounds((f64::from(short) * share) as u32)),
            48_000,
            64,
        )
    };
    assert_eq!(at(0.79), (true, limit));
    assert_eq!(at(0.81), (true, limit + 1));
    assert!(at(0.4).1 <= 20, "light enough to come back");
}

#[test]
fn time_counts_beside_fuel() {
    use QualityTier::{BypassDsp, Full, Reduced, ShedOverlays};
    // Next to no fuel in any of these.
    let mut light = charm("", HALVE);
    let mut player = Player::new();
    let share = |percent: u64| BLOCK_NS * percent / 100 + 1;
    assert_eq!(player.slow_block(&mut light, 0, share(35)), Full);
    assert_eq!(light.last_block_cpu_pct(), 35);
    for (block, tier) in [(1, Reduced), (2, ShedOverlays), (3, BypassDsp)] {
        assert_eq!(
            player.slow_block(&mut light, block * BLOCK_NS, share(36)),
            tier
        );
        assert_eq!(
            player.shedder.snapshot().shed_reason,
            Some(ShedReason::CpuBudget)
        );
    }
    let (mut light, mut player) = (charm("", HALVE), Player::new());
    assert_eq!(player.slow_block(&mut light, 0, share(100)), BypassDsp);
    assert_eq!(
        player.song, [[0.5; FRAMES]; 2],
        "the late block is the song"
    );

    // A clock that stands still or goes back is no time at all.
    let mut player = Player::new();
    for now in [5, 4, 3] {
        assert_eq!(player.block(&mut light, now), Full);
    }
}

/// On both sides, the song times `gain`, and 0.25 in the overlay.
fn both_sides(gain: &str) -> String {
    let next = |pointer: &str| {
        format!("(local.set {pointer} (i32.add (local.get {pointer}) (i32.const 4)))")
    };
    let sides: String = [("$sl", "$ol"), ("$sr", "$or")]
        .map(|(song, overlay)| {
            format!(
                "(f32.store (local.get {song}) (f32.mul (f32.const {gain}) (f32.load (local.get {song}))))
                (f32.store (local.get {overlay}) (f32.const 0.25)) {} {}",
                next(song),
                next(overlay)
            )
        })
        .concat();
    format!(
        "(loop $next {sides}
            (local.set $n (i32.sub (local.get $n) (i32.const 1)))
            (br_if $next (local.get $n)))"
    )
}

#[test]
fn a_charm_that_is_late_again_as_it_comes_back_is_not_heard() {
    let (mut charm, mut player) = (charm("", HALVE), Player::new());
    player.slow_block(&mut charm, 0, 2 * BLOCK_NS);
    let mut ran = 0;
    for block in 1..(20 * SECOND / BLOCK_NS) {
        let back = player.shedder.snapshot().quality_tier != QualityTier::BypassDsp;
        player.slow_block(&mut charm, block * BLOCK_NS, 2 * BLOCK_NS);
        assert_eq!(player.song, [[0.5; FRAMES]; 2], "block {block}");
        ran += u32::from(back);
    }
    assert_eq!(ran, 1);
}

const FADE: usize = 2_400;

/// Plays `blocks` blocks and returns what is heard, on both sides alike: the song and the overlay.
fn heard(
    player: &mut Player,
    charm: &mut WasmCharmSandbox,
    from: u64,
    blocks: u64,
    took_ns: u64,
) -> Vec<f32> {
    (from..from + blocks)
        .flat_map(|block| {
            player.slow_block(charm, block * BLOCK_NS, took_ns);
            let side = |side: usize| {
                core::array::from_fn(|i| player.song[side][i] + player.overlay[side][i])
            };
            let (left, right): ([f32; FRAMES], [f32; FRAMES]) = (side(0), side(1));
            assert_eq!(left, right);
            left
        })
        .collect()
}

fn largest_step(before: f32, heard: &[f32]) -> f32 {
    core::iter::once(before)
        .chain(heard.iter().copied())
        .zip(heard)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max)
}

#[test]
fn whatever_stops_a_charm_it_fades_out_and_what_comes_back_fades_in() {
    // Silences the song and adds 0.25 in its overlay: 0.25 is heard instead of 0.5.
    let over = both_sides("0.0");
    // From 0.25 to 0.5 in 50 ms, and a little for the rounding. The song and the overlay may fade against each other.
    let gentle = 0.5 / FADE as f32 * 1.01;
    let at = "(i32.eq (global.get $block) (i32.const 4))";
    for (what, fault, took_ns, comes_back) in [
        (
            "a trap",
            format!("(if {at} (then (unreachable)))"),
            0,
            false,
        ),
        (
            "no fuel",
            format!("(if {at} (then (loop $s (br $s))))"),
            0,
            false,
        ),
        (
            "a bad sample",
            format!("(if {at} (then (f32.store (local.get $sr) (f32.const nan))))"),
            0,
            false,
        ),
        ("lateness", String::new(), 2 * BLOCK_NS, true),
        ("the switch", String::new(), 0, true),
    ] {
        let mut charm = charm("", &format!("{fault} {over}"));
        let mut player = Player::new();
        let before = heard(&mut player, &mut charm, 0, 3, 0);
        assert_eq!(before, vec![0.25; 3 * FRAMES], "{what}");
        if what == "the switch" {
            player.shedder.set_enabled(false);
        }
        let mut out = heard(&mut player, &mut charm, 3, 1, took_ns);
        out.extend(heard(&mut player, &mut charm, 4, 30, 0));
        assert!(largest_step(0.25, &out) < gentle, "{what}");
        assert!(out[FADE / 2] > 0.3 && out[FADE / 2] < 0.45, "{what}");
        assert!(out[FADE..].iter().all(|&x| x == 0.5), "{what}: the song");

        player.shedder.set_enabled(false);
        player.block(&mut charm, 0);
        player.shedder.set_enabled(true);
        if comes_back {
            let back = heard(&mut player, &mut charm, 40, 30, 0);
            assert!(largest_step(0.5, &back) < gentle, "{what}: back");
            assert!(back[FADE..].iter().all(|&x| x == 0.25), "{what}: back");
        }
    }
}

#[test]
fn an_overlay_that_is_shed_fades_out_and_the_rest_of_the_charm_stays() {
    let over = both_sides("0.5");
    let mut charm = charm("", &over);
    let mut player = Player::new();
    assert_eq!(heard(&mut player, &mut charm, 0, 1, 0), [0.5; FRAMES]);
    let mut out = heard(&mut player, &mut charm, 1, 2, BLOCK_NS / 2);
    assert_eq!(
        player.shedder.snapshot().quality_tier,
        QualityTier::ShedOverlays
    );
    out.extend(heard(&mut player, &mut charm, 3, 30, 0));
    assert!(largest_step(0.5, &out) < 0.25 / FADE as f32 * 1.01);
    assert!(out[FADE + FRAMES..].iter().all(|&x| x == 0.25));
    assert_eq!(player.song, [[0.25; FRAMES]; 2]);
}
