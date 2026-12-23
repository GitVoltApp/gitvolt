//! A git object id: SHA-1 (20 bytes) or SHA-256 (32), as the repository's `extensions.objectFormat`.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;
use std::hash::{Hash, Hasher};

/// Ids of the two kinds are never equal. 33 bytes, as gix's: a walk of 20,000 commits holds 0.6 MB more
/// than with 20-byte ids, and takes the same time within the noise.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Oid {
    Sha1([u8; 20]),
    Sha256([u8; 32]),
}

impl Oid {
    /// SHA-1's all zeros: git's "no object".
    pub const NULL: Oid = Oid::Sha1([0; 20]);

    /// 40 or 64 hex digits, either case; `None` for anything else.
    pub fn from_hex(s: &str) -> Option<Oid> {
        fn bytes<const N: usize>(hex: &[u8]) -> Option<[u8; N]> {
            let mut out = [0u8; N];
            for (i, byte) in out.iter_mut().enumerate() {
                let hi = (hex[2 * i] as char).to_digit(16)?;
                let lo = (hex[2 * i + 1] as char).to_digit(16)?;
                *byte = (hi * 16 + lo) as u8;
            }
            Some(out)
        }
        match s.len() {
            40 => bytes(s.as_bytes()).map(Oid::Sha1),
            64 => bytes(s.as_bytes()).map(Oid::Sha256),
            _ => None,
        }
    }

    /// From a 20- or 32-byte slice, as gix's `ObjectId::from_bytes_or_panic`.
    pub fn from_bytes_or_panic(b: &[u8]) -> Oid {
        match b.len() {
            32 => Oid::Sha256(b.try_into().expect("32 bytes")),
            _ => Oid::Sha1(b.try_into().expect("an object id is 20 or 32 bytes")),
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Oid::Sha1(b) => b,
            Oid::Sha256(b) => b,
        }
    }

    pub fn is_null(&self) -> bool {
        self.as_bytes().iter().all(|b| *b == 0)
    }
}

/// The bytes alone: a repository's ids are all of one kind.
impl Hash for Oid {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write(self.as_bytes());
    }
}

impl fmt::Display for Oid {
    /// 40 or 64 lowercase hex digits, in one write: a graph payload spells a few thousand ids (each
    /// row's and its parents').
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let bytes = self.as_bytes();
        let mut hex = [0u8; 64];
        for (i, b) in bytes.iter().enumerate() {
            hex[2 * i] = DIGITS[usize::from(b >> 4)];
            hex[2 * i + 1] = DIGITS[usize::from(b & 0xf)];
        }
        f.write_str(std::str::from_utf8(&hex[..2 * bytes.len()]).expect("hex digits are ASCII"))
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Serialize for Oid {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Oid {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Oid::from_hex(&s).ok_or_else(|| de::Error::custom(format!("not a 40- or 64-hex object id: {s:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "0123456789abcdef0123456789abcdef01234567";
    const HEX256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn hex_round_trips_lowercase() {
        for hex in [HEX, HEX256] {
            let id = Oid::from_hex(hex).unwrap();
            assert_eq!(id.to_string(), hex);
            assert_eq!(id.as_bytes().len() * 2, hex.len());
            assert_eq!(Oid::from_bytes_or_panic(id.as_bytes()), id);
            assert_eq!(Oid::from_hex(&hex.to_uppercase()), Some(id), "either case reads");
            assert_eq!(format!("{id:?}"), hex);
        }
    }

    #[test]
    fn rejects_anything_but_40_or_64_hex_digits() {
        for len in [0, 7, 39, 41, 63] {
            assert_eq!(Oid::from_hex(&HEX256[..len]), None, "{len}");
        }
        assert_eq!(Oid::from_hex(&format!("{HEX256}0")), None);
        assert_eq!(Oid::from_hex(&HEX.replace('a', "g")), None);
        assert_eq!(Oid::from_hex(&HEX256.replace('a', "g")), None);
    }

    #[test]
    fn null_order_and_kinds() {
        assert!(Oid::NULL.is_null() && Oid::Sha256([0; 32]).is_null());
        assert!(Oid::Sha1([1; 20]) < Oid::Sha1([2; 20]), "ordered by bytes, as gix's ObjectId");
        // The same leading bytes, padded or cut: another id.
        assert_ne!(Oid::NULL, Oid::Sha256([0; 32]));
        assert_ne!(Oid::from_hex(HEX), Oid::from_hex(&format!("{HEX}{}", "0".repeat(24))));
        assert_ne!(Oid::from_hex(HEX), Oid::from_hex(HEX256));
    }

    #[test]
    fn serde_is_a_hex_string() {
        for hex in [HEX, HEX256] {
            let id = Oid::from_hex(hex).unwrap();
            assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{hex}\""));
            assert_eq!(serde_json::from_str::<Oid>(&format!("\"{hex}\"")).unwrap(), id);
        }
        assert!(serde_json::from_str::<Oid>("\"nope\"").is_err());
    }
}
