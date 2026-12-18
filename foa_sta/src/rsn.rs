use core::sync::atomic::Ordering;

use foa::{
    KeySlot,
    esp_wifi_hal::prelude::{AesCipherParameters, CipherParameters, KeyType, MultiLengthKey},
};
use ieee80211::{
    crypto::partition_ptk,
    elements::rsn::{IEEE80211AkmType, IEEE80211CipherSuiteSelector},
};
use portable_atomic::AtomicU64;

use crate::util::HexWrapper;

/// The length of a Pairwise Master Key.
///
/// This is different for two AKMs, which we're luckily very far from implementing.
pub const PMK_LENGTH: usize = 32;
pub const WPA2_PSK_AKM: IEEE80211AkmType = IEEE80211AkmType::Psk;
pub const PTK_LENGTH: usize = WPA2_PSK_AKM.kck_len().unwrap()
    + WPA2_PSK_AKM.kek_len().unwrap()
    + IEEE80211CipherSuiteSelector::Ccmp128.tk_len().unwrap();
/// Maximum group temporal key length (TKIP is 32 bytes, CCMP is 16 bytes).
pub const GTK_MAX_LENGTH: usize = 32;

#[derive(Debug)]
/// A transient key security association.
///
/// Currently this is only meant for GTKSA's and PTKSA's
pub(crate) struct TransientKeySecurityAssociation<const N: usize, const IS_PAIRWISE: bool> {
    /// The cryptographic key of this TKSA (unused trailing bytes zeroed for group keys).
    pub key: [u8; N],
    /// Number of valid key bytes in `key`.
    pub key_len: usize,
    /// The ID of the key.
    pub key_id: u8,
    /// The replay counter tracks the last packet number received from the STA, with which this
    /// TKSA is established. It's updated with the PN of any received frame, where the PN is larger
    /// than the current value.
    replay_counter: AtomicU64,
    /// The TX packet number is incremented by one for every transmitted encapsulated MPDU.
    packet_number: AtomicU64,
}
impl<const N: usize, const IS_PAIRWISE: bool> TransientKeySecurityAssociation<N, IS_PAIRWISE> {
    /// Create a new TKSA with all counters initialized to zero.
    pub const fn new(key: [u8; N], key_id: u8) -> Self {
        Self {
            key,
            key_len: N,
            key_id,
            replay_counter: AtomicU64::new(0),
            packet_number: AtomicU64::new(1),
        }
    }
    /// Create a TKSA whose key occupies only the first `key_len` bytes of `key`.
    pub const fn new_with_len(key: [u8; N], key_len: usize, key_id: u8) -> Self {
        Self {
            key,
            key_len,
            key_id,
            replay_counter: AtomicU64::new(0),
            packet_number: AtomicU64::new(1),
        }
    }
    /// Get the temporal key for this TKSA.
    pub fn tk(
        &self,
        akm_suite: IEEE80211AkmType,
        cipher_suite: IEEE80211CipherSuiteSelector,
    ) -> &[u8] {
        if IS_PAIRWISE {
            partition_ptk(&self.key, akm_suite, cipher_suite).unwrap().2
        } else {
            &self.key[..self.key_len]
        }
    }
    /// Get the next TX packet number for this TKSA.
    pub fn next_packet_number(&self) -> u64 {
        self.packet_number.fetch_add(1, Ordering::Relaxed)
    }
    /// Check if the PN is valid and update the replay counter.
    ///
    /// This will only update the replay counter, if the PN is larger than the current value.
    pub fn update_and_validate_replay_counter(&self, packet_number: u64) -> bool {
        let replay_counter = self.replay_counter.load(Ordering::Relaxed);
        let valid = replay_counter <= packet_number;
        if valid {
            self.replay_counter.store(packet_number, Ordering::Relaxed);
        } else {
            debug!(
                "Packet number not greater than replay counter. {} <= {}",
                replay_counter, packet_number
            );
        }
        valid
    }
}
#[derive(Debug)]
/// All security associations used in a WPA2 network.
pub(crate) struct SecurityAssociations {
    /// The pairwise transient key.
    pub ptksa: TransientKeySecurityAssociation<PTK_LENGTH, true>,
    /// The group transient key.
    pub gtksa: TransientKeySecurityAssociation<GTK_MAX_LENGTH, false>,
    /// The Authentication and Key Management Suite.
    pub akm_suite: IEEE80211AkmType,
    /// The pairwise cipher suite.
    pub cipher_suite: IEEE80211CipherSuiteSelector,
    /// The group cipher suite (CCMP or TKIP in WPA2 transition mode).
    pub group_cipher_suite: IEEE80211CipherSuiteSelector,
}
impl SecurityAssociations {
    pub fn pairwise_temporal_key(&self) -> &[u8] {
        self.ptksa.tk(self.akm_suite, self.cipher_suite)
    }
    pub fn group_temporal_key(&self) -> &[u8] {
        self.gtksa.tk(self.akm_suite, self.cipher_suite)
    }
    /*
    pub fn kck(&self) -> &[u8] {
        partition_ptk(&self.ptksa.key, self.akm_suite, self.cipher_suite)
            .unwrap()
            .0
    }
    pub fn kek(&self) -> &[u8] {
        partition_ptk(&self.ptksa.key, self.akm_suite, self.cipher_suite)
            .unwrap()
            .1
    }
    */
}
/// State of cryptographic management.
pub(crate) struct CryptoState<'foa> {
    /// Key slot used for the GTK.
    pub gtk_key_slot: KeySlot<'foa>,
    /// Key slot used for the PTK.
    pub ptk_key_slot: KeySlot<'foa>,
    /// All security associations.
    pub security_associations: SecurityAssociations,
}
impl<'foa> CryptoState<'foa> {
    pub fn new(
        gtk_key_slot: KeySlot<'foa>,
        ptk_key_slot: KeySlot<'foa>,
        bssid: [u8; 6],
        security_associations: SecurityAssociations,
    ) -> Self {
        let mut temp = Self {
            gtk_key_slot,
            ptk_key_slot,
            security_associations,
        };
        temp.update_key_slot(false, bssid);
        temp.update_key_slot(true, bssid);
        temp
    }
    /*
    pub fn update_gtksa(&mut self, gtk: &[u8; 16], gtk_key_id: u8, bssid: [u8; 6]) {
        self.security_associations.gtksa.key.copy_from_slice(gtk);
        self.security_associations.gtksa.key_id = gtk_key_id;
        self.update_key_slot(true, bssid);
    }
    */
    fn update_key_slot(&mut self, group: bool, bssid: [u8; 6]) {
        if group {
            let key_len = self.security_associations.gtksa.key_len;
            let key_id = self.security_associations.gtksa.key_id;
            let cipher = self.security_associations.group_cipher_suite;
            let mut key = [0u8; GTK_MAX_LENGTH];
            key[..key_len].copy_from_slice(self.security_associations.group_temporal_key());
            let tk = &key[..key_len];
            debug!("GTK ({} bytes, {:?}): {}", key_len, cipher, HexWrapper(tk));
            let parameters = match (cipher, tk) {
                (IEEE80211CipherSuiteSelector::Ccmp128, tk) if tk.len() == 16 => {
                    let key: &[u8; 16] = tk.try_into().expect("CCMP GTK is 16 bytes");
                    CipherParameters::Ccmp(AesCipherParameters {
                        key: MultiLengthKey::Short(key),
                        key_type: KeyType::Group,
                        mfp_enabled: false,
                        spp_enabled: false,
                    })
                }
                (IEEE80211CipherSuiteSelector::Tkip, tk) if tk.len() == 32 => {
                    let key: &[u8; 32] = tk.try_into().expect("TKIP GTK is 32 bytes");
                    CipherParameters::Tkip(key, KeyType::Group)
                }
                _ => {
                    debug!("Unsupported group cipher/key length; GTK not installed");
                    return;
                }
            };
            self.gtk_key_slot
                .set_key(key_id, bssid, parameters)
                .unwrap();
        } else {
            let key_len = self.security_associations.ptksa.key_len;
            let key_id = self.security_associations.ptksa.key_id;
            let tk = self.security_associations.pairwise_temporal_key();
            debug!("PTK ({} bytes): {}", key_len, HexWrapper(tk));
            let key: &[u8; 16] = tk.try_into().expect("CCMP pairwise TK is 16 bytes");
            self.ptk_key_slot
                .set_key(
                    key_id,
                    bssid,
                    CipherParameters::Ccmp(AesCipherParameters {
                        key: MultiLengthKey::Short(key),
                        key_type: KeyType::Pairwise,
                        mfp_enabled: false,
                        spp_enabled: false,
                    }),
                )
                .unwrap();
        }
    }
}
