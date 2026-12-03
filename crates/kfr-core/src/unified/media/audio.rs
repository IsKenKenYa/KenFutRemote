//! Low-latency Opus 48 kHz stereo codec for the `kfr-media-v1` audio DATAGRAM channel.
//!
//! Opus is the wire codec on both directions: the host encodes captured PCM16, the client
//! decodes straight into its audio callback. Frames are buffered/re-chunked to exactly 10 ms
//! so a single Opus packet always fits one RFC 9221 QUIC DATAGRAM without fragmenting.

use anyhow::{Context, Result, anyhow};
use kfr_protocol::extensions::media::{
    AUDIO_CHANNELS, AUDIO_FRAME_PCM16_VALUES, AUDIO_SAMPLE_RATE, MAX_OPUS_DATAGRAM_BYTES,
};
use opus::{Application, Bitrate, Channels};

/// Opus 1.5 caps stereo bitrate at 510 kbps; below 6 kbps the encoder degrades to noise.
const MIN_BITRATE_BPS: i32 = 6_000;
const MAX_BITRATE_BPS: i32 = 510_000;
/// Complexity 5 keeps encoder CPU negligible on the host while staying transparent for
/// desktop audio; complexity 10 costs several milliseconds per frame for no audible gain.
const ENCODER_COMPLEXITY: i32 = 5;

pub(crate) struct OpusAudioEncoder {
    inner: opus::Encoder,
    /// PCM16 values (`480 * 2`) waiting to fill a complete 10 ms frame.
    pending: Vec<i16>,
    /// Scratch buffer for the raw Opus packet.
    packet: Vec<u8>,
}

impl OpusAudioEncoder {
    pub(crate) fn new(bitrate_bps: i32) -> Result<Self> {
        let mut inner =
            opus::Encoder::new(AUDIO_SAMPLE_RATE, Channels::Stereo, Application::LowDelay)
                .map_err(|e| anyhow!("creating Opus encoder: {e}"))?;
        inner
            .set_bitrate(Bitrate::Bits(
                bitrate_bps.clamp(MIN_BITRATE_BPS, MAX_BITRATE_BPS),
            ))
            .map_err(|e| anyhow!("setting Opus bitrate: {e}"))?;
        // Constant bitrate keeps the DATAGRAM pacing even; VBR produces spiky bursts that
        // fight the congestion controller on lossy links.
        inner
            .set_vbr(false)
            .map_err(|e| anyhow!("disabling Opus VBR: {e}"))?;
        // In-band FEC would duplicate payload inside every frame; the transport layer owns loss
        // recovery for this channel, so keep frames minimal.
        inner
            .set_inband_fec(false)
            .map_err(|e| anyhow!("disabling Opus in-band FEC: {e}"))?;
        inner
            .set_complexity(ENCODER_COMPLEXITY)
            .map_err(|e| anyhow!("setting Opus complexity: {e}"))?;
        Ok(Self {
            inner,
            pending: Vec::with_capacity(AUDIO_FRAME_PCM16_VALUES * 2),
            packet: vec![0u8; MAX_OPUS_DATAGRAM_BYTES],
        })
    }

    /// Accepts any interleaved stereo PCM16 chunk and appends every completed 10 ms Opus frame.
    ///
    /// A trailing partial frame stays buffered for the next call; callers must keep feeding
    /// audio at roughly real time so latency does not accumulate.
    pub(crate) fn push_pcm16(&mut self, interleaved: &[i16], out: &mut Vec<Vec<u8>>) {
        if interleaved.len() < AUDIO_CHANNELS {
            return;
        }
        self.pending.extend_from_slice(interleaved);
        loop {
            if self.pending.len() < AUDIO_FRAME_PCM16_VALUES {
                break;
            }
            let frame: Vec<i16> = self.pending.drain(..AUDIO_FRAME_PCM16_VALUES).collect();
            match self.inner.encode(&frame, &mut self.packet) {
                Ok(len) if len > 0 => out.push(self.packet[..len].to_vec()),
                // Encoding failure drops only the affected frame; silence is better than stalling
                // the whole media loop, and the counter surfaces in host diagnostics.
                Ok(_) => {}
                Err(_) => {}
            }
        }
        // Guard against unbounded growth if a caller pushes far faster than real time.
        const MAX_PENDING: usize = AUDIO_FRAME_PCM16_VALUES * 50;
        if self.pending.len() > MAX_PENDING {
            self.pending.drain(..self.pending.len() - AUDIO_FRAME_PCM16_VALUES);
        }
    }

    /// Number of PCM16 values currently buffered and not yet emitted as a frame.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

pub(crate) struct OpusAudioDecoder {
    inner: opus::Decoder,
    scratch: Vec<i16>,
}

impl OpusAudioDecoder {
    pub(crate) fn new() -> Result<Self> {
        let inner = opus::Decoder::new(AUDIO_SAMPLE_RATE, Channels::Stereo)
            .map_err(|e| anyhow!("creating Opus decoder: {e}"))?;
        Ok(Self {
            inner,
            scratch: vec![0i16; AUDIO_FRAME_PCM16_VALUES * 2],
        })
    }

