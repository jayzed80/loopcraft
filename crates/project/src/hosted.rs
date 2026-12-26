//! Plugins of other makers: instruments and effects installed on the computer as CLAP or VST3
//! files, which the desktop app loads and plays. The project keeps which plugin it is and the
//! state the plugin last gave; a build or a computer without that plugin plays silence in its place
//! and keeps the entry as it is, so that the project sounds again where the plugin is.

use serde::{Deserialize, Serialize};

/// The most bytes of a plugin's saved state a project keeps, as [`Hosted::state`] holds it.
pub const MAX_STATE: usize = 64 << 20;
/// The longest id, name or vendor of a plugin a project keeps, in bytes.
pub const MAX_NAME: usize = 512;

/// The plugin standard a file follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Clap,
    Vst3,
}

impl Format {
    pub const ALL: [Format; 2] = [Format::Clap, Format::Vst3];

    pub fn label(self) -> &'static str {
        match self {
            Format::Clap => "CLAP",
            Format::Vst3 => "VST3",
        }
    }
}

/// Which installed plugin a [`crate::Plugin`] of a hosted kind is, and what it last said its state was.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hosted {
    pub format: Format,
    /// The plugin file (a `.clap` file or a `.vst3` bundle) where it was found.
    pub path: String,
    /// The plugin's own id within that file: its CLAP id, or its VST3 class id in hex.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vendor: String,
    /// The state the plugin last saved, in base64 ([`encode`]); empty for its defaults.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub state: String,
    /// Which loaded copy plays it: unique within the project, never 0 once it is loaded
    /// ([`crate::Project::sanitise`] hands out the missing ones).
    #[serde(default)]
    pub uid: u64,
}

impl Hosted {
    /// The saved state as bytes; empty for none, or for text that is no base64.
    pub fn state_bytes(&self) -> Vec<u8> {
        decode(&self.state).unwrap_or_default()
    }

    /// Keeps `bytes` as the saved state; `false`, and nothing changed, past [`MAX_STATE`].
    pub fn set_state(&mut self, bytes: &[u8]) -> bool {
        // Base64 pads the last group: the size it has as text is what the reader holds it to.
        if bytes.len().div_ceil(3) * 4 > MAX_STATE {
            return false;
        }
        self.state = encode(bytes);
        true
    }
}

impl crate::Project {
    /// Every hosted plugin of the project: the channels' instruments, then the mixer's effects.
    pub fn hosted(&self) -> impl Iterator<Item = &Hosted> {
        let effects = self.mixer.iter().flat_map(|insert| insert.effects.iter().map(|slot| &slot.plugin));
        self.channels.iter().map(|c| &c.plugin).chain(effects).filter_map(|p| p.hosted.as_deref())
    }

    /// [`crate::Project::hosted`], to change them.
    pub fn hosted_mut(&mut self) -> impl Iterator<Item = &mut Hosted> {
        let effects = self.mixer.iter_mut().flat_map(|insert| insert.effects.iter_mut().map(|slot| &mut slot.plugin));
        self.channels.iter_mut().map(|c| &mut c.plugin).chain(effects).filter_map(|p| p.hosted.as_deref_mut())
    }

    /// Gives every hosted plugin a uid of its own, in place of a missing or shared one (a copied
    /// channel's, say). Answers how many it gave.
    pub fn give_uids(&mut self) -> usize {
        let mut next = self.hosted().map(|h| h.uid).max().unwrap_or(0);
        let (mut seen, mut given) = (std::collections::BTreeSet::new(), 0);
        for h in self.hosted_mut() {
            if h.uid == 0 || !seen.insert(h.uid) {
                next = next.saturating_add(1);
                h.uid = next;
                seen.insert(next);
                given += 1;
            }
        }
        given
    }

