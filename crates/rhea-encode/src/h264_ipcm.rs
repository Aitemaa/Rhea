//! Pure-Rust H.264 Baseline Annex-B I-PCM frame encoder.
//!
//! Produces standards-compliant, FFmpeg/browser-decodable H.264 IDR frames from BGRA8
//! buffers with zero external libraries. Used for deterministic self-tests, headless CI,
//! and fallback capture when a Linux GPU lacks Vulkan Video / VA-API encode drivers.

struct BitWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits: u8,
}

impl BitWriter {
    fn new(cap: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(cap),
            cur: 0,
            bits: 0,
        }
    }

    fn write_bit(&mut self, bit: u8) {
        self.cur = (self.cur << 1) | (bit & 1);
        self.bits += 1;
        if self.bits == 8 {
            self.bytes.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn write_bits(&mut self, val: u32, count: u8) {
        for i in (0..count).rev() {
            self.write_bit(((val >> i) & 1) as u8);
        }
    }

    fn write_ue(&mut self, val: u32) {
        let code_num = val + 1;
        let leading_zeros = (31 - code_num.leading_zeros()) as u8;
        for _ in 0..leading_zeros {
            self.write_bit(0);
        }
        self.write_bits(code_num, leading_zeros + 1);
    }

    fn write_se(&mut self, val: i32) {
        let code = if val <= 0 {
            (-2 * val) as u32
        } else {
            (2 * val - 1) as u32
        };
        self.write_ue(code);
    }

    fn align_zero(&mut self) {
        if self.bits > 0 {
            self.cur <<= 8 - self.bits;
            self.bytes.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn write_rbsp_trailing(&mut self) {
        self.write_bit(1);
        self.align_zero();
    }

    fn write_byte_aligned(&mut self, byte: u8) {
        debug_assert_eq!(self.bits, 0);
        self.bytes.push(byte);
    }

    fn into_annex_b_nal(self, nal_header: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bytes.len() + 16);
        out.extend_from_slice(&[0, 0, 0, 1, nal_header]);
        // Insert emulation prevention byte (0x03) after any `00 00` followed by `00..=03`.
        let mut zeros = 0u8;
        for b in self.bytes {
            if zeros == 2 && b <= 3 {
                out.push(0x03);
                zeros = 0;
            }
            out.push(b);
            if b == 0 {
                zeros = zeros.saturating_add(1);
            } else {
                zeros = 0;
            }
        }
        out
    }
}

/// Encodes a BGRA8 image into a valid Annex-B H.264 Baseline IDR packet (SPS + PPS + I-PCM slice).
/// Dimensions are cropped/aligned down to multiples of 16 (minimum 16×16).
pub fn encode_bgra_idr_annex_b(
    bgra: &[u8],
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
    idr_pic_id: u32,
) -> Vec<u8> {
    let mb_w = (out_w / 16).max(1);
    let mb_h = (out_h / 16).max(1);
    let enc_w = mb_w * 16;
    let enc_h = mb_h * 16;

    // 1. SPS (Baseline profile_idc = 66, level 4.1 = 41)
    let mut sps = BitWriter::new(32);
    sps.write_bits(66, 8); // profile_idc = Baseline
    sps.write_bits(0xC0, 8); // constraint_set0_flag | constraint_set1_flag
    sps.write_bits(41, 8); // level_idc = 4.1
    sps.write_ue(0); // seq_parameter_set_id
    sps.write_ue(0); // log2_max_frame_num_minus4
    sps.write_ue(0); // pic_order_cnt_type
    sps.write_ue(0); // log2_max_pic_order_cnt_lsb_minus4
    sps.write_ue(0); // max_num_ref_frames
    sps.write_bit(0); // gaps_in_frame_num_value_allowed_flag
    sps.write_ue(mb_w - 1); // pic_width_in_mbs_minus1
    sps.write_ue(mb_h - 1); // pic_height_in_map_units_minus1
    sps.write_bit(1); // frame_mbs_only_flag
    sps.write_bit(0); // direct_8x8_inference_flag
    sps.write_bit(0); // frame_cropping_flag
    sps.write_bit(0); // vui_parameters_present_flag
    sps.write_rbsp_trailing();

    // 2. PPS
    let mut pps = BitWriter::new(16);
    pps.write_ue(0); // pic_parameter_set_id
    pps.write_ue(0); // seq_parameter_set_id
    pps.write_bit(0); // entropy_coding_mode_flag (CAVLC)
    pps.write_bit(0); // bottom_field_pic_order_in_frame_present_flag
    pps.write_ue(0); // num_slice_groups_minus1
    pps.write_ue(0); // num_ref_idx_l0_default_active_minus1
    pps.write_ue(0); // num_ref_idx_l1_default_active_minus1
    pps.write_bit(0); // weighted_pred_flag
    pps.write_bits(0, 2); // weighted_bipred_idc
    pps.write_se(0); // pic_init_qp_minus26
    pps.write_se(0); // pic_init_qs_minus26
    pps.write_se(0); // chroma_qp_index_offset
    pps.write_bit(0); // deblocking_filter_control_present_flag
    pps.write_bit(0); // constrained_intra_pred_flag
    pps.write_bit(0); // redundant_pic_cnt_present_flag
    pps.write_rbsp_trailing();

    // 3. IDR Slice with I_PCM macroblocks (mb_type = 25 in I-slice)
    let mut slice = BitWriter::new((mb_w * mb_h * 390) as usize);
    slice.write_ue(0); // first_mb_in_slice
    slice.write_ue(7); // slice_type = I (all slices in picture are I)
    slice.write_ue(0); // pic_parameter_set_id
    slice.write_bits(0, 4); // frame_num (log2_max_frame_num = 4)
    slice.write_ue(idr_pic_id & 0xFFFF); // idr_pic_id
    slice.write_bits(0, 4); // pic_order_cnt_lsb
    slice.write_bit(0); // no_output_of_prior_pics_flag
    slice.write_bit(0); // long_term_reference_flag
    slice.write_se(0); // slice_qp_delta

    let src_w_usize = src_w.max(1) as usize;
    let src_h_usize = src_h.max(1) as usize;

    for mby in 0..mb_h {
        for mbx in 0..mb_w {
            slice.write_ue(25); // I_PCM
            slice.align_zero();

            // 16x16 Luma samples
            for dy in 0..16u32 {
                let y = mby * 16 + dy;
                let sy = ((y as usize * src_h_usize) / enc_h as usize).min(src_h_usize - 1);
                for dx in 0..16u32 {
                    let x = mbx * 16 + dx;
                    let sx = ((x as usize * src_w_usize) / enc_w as usize).min(src_w_usize - 1);
                    let idx = (sy * src_w_usize + sx) * 4;
                    let (b, g, r) = if idx + 3 < bgra.len() {
                        (bgra[idx] as i32, bgra[idx + 1] as i32, bgra[idx + 2] as i32)
                    } else {
                        (20, 20, 20)
                    };
                    let luma = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(16, 235) as u8;
                    slice.write_byte_aligned(luma);
                }
            }

            // 8x8 Cb samples
            for dy in 0..8u32 {
                let y = mby * 16 + dy * 2;
                let sy = ((y as usize * src_h_usize) / enc_h as usize).min(src_h_usize - 1);
                for dx in 0..8u32 {
                    let x = mbx * 16 + dx * 2;
                    let sx = ((x as usize * src_w_usize) / enc_w as usize).min(src_w_usize - 1);
                    let idx = (sy * src_w_usize + sx) * 4;
                    let (b, g, r) = if idx + 3 < bgra.len() {
                        (bgra[idx] as i32, bgra[idx + 1] as i32, bgra[idx + 2] as i32)
                    } else {
                        (20, 20, 20)
                    };
                    let cb = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                    slice.write_byte_aligned(cb);
                }
            }

            // 8x8 Cr samples
            for dy in 0..8u32 {
                let y = mby * 16 + dy * 2;
                let sy = ((y as usize * src_h_usize) / enc_h as usize).min(src_h_usize - 1);
                for dx in 0..8u32 {
                    let x = mbx * 16 + dx * 2;
                    let sx = ((x as usize * src_w_usize) / enc_w as usize).min(src_w_usize - 1);
                    let idx = (sy * src_w_usize + sx) * 4;
                    let (b, g, r) = if idx + 3 < bgra.len() {
                        (bgra[idx] as i32, bgra[idx + 1] as i32, bgra[idx + 2] as i32)
                    } else {
                        (20, 20, 20)
                    };
                    let cr = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                    slice.write_byte_aligned(cr);
                }
            }
        }
    }
    slice.write_rbsp_trailing();

    let mut packet = sps.into_annex_b_nal(0x67);
    packet.extend_from_slice(&pps.into_annex_b_nal(0x68));
    packet.extend_from_slice(&slice.into_annex_b_nal(0x65));
    packet
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhea_core::{EncodedPacket, RingSnapshot, TrackKind, VideoCodec};
    use rhea_mux::{VideoTrackConfig, mux_faststart_mp4};

    #[test]
    fn encodes_valid_h264_and_muxes_mp4() {
        let bgra = vec![0x20u8; 64 * 64 * 4];
        let pkt = encode_bgra_idr_annex_b(&bgra, 64, 64, 64, 64, 0);
        let snap = RingSnapshot {
            video: vec![EncodedPacket {
                track: TrackKind::Video,
                pts_us: 0,
                dts_us: 0,
                duration_us: 33_333,
                is_keyframe: true,
                data: pkt.into(),
            }],
            audio_desktop: vec![],
            audio_mic: vec![],
            duration_us: 33_333,
        };
        let mp4 = mux_faststart_mp4(
            &snap,
            &VideoTrackConfig {
                codec: VideoCodec::H264,
                width: 64,
                height: 64,
                fps: 30,
                color: rhea_mux::VideoColor::Unspecified,
            },
            None,
        )
        .expect("mux should succeed");
        assert!(mp4.len() > 256);
        assert_eq!(&mp4[4..8], b"ftyp");
    }
}
