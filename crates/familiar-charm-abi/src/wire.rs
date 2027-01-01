//! Deterministic `#![no_std]` binary wire codecs for `.sascharm` containers and Wasm linear-memory
//! block exchange between an audio host and a sandboxed guest charm.

use crate::{
    CHARM_ABI_VERSION, CharmManifest, CharmOutput, CharmPermissions, CharmPowers,
    HorizonClockFrame, MusicalLookaheadFrame, SASCHARM_MAGIC, SascharmDescriptor, WayfinderVote,
};

/// Current `.sascharm` binary envelope format version.
pub const SASCHARM_CONTAINER_VERSION: u32 = 1;

/// Fixed byte length of an encoded [`HorizonClockFrame`] in Wasm linear memory (`72` bytes, 8-byte aligned).
pub const HORIZON_FRAME_WIRE_BYTES: usize = 72;

/// Maximum UTF-8 byte length for a charm `id` or `name` inside a `.sascharm` header.
pub const MAX_CHARM_IDENTITY_BYTES: usize = 128;

/// Fixed header prefix size before variable `id` and `name` UTF-8 slices (`20` bytes).
pub const SASCHARM_FIXED_HEADER_BYTES: usize = 20;

/// Error returned when decoding a `.sascharm` container envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SascharmWireError {
    /// Input buffer ended before completing the header or payload.
    Truncated,
    /// Leading 4 bytes did not match [`SASCHARM_MAGIC`] (`b"SCHM"`).
    InvalidMagic,
    /// Container version did not equal [`SASCHARM_CONTAINER_VERSION`].
    UnsupportedContainerVersion(u32),
    /// `id` or `name` exceeded [`MAX_CHARM_IDENTITY_BYTES`] or was not valid UTF-8.
    InvalidIdentity,
    /// Embedded Wasm payload did not begin with `\0asm`.
    InvalidWasmMagic,
}

impl core::fmt::Display for SascharmWireError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Truncated => {
                f.write_str("the file ends too early. Get a complete copy or pack the charm again")
            }
            Self::InvalidMagic => {
                f.write_str("this is not a .sascharm file: it does not start with `SCHM`")
            }
            Self::UnsupportedContainerVersion(version) => write!(
                f,
                "the .sascharm file has version {version} and this reader knows \
                 {SASCHARM_CONTAINER_VERSION}. Pack the charm for that version"
            ),
            Self::InvalidIdentity => write!(
                f,
                "the charm's `id` and `name` must be UTF-8 and at most \
                 {MAX_CHARM_IDENTITY_BYTES} bytes each"
            ),
            Self::InvalidWasmMagic => f.write_str(
                "the charm's program is not a WebAssembly module: it does not start with `\\0asm`",
            ),
        }
    }
}

impl core::error::Error for SascharmWireError {}

/// Encodes a [`HorizonClockFrame`] into a fixed 72-byte little-endian buffer for Wasm linear memory.
///
/// Layout (all integers little-endian):
/// - `0..4`: `sample_rate_hz` (`u32`)
/// - `4..8`: `ticks_per_quarter` (`u32`)
/// - `8..16`: `position_tick` (`u64`)
/// - `16..20`: `lookahead_ticks` (`u32`)
/// - `20..24`: `milli_bpm` (`u32`)
/// - `24`: `meter_numerator` (`u8`)
/// - `25`: `meter_denominator` (`u8`)
/// - `26`: `key_root_pc` (`u8`)
/// - `27`: `flags` (`bit 0 = key_is_minor`, `bit 1 = vocal_occupied`)
/// - `28..30`: `energy_permille` (`u16`)
/// - `30..32`: reserved (`0`)
/// - `32..36`: `downbeat_phase_ticks` (`u32`)
/// - `36..40`: `ticks_until_cutoff` (`u32`)
/// - `40..44`: `vocal_free_window_ticks` (`u32`)
/// - `44..48`: `next_drum_transient_ticks` (`u32`)
/// - `48..52`: `chord_interval_mask` (`u32`)
/// - `52..56`: reserved (`0`)
/// - `56..64`: `presentation_time_ns` (`u64`)
/// - `64..72`: `output_latency_ns` (`u64`)
#[must_use]
pub fn encode_horizon_frame(frame: &HorizonClockFrame) -> [u8; HORIZON_FRAME_WIRE_BYTES] {
    let mut out = [0u8; HORIZON_FRAME_WIRE_BYTES];
    let la = &frame.lookahead;
    out[0..4].copy_from_slice(&la.sample_rate_hz.to_le_bytes());
    out[4..8].copy_from_slice(&la.ticks_per_quarter.to_le_bytes());
    out[8..16].copy_from_slice(&la.position_tick.to_le_bytes());
    out[16..20].copy_from_slice(&la.lookahead_ticks.to_le_bytes());
    out[20..24].copy_from_slice(&la.milli_bpm.to_le_bytes());
    out[24] = la.meter_numerator;
    out[25] = la.meter_denominator;
    out[26] = la.key_root_pc;
    out[27] = u8::from(la.key_is_minor) | (u8::from(la.vocal_occupied) << 1);
    out[28..30].copy_from_slice(&la.energy_permille.to_le_bytes());
    out[32..36].copy_from_slice(&frame.downbeat_phase_ticks.to_le_bytes());
    out[36..40].copy_from_slice(&frame.ticks_until_cutoff.to_le_bytes());
    out[40..44].copy_from_slice(&frame.vocal_free_window_ticks.to_le_bytes());
    out[44..48].copy_from_slice(&frame.next_drum_transient_ticks.to_le_bytes());
    out[48..52].copy_from_slice(&frame.chord_interval_mask.to_le_bytes());
    out[56..64].copy_from_slice(&frame.presentation_time_ns.to_le_bytes());
    out[64..72].copy_from_slice(&frame.output_latency_ns.to_le_bytes());
    out
}