    /// Whether every hosted plugin has a uid of its own ([`crate::Project::give_uids`] has nothing to do).
    pub fn uids_given(&self) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        self.hosted().all(|h| h.uid != 0 && seen.insert(h.uid))
    }

    /// A uid no hosted plugin of the project has, for one that is added.
    pub fn fresh_uid(&self) -> u64 {
        self.hosted().map(|h| h.uid).max().unwrap_or(0).saturating_add(1)
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard padded Base64 without line wrapping, shared with the other Craft apps.
pub use craft_mime::transfer::base64 as encode;

/// Standard base64, padded or not; `None` for anything else.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let digits = digits.strip_suffix(b"==").or_else(|| digits.strip_suffix(b"=")).unwrap_or(&digits);
    // Keep the project format's alphabet/padding acceptance policy: the shared MIME
    // decoder intentionally skips junk, whereas project state must reject it.
    if !digits.iter().all(|b| ALPHABET.contains(b)) {
        return None;
    }
    Some(craft_mime::transfer::base64_decode(digits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_decoder_preserves_legacy_acceptance() {
        // Frozen pre-cutover unpacker: this test also covers noncanonical unused bits
        // and truncated symbols accepted by existing saved plugin state.
        fn legacy(text: &str) -> Option<Vec<u8>> {
            let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
            let digits = digits.strip_suffix(b"==").or_else(|| digits.strip_suffix(b"=")).unwrap_or(&digits);
            let mut out = Vec::with_capacity(digits.len() / 4 * 3 + 2);
            let (mut n, mut bits) = (0u32, 0u32);
            for d in digits {
                let v = ALPHABET.iter().position(|a| a == d)? as u32;
                n = n << 6 | v;
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    out.push((n >> bits & 0xff) as u8);
                }
            }
            Some(out)
        }
        for text in [
            "",
            "=",
            "==",
            "===",
            "A",
            "A=",
            "A==",
            "AB",
            "AB=",
            "AB==",
            "ABC",
            "ABC=",
            "ABC==",
            "ABCD=",
            "ABCD==",
            "A=BC",
            "AA==AA==",
            "T W E=\r\n",
            "T!E=",
            "-_",
            "é",
            "\u{a0}",
        ] {
            assert_eq!(decode(text), legacy(text), "{text:?}");
        }
        let symbols = b"AB+/= !";
        for len in 0..=5_u32 {
            for mut code in 0..symbols.len().pow(len) {
                let mut text = String::new();
                for _ in 0..len {
                    text.push(char::from(symbols[code % symbols.len()]));
                    code /= symbols.len();
                }
                assert_eq!(decode(&text), legacy(&text), "{text:?}");
            }
        }
    }

    #[test]
    fn base64_goes_there_and_back_at_every_length() {
        for len in 0..40 {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(decode(&encode(&bytes)), Some(bytes));
        }
        assert_eq!(encode(b"Man"), "TWFu");
        assert_eq!(encode(b"Ma"), "TWE=");
        assert_eq!(decode("TWE"), Some(b"Ma".to_vec()));
        assert_eq!(decode("T!E="), None);
    }

    #[test]
    fn base64_preserves_binary_padding_and_single_line_state() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(&[255]), "/w==");
        assert_eq!(encode(&[251, 255]), "+/8=");
        let bytes: Vec<u8> = (0..=255).collect();
        for len in 0..=bytes.len() {
            let encoded = encode(&bytes[..len]);
            assert!(!encoded.contains(['\r', '\n']));
            assert_eq!(decode(&encoded), Some(bytes[..len].to_vec()));
        }
        assert_eq!(decode(" T W E=\n"), Some(b"Ma".to_vec()));
        assert_eq!(decode("T!E="), None);
    }

    #[test]
    fn loading_gives_every_hosted_plugin_a_uid_of_its_own_and_keeps_the_entry() {
        use crate::{Channel, EffectSlot, Plugin, Project};
        let synth = Hosted { path: "synth.clap".into(), id: "com.example.synth".into(), name: "Synth".into(), uid: 7, ..Hosted::default() };
        let mut p = Project {
            channels: vec![
                Channel { plugin: Plugin::of_hosted(synth.clone(), true), ..Channel::default() },
                Channel { id: 1, plugin: Plugin::of_hosted(synth, true), ..Channel::default() },
            ],
            ..Project::default()
        };
        p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(Hosted { uid: 0, ..Hosted::default() }, false), ..EffectSlot::default() });
        let text = serde_json::to_string(&p).unwrap();
        let mut back: Project = serde_json::from_str(&text).unwrap();
        assert!(!back.sanitise().is_empty());
        let uids: Vec<u64> = back.hosted().map(|h| h.uid).collect();
        assert_eq!(uids, vec![7, 8, 9]);
        assert_eq!(back.channels[0].plugin.name(), "Synth");
        assert_eq!(back.fresh_uid(), 10);
        assert!(back.sanitise().is_empty(), "a sanitised project needs nothing more");
    }

    #[test]
    fn a_state_past_the_cap_is_refused() {
        let mut h = Hosted::default();
        assert!(h.set_state(&[1, 2, 3]));
        assert_eq!(h.state_bytes(), vec![1, 2, 3]);
        // The first size whose text, padded, is past the cap, and one far past it.
        let most = MAX_STATE / 4 * 3;
        for len in [most + 1, most + 2, MAX_STATE] {
            assert!(!h.set_state(&vec![0; len]), "{len} bytes");
            assert_eq!(h.state_bytes(), vec![1, 2, 3]);
        }
        assert!(h.set_state(&vec![0; most]));
        assert_eq!(h.state.len(), MAX_STATE);
    }
}