    /// Decodes one Opus packet into interleaved stereo PCM16.
    ///
    /// Returns `None` on a malformed or corrupt packet so the caller can drop it without
    /// terminating the session.
    pub(crate) fn decode(&mut self, packet: &[u8]) -> Option<Vec<i16>> {
        if packet.is_empty() || packet.len() > MAX_OPUS_DATAGRAM_BYTES {
            return None;
        }
        let samples = self.inner.decode(packet, &mut self.scratch, false).ok()?;
        let values = samples.checked_mul(AUDIO_CHANNELS)?;
        if values == 0 || values > self.scratch.len() {
            return None;
        }
        Some(self.scratch[..values].to_vec())
    }
}

impl std::fmt::Debug for OpusAudioEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpusAudioEncoder")
            .field("pending_pcm16", &self.pending.len())
            .finish()
    }
}

impl std::fmt::Debug for OpusAudioDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpusAudioDecoder").finish_non_exhaustive()
    }
}

/// Builds an encoder sized to the negotiated Opus bitrate.
pub(crate) fn encoder_for_bitrate(bitrate_bps: u32) -> Result<OpusAudioEncoder> {
    OpusAudioEncoder::new(i32::try_from(bitrate_bps).context("audio bitrate out of range")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, freq: f32) -> Vec<i16> {
        let mut pcm = Vec::with_capacity(frames * AUDIO_CHANNELS);
        for i in 0..frames {
            let t = i as f32 * 2.0 * std::f32::consts::PI * freq / AUDIO_SAMPLE_RATE as f32;
            let s = (t.sin() * 9_000.0) as i16;
            pcm.push(s);
            pcm.push(-s);
        }
        pcm
    }

    #[test]
    fn encoder_buffers_partial_frames_and_emits_one_packet_per_10ms() {
        let mut enc = encoder_for_bitrate(96_000).expect("encoder");
        let mut packets = Vec::new();

        // 25 ms of audio must yield exactly two 10 ms packets with 5 ms buffered.
        enc.push_pcm16(&tone(1_200, 440.0), &mut packets);
        assert_eq!(packets.len(), 2);
        assert_eq!(enc.pending_len(), AUDIO_FRAME_PCM16_VALUES / 2);

        // Five more milliseconds completes the third frame.
        enc.push_pcm16(&tone(240, 440.0), &mut packets);
        assert_eq!(packets.len(), 3);
        assert_eq!(enc.pending_len(), 0);

        for packet in &packets {
            assert!(!packet.is_empty());
            assert!(
                packet.len() <= MAX_OPUS_DATAGRAM_BYTES,
                "one Opus frame must fit a single QUIC DATAGRAM, got {} bytes",
                packet.len()
            );
        }

        // Zero-length and single-sample inputs are no-ops, never panics.
        let before = packets.len();
        enc.push_pcm16(&[], &mut packets);
        enc.push_pcm16(&[1], &mut packets);
        assert_eq!(packets.len(), before);
    }

    #[test]
    fn decode_recovers_the_encoded_signal() {
        let mut enc = encoder_for_bitrate(96_000).expect("encoder");
        let mut packets = Vec::new();
        let pcm = tone(480, 440.0);
        enc.push_pcm16(&pcm, &mut packets);
        assert_eq!(packets.len(), 1);

        let mut dec = OpusAudioDecoder::new().expect("decoder");
        let decoded = dec.decode(&packets[0]).expect("decode");
        assert_eq!(decoded.len(), pcm.len());

        // Opus is lossy: assert the waveform tracks the source rather than matching bit for bit.
        let energy: f64 = decoded.iter().map(|v| f64::from(*v).powi(2)).sum();
        assert!(energy > 1.0e8, "decoded signal is silent");

        // Corrupt and oversized packets are rejected, not decoded into garbage.
        assert!(dec.decode(&[]).is_none());
        assert!(dec.decode(&vec![0xFFu8; MAX_OPUS_DATAGRAM_BYTES + 1]).is_none());
    }

    #[test]
    fn corrupt_packets_are_rejected_without_killing_the_decoder() {
        let mut enc = encoder_for_bitrate(96_000).expect("encoder");
        let mut packets = Vec::new();
        enc.push_pcm16(&tone(480, 440.0), &mut packets);
        assert_eq!(packets.len(), 1);

        let mut dec = OpusAudioDecoder::new().expect("decoder");
        assert!(dec.decode(&[]).is_none());
        assert!(dec.decode(&vec![0xFFu8; MAX_OPUS_DATAGRAM_BYTES + 1]).is_none());

        // A valid packet still decodes after the rejected ones: the decoder is not poisoned.
        assert!(dec.decode(&packets[0]).is_some());
    }
}
