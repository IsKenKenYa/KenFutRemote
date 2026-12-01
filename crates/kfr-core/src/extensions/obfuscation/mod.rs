//! Symmetric UDP header transform and session-relative port-hop scheduling.

use std::time::Duration;

pub use kfr_protocol::extensions::obfuscation::{
    OBFUSCATED_HEADER_BYTES, ObfuscationProfile, ObfuscationProfileStub, SessionNonce,
};

/// XORs at most the first 32 bytes with the negotiated session nonce. Apply
/// the same operation on receive. Transport encryption and authentication
/// remain the responsibility of QUIC.
pub fn xor_datagram_header(datagram: &mut [u8], nonce: &SessionNonce) {
    for (byte, mask) in datagram.iter_mut().zip(nonce) {
        *byte ^= mask;
    }
}

/// Returns the zero-based slot measured from the session's agreed start.
/// Disabled profiles and zero intervals have no slot.
pub fn port_hopping_slot(profile: &ObfuscationProfile, elapsed: Duration) -> Option<u64> {
    if !profile.enabled {
        return None;
    }
    elapsed
        .as_secs()
        .checked_div(profile.port_hopping_interval_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xor_header_has_a_stable_byte_order_and_preserves_payload() {
        let nonce = std::array::from_fn(|index| index as u8 + 1);
        let original = [0xff; 40];
        let mut datagram = original;
        xor_datagram_header(&mut datagram, &nonce);
        for (index, &mask) in nonce.iter().enumerate() {
            assert_eq!(datagram[index], 0xff ^ mask);
        }
        assert_eq!(&datagram[32..], &original[32..]);
        xor_datagram_header(&mut datagram, &nonce);
        assert_eq!(datagram, original);

        xor_datagram_header(&mut [], &nonce);
        let mut short = [10, 20, 30];
        xor_datagram_header(&mut short, &nonce);
        assert_eq!(short, [11, 22, 29]);
        xor_datagram_header(&mut short, &nonce);
        assert_eq!(short, [10, 20, 30]);
    }

    #[test]
    fn port_slot_changes_at_exact_interval_boundaries() {
        let mut profile = ObfuscationProfile::default();
        assert_eq!(port_hopping_slot(&profile, Duration::from_secs(60)), None);
        profile.enabled = true;
        for (ms, slot) in [(0, 0), (29_999, 0), (30_000, 1), (59_999, 1), (60_000, 2)] {
            assert_eq!(
                port_hopping_slot(&profile, Duration::from_millis(ms)),
                Some(slot)
            );
        }
        profile.port_hopping_interval_secs = 1;
        assert_eq!(port_hopping_slot(&profile, Duration::MAX), Some(u64::MAX));
        profile.port_hopping_interval_secs = 0;
        assert_eq!(port_hopping_slot(&profile, Duration::MAX), None);
    }
}