/// Decodes a 72-byte little-endian buffer back into a [`HorizonClockFrame`].
#[must_use]
pub fn decode_horizon_frame(bytes: &[u8; HORIZON_FRAME_WIRE_BYTES]) -> HorizonClockFrame {
    let flags = bytes[27];
    HorizonClockFrame {
        lookahead: MusicalLookaheadFrame {
            sample_rate_hz: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            ticks_per_quarter: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            position_tick: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
            lookahead_ticks: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            milli_bpm: u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
            meter_numerator: bytes[24],
            meter_denominator: bytes[25],
            key_root_pc: bytes[26],
            key_is_minor: (flags & 1) != 0,
            vocal_occupied: (flags & 2) != 0,
            energy_permille: u16::from_le_bytes([bytes[28], bytes[29]]),
        },
        downbeat_phase_ticks: u32::from_le_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]),
        ticks_until_cutoff: u32::from_le_bytes([bytes[36], bytes[37], bytes[38], bytes[39]]),
        vocal_free_window_ticks: u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]),
        next_drum_transient_ticks: u32::from_le_bytes([bytes[44], bytes[45], bytes[46], bytes[47]]),
        chord_interval_mask: u32::from_le_bytes([bytes[48], bytes[49], bytes[50], bytes[51]]),
        presentation_time_ns: u64::from_le_bytes([
            bytes[56], bytes[57], bytes[58], bytes[59], bytes[60], bytes[61], bytes[62], bytes[63],
        ]),
        output_latency_ns: u64::from_le_bytes([
            bytes[64], bytes[65], bytes[66], bytes[67], bytes[68], bytes[69], bytes[70], bytes[71],
        ]),
    }
}

/// Packs a [`CharmOutput`] into the `i64` register return value of `sascharm_process_block_v1`.
///
/// - Bits `0..16`: signed `i16` `energy_nudge_permille` (`-1000..=1000`)
/// - Bit `16`: `request_stay`
/// - Bit `17`: `wrote_overlay`
#[must_use]
pub fn pack_charm_output(output: CharmOutput) -> i64 {
    let nudge = output.vote.energy_nudge_permille.clamp(-1000, 1000) as u16;
    let mut word = u64::from(nudge);
    if output.vote.request_stay {
        word |= 1 << 16;
    }
    if output.wrote_overlay {
        word |= 1 << 17;
    }
    word as i64
}

/// Unpacks the `i64` return value of `sascharm_process_block_v1` into a [`CharmOutput`].
#[must_use]
pub fn unpack_charm_output(raw: i64) -> CharmOutput {
    let word = raw as u64;
    let nudge = ((word & 0xFFFF) as u16 as i16).clamp(-1000, 1000);
    CharmOutput {
        vote: WayfinderVote {
            energy_nudge_permille: nudge,
            request_stay: ((word >> 16) & 1) != 0,
        },
        wrote_overlay: ((word >> 17) & 1) != 0,
    }
}

/// Encodes the 20-byte fixed prefix of a `.sascharm` v1 container header.
#[must_use]
pub fn encode_sascharm_fixed_header(
    desc: &SascharmDescriptor<'_>,
) -> Option<[u8; SASCHARM_FIXED_HEADER_BYTES]> {
    let id_bytes = desc.manifest.id.as_bytes();
    let name_bytes = desc.manifest.name.as_bytes();
    if id_bytes.len() > MAX_CHARM_IDENTITY_BYTES || name_bytes.len() > MAX_CHARM_IDENTITY_BYTES {
        return None;
    }
    let pw = &desc.manifest.powers;
    let pm = &desc.manifest.permissions;
    let powers_bits = u8::from(pw.traversal_steering)
        | (u8::from(pw.overlay_audio) << 1)
        | (u8::from(pw.master_fx) << 2);
    let perm_bits = u8::from(pm.network)
        | (u8::from(pm.filesystem) << 1)
        | (u8::from(pm.wall_clock) << 2)
        | (u8::from(pm.ambient_audio) << 3)
        | (u8::from(pm.coarse_context) << 4)
        | (u8::from(pm.voice_intent) << 5);
    let meta_flags = u8::from(desc.modifies_harmony) | ((desc.macro_count & 0x0F) << 4);

    let mut hdr = [0u8; SASCHARM_FIXED_HEADER_BYTES];
    hdr[0..4].copy_from_slice(&SASCHARM_MAGIC);
    hdr[4..8].copy_from_slice(&SASCHARM_CONTAINER_VERSION.to_le_bytes());
    hdr[8..12].copy_from_slice(&desc.manifest.abi_version.to_le_bytes());
    hdr[12] = powers_bits;
    hdr[13] = perm_bits;
    hdr[14] = desc.replaced_roles_mask;
    hdr[15] = meta_flags;
    hdr[16..18].copy_from_slice(&(id_bytes.len() as u16).to_le_bytes());
    hdr[18..20].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    Some(hdr)
}

