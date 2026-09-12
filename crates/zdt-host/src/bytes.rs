//! Bytes on the wire.
//!
//! JSON has no byte string. A file's bytes written as a JSON array cost four characters a byte,
//! so a human-readable format carries them as base64 and a binary one carries them as they are.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A byte string that encodes compactly in every format.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    /// The bytes themselves.
    #[must_use]
    pub fn into_inner(self) -> Vec<u8> {
        self.0
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl std::ops::Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use base64::Engine as _;
        if serializer.is_human_readable() {
            serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
        } else {
            serializer.serialize_bytes(&self.0)
        }
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use base64::Engine as _;
        if deserializer.is_human_readable() {
            let text = String::deserialize(deserializer)?;
            base64::engine::general_purpose::STANDARD
                .decode(text)
                .map(Self)
                .map_err(serde::de::Error::custom)
        } else {
            serde_bytes_owned(deserializer).map(Self)
        }
    }
}

/// A byte sequence from a binary format, without a dependency for one visitor.
fn serde_bytes_owned<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    struct Visitor;

    impl serde::de::Visitor<'_> for Visitor {
        type Value = Vec<u8>;

        fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("bytes")
        }

        fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<Vec<u8>, E> {
            Ok(bytes.to_vec())
        }

        fn visit_byte_buf<E: serde::de::Error>(self, bytes: Vec<u8>) -> Result<Vec<u8>, E> {
            Ok(bytes)
        }
    }

    deserializer.deserialize_byte_buf(Visitor)
}

#[cfg(test)]
mod tests {
    use super::Bytes;

    #[test]
    fn json_carries_bytes_as_base64() {
        let bytes = Bytes(vec![0, 255, 10, 13]);
        let text = serde_json::to_string(&bytes).expect("it encodes");
        assert_eq!(text, "\"AP8KDQ==\"");
        let back: Bytes = serde_json::from_str(&text).expect("it decodes");
        assert_eq!(back, bytes);
    }
}
