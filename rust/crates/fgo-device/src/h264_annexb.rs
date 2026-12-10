//! Streaming H.264 Annex-B NALU parser and AVCC packetizer for VideoToolbox decoding.

/// H.264 NAL unit type (`nal_unit_type = header & 0x1F`).
pub const NALU_NON_IDR_SLICE: u8 = 1;
pub const NALU_IDR_SLICE: u8 = 5;
pub const NALU_SEI: u8 = 6;
pub const NALU_SPS: u8 = 7;
pub const NALU_PPS: u8 = 8;
pub const NALU_AUD: u8 = 9;

/// Return the 5-bit H.264 NAL unit type, or `0` if empty.
pub fn nalu_type(nalu: &[u8]) -> u8 {
    nalu.first().map_or(0, |&b| b & 0x1F)
}

/// Pack a raw NAL unit (without start code) into an AVCC 4-byte big-endian length-prefixed buffer.
pub fn pack_avcc_nalu(nalu: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(4 + nalu.len());
    out.extend_from_slice(&(nalu.len() as u32).to_be_bytes());
    out.extend_from_slice(nalu);
}

/// Find the next Annex-B start code (`00 00 01` or `00 00 00 01`) in `buf[from..]`.
/// Returns `(start_code_offset, start_code_len)`.
fn find_start_code(buf: &[u8], from: usize) -> Option<(usize, usize)> {
    if buf.len() < from + 3 {
        return None;
    }
    let mut i = from;
    let end = buf.len() - 2;
    while i < end {
        if buf[i] == 0 && buf[i + 1] == 0 {
            if buf[i + 2] == 1 {
                return Some((i, 3));
            }
            if i + 3 < buf.len() && buf[i + 2] == 0 && buf[i + 3] == 1 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

/// Incremental Annex-B byte-stream splitter that handles arbitrary TCP chunk boundaries.
#[derive(Default)]
pub struct AnnexBParser {
    buf: Vec<u8>,
    /// Byte index in `buf` where the current NALU payload starts (immediately after its start code).
    nalu_start: Option<usize>,
}

impl AnnexBParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed raw Annex-B bytes and return all complete NAL units (without start codes).
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        if chunk.is_empty() {
            return Vec::new();
        }
        let prev_len = self.buf.len();
        self.buf.extend_from_slice(chunk);

        let mut out = Vec::new();
        let mut scan_from = if let Some(start) = self.nalu_start {
            // Back up 3 bytes into the previous buffer so a start code split across chunks is caught.
            prev_len.saturating_sub(3).max(start)
        } else {
            0
        };

        loop {
            if self.nalu_start.is_none() {
                if let Some((pos, sc_len)) = find_start_code(&self.buf, scan_from) {
                    self.nalu_start = Some(pos + sc_len);
                    scan_from = pos + sc_len;
                } else {
                    // Keep up to the last 3 bytes in case they begin a split start code.
                    if self.buf.len() > 3 {
                        let drop_n = self.buf.len() - 3;
                        self.buf.drain(..drop_n);
                    }
                    break;
                }
            }

            let start = self.nalu_start.unwrap();
            if let Some((next_pos, next_sc_len)) = find_start_code(&self.buf, scan_from) {
                if next_pos > start {
                    out.push(self.buf[start..next_pos].to_vec());
                }
                self.nalu_start = Some(next_pos + next_sc_len);
                scan_from = next_pos + next_sc_len;
            } else {
                // Compact consumed prefix before the active NALU.
                if start > 0 {
                    self.buf.drain(..start);
                    self.nalu_start = Some(0);
                }
                break;
            }
        }

        out
    }

    /// Flush the final buffered NALU at end-of-stream.
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        let start = self.nalu_start.take()?;
        let nalu = if start < self.buf.len() {
            Some(self.buf[start..].to_vec())
        } else {
            None
        };
        self.buf.clear();
        nalu
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_3byte_and_4byte_start_codes_across_arbitrary_chunks() {
        let mut stream = Vec::new();
        // Leading junk before first start code.
        stream.extend_from_slice(&[0xFF, 0x00]);
        // 4-byte start code + SPS
        stream.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E]);
        // 3-byte start code + PPS
        stream.extend_from_slice(&[0x00, 0x00, 0x01, 0x68, 0xCE, 0x38, 0x80]);
        // 4-byte start code + IDR
        stream.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21]);
        // 3-byte start code + non-IDR P-frame
        stream.extend_from_slice(&[0x00, 0x00, 0x01, 0x41, 0x9A, 0x01]);

        // Feed 2 bytes at a time to stress chunk-boundary start-code detection.
        let mut parser = AnnexBParser::new();
        let mut nalus = Vec::new();
        for piece in stream.chunks(2) {
            nalus.extend(parser.push(piece));
        }
        if let Some(last) = parser.flush() {
            nalus.push(last);
        }

        assert_eq!(nalus.len(), 4);
        assert_eq!(nalu_type(&nalus[0]), NALU_SPS);
        assert_eq!(nalus[0], vec![0x67, 0x42, 0x00, 0x1E]);
        assert_eq!(nalu_type(&nalus[1]), NALU_PPS);
        assert_eq!(nalus[1], vec![0x68, 0xCE, 0x38, 0x80]);
        assert_eq!(nalu_type(&nalus[2]), NALU_IDR_SLICE);
        assert_eq!(nalus[2], vec![0x65, 0x88, 0x84, 0x21]);
        assert_eq!(nalu_type(&nalus[3]), NALU_NON_IDR_SLICE);
        assert_eq!(nalus[3], vec![0x41, 0x9A, 0x01]);
    }

    #[test]
    fn packs_avcc_with_4byte_big_endian_length() {
        let mut avcc = Vec::new();
        pack_avcc_nalu(&[0x65, 0x88, 0x84], &mut avcc);
        assert_eq!(avcc, vec![0x00, 0x00, 0x00, 0x03, 0x65, 0x88, 0x84]);
    }
}