/// Zero-allocation `#![no_std]` parser unpacking a `.sascharm` binary into its
/// borrowed [`SascharmDescriptor`] and embedded `.wasm` payload slice.
pub fn unpack_sascharm_container(
    bytes: &[u8],
) -> Result<(SascharmDescriptor<'_>, &[u8]), SascharmWireError> {
    if bytes.len() < SASCHARM_FIXED_HEADER_BYTES {
        return Err(SascharmWireError::Truncated);
    }
    if bytes[0..4] != SASCHARM_MAGIC {
        return Err(SascharmWireError::InvalidMagic);
    }
    let container_version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if container_version != SASCHARM_CONTAINER_VERSION {
        return Err(SascharmWireError::UnsupportedContainerVersion(
            container_version,
        ));
    }
    let abi_version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let powers_bits = bytes[12];
    let perm_bits = bytes[13];
    let replaced_roles_mask = bytes[14];
    let meta_flags = bytes[15];
    let id_len = usize::from(u16::from_le_bytes([bytes[16], bytes[17]]));
    let name_len = usize::from(u16::from_le_bytes([bytes[18], bytes[19]]));
    if id_len > MAX_CHARM_IDENTITY_BYTES || name_len > MAX_CHARM_IDENTITY_BYTES {
        return Err(SascharmWireError::InvalidIdentity);
    }
    let id_start = SASCHARM_FIXED_HEADER_BYTES;
    let name_start = id_start + id_len;
    let wasm_start = name_start + name_len;
    if bytes.len() < wasm_start + 8 {
        return Err(SascharmWireError::Truncated);
    }
    let id = core::str::from_utf8(&bytes[id_start..name_start])
        .map_err(|_| SascharmWireError::InvalidIdentity)?;
    let name = core::str::from_utf8(&bytes[name_start..wasm_start])
        .map_err(|_| SascharmWireError::InvalidIdentity)?;
    let wasm = &bytes[wasm_start..];
    if wasm[0..4] != *b"\0asm" {
        return Err(SascharmWireError::InvalidWasmMagic);
    }

    let desc = SascharmDescriptor {
        manifest: CharmManifest {
            id,
            name,
            abi_version: if abi_version == 0 {
                CHARM_ABI_VERSION
            } else {
                abi_version
            },
            powers: CharmPowers {
                traversal_steering: (powers_bits & 1) != 0,
                overlay_audio: (powers_bits & 2) != 0,
                master_fx: (powers_bits & 4) != 0,
            },
            permissions: CharmPermissions {
                network: (perm_bits & 1) != 0,
                filesystem: (perm_bits & 2) != 0,
                wall_clock: (perm_bits & 4) != 0,
                ambient_audio: (perm_bits & 8) != 0,
                coarse_context: (perm_bits & 16) != 0,
                voice_intent: (perm_bits & 32) != 0,
            },
        },
        replaced_roles_mask,
        modifies_harmony: (meta_flags & 1) != 0,
        macro_count: (meta_flags >> 4) & 0x0F,
    };
    Ok((desc, wasm))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizon_frame_and_charm_output_roundtrip_bit_exact() {
        let frame = HorizonClockFrame {
            lookahead: MusicalLookaheadFrame {
                sample_rate_hz: 48_000,
                ticks_per_quarter: 960,
                position_tick: 15_360,
                lookahead_ticks: 3_840,
                milli_bpm: 126_500,
                meter_numerator: 7,
                meter_denominator: 8,
                key_root_pc: 9,
                key_is_minor: true,
                energy_permille: 825,
                vocal_occupied: true,
            },
            downbeat_phase_ticks: 1_440,
            ticks_until_cutoff: 2_880,
            vocal_free_window_ticks: 960,
            next_drum_transient_ticks: 240,
            chord_interval_mask: 0b0100_1001_0001,
            presentation_time_ns: 9_876_543_210,
            output_latency_ns: 12_500_000,
        };
        let bytes = encode_horizon_frame(&frame);
        assert_eq!(decode_horizon_frame(&bytes), frame);

        let out = CharmOutput {
            vote: WayfinderVote {
                energy_nudge_permille: -275,
                request_stay: true,
            },
            wrote_overlay: true,
        };
        assert_eq!(unpack_charm_output(pack_charm_output(out)), out);
    }
}
