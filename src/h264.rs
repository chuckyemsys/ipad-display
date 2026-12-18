use bytes::{BufMut, Bytes, BytesMut};
use std::time::{SystemTime, UNIX_EPOCH};

/// A single H.264 Annex-B video frame (Access Unit) ready to send to WebCodecs VideoDecoder.
#[derive(Debug, Clone)]
pub struct VideoPacket {
    pub is_keyframe: bool,
    #[allow(dead_code)]
    pub timestamp_us: u64,
    /// Wire-ready WebSocket binary payload:
    /// [0]    : 0x01 = keyframe (includes SPS+PPS), 0x02 = delta frame
    /// [1..9] : timestamp_us (little-endian u64)
    /// [9..]  : H.264 Annex-B bytes
    pub wire_bytes: Bytes,
}

/// Incremental H.264 Annex-B parser that splits raw byte chunks from FFmpeg stdout
/// into complete Access Units (frames), caches SPS/PPS, and prepends SPS+PPS to every IDR keyframe.
pub struct AnnexBFramer {
    buf: Vec<u8>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    current_au: Vec<u8>,
    current_has_vcl: bool,
    current_is_idr: bool,
    start_us: u64,
}

impl AnnexBFramer {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(256 * 1024),
            sps: None,
            pps: None,
            current_au: Vec::with_capacity(128 * 1024),
            current_has_vcl: false,
            current_is_idr: false,
            start_us: now_us(),
        }
    }

    /// Feed raw bytes from FFmpeg stdout and return zero or more completed frames.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<VideoPacket> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();

        // Find all start code positions in self.buf
        let positions = find_start_codes(&self.buf);
        if positions.len() < 2 {
            // Need at least 2 start codes to know one complete NAL unit has ended
            if self.buf.len() > 8 * 1024 * 1024 {
                self.buf.clear();
            }
            return out;
        }

        // Process all complete NAL units up to the last start code
        for i in 0..positions.len() - 1 {
            let (sc_pos, sc_len) = positions[i];
            let (next_sc_pos, _) = positions[i + 1];
            let nal_start = sc_pos + sc_len;
            if nal_start >= next_sc_pos {
                continue;
            }
            let nal_type = self.buf[nal_start] & 0x1F;
            let first_mb = is_first_mb_in_slice(&self.buf[nal_start..next_sc_pos]);

            match nal_type {
                // SPS
                7 => {
                    if self.current_has_vcl {
                        if let Some(pkt) = self.flush_au() {
                            out.push(pkt);
                        }
                    }
                    let nal_body = &self.buf[nal_start..next_sc_pos];
                    let mut full = Vec::with_capacity(4 + nal_body.len());
                    full.extend_from_slice(&[0, 0, 0, 1]);
                    full.extend_from_slice(nal_body);
                    self.sps = Some(full);
                }
                // PPS
                8 => {
                    if self.current_has_vcl {
                        if let Some(pkt) = self.flush_au() {
                            out.push(pkt);
                        }
                    }
                    let nal_body = &self.buf[nal_start..next_sc_pos];
                    let mut full = Vec::with_capacity(4 + nal_body.len());
                    full.extend_from_slice(&[0, 0, 0, 1]);
                    full.extend_from_slice(nal_body);
                    self.pps = Some(full);
                }
                // AUD (Access Unit Delimiter)
                9 => {
                    if self.current_has_vcl {
                        if let Some(pkt) = self.flush_au() {
                            out.push(pkt);
                        }
                    }
                }
                // IDR Slice (Keyframe)
                5 => {
                    if self.current_has_vcl && (!self.current_is_idr || first_mb) {
                        if let Some(pkt) = self.flush_au() {
                            out.push(pkt);
                        }
                    }
                    self.current_is_idr = true;
                    self.current_has_vcl = true;
                    self.current_au.extend_from_slice(&[0, 0, 0, 1]);
                    self.current_au
                        .extend_from_slice(&self.buf[nal_start..next_sc_pos]);
                }
                // Non-IDR Slice (P/B frame)
                1 => {
                    if self.current_has_vcl && (self.current_is_idr || first_mb) {
                        if let Some(pkt) = self.flush_au() {
                            out.push(pkt);
                        }
                    }
                    self.current_has_vcl = true;
                    self.current_au.extend_from_slice(&[0, 0, 0, 1]);
                    self.current_au
                        .extend_from_slice(&self.buf[nal_start..next_sc_pos]);
                }
                // SEI or other metadata: ignore to keep payload clean and minimal
                _ => {}
            }
        }

        // Keep only the tail starting at the last start code
        let (last_pos, _) = *positions.last().unwrap();
        self.buf.drain(0..last_pos);

        out
    }

    fn flush_au(&mut self) -> Option<VideoPacket> {
        if !self.current_has_vcl || self.current_au.is_empty() {
            self.current_au.clear();
            self.current_has_vcl = false;
            self.current_is_idr = false;
            return None;
        }

        let is_keyframe = self.current_is_idr;
        let ts = now_us().saturating_sub(self.start_us);

        let extra_len = if is_keyframe {
            self.sps.as_ref().map_or(0, |v| v.len()) + self.pps.as_ref().map_or(0, |v| v.len())
        } else {
            0
        };

        let mut wire = BytesMut::with_capacity(9 + extra_len + self.current_au.len());
        wire.put_u8(if is_keyframe { 0x01 } else { 0x02 });
        wire.put_u64_le(ts);

        if is_keyframe {
            if let Some(sps) = &self.sps {
                wire.extend_from_slice(sps);
            }
            if let Some(pps) = &self.pps {
                wire.extend_from_slice(pps);
            }
        }
        wire.extend_from_slice(&self.current_au);

        self.current_au.clear();
        self.current_has_vcl = false;
        self.current_is_idr = false;

        Some(VideoPacket {
            is_keyframe,
            timestamp_us: ts,
            wire_bytes: wire.freeze(),
        })
    }
}

/// Check if first_mb_in_slice == 0 (Exp-Golomb leading bit is 1 at bit 0 of byte 1),
/// indicating the start of a new frame/picture.
fn is_first_mb_in_slice(nal_body: &[u8]) -> bool {
    if nal_body.len() < 2 {
        return true;
    }
    (nal_body[1] & 0x80) != 0
}

/// Find all Annex-B start codes (`00 00 01` or `00 00 00 01`) and return `(offset, length)`.
fn find_start_codes(data: &[u8]) -> Vec<(usize, usize)> {
    let mut res = Vec::new();
    let len = data.len();
    let mut i = 0;
    while i + 3 < len {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                res.push((i, 3));
                i += 3;
                continue;
            } else if i + 3 < len && data[i + 2] == 0 && data[i + 3] == 1 {
                res.push((i, 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    res
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}
