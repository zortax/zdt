//! One frame on the wire.
//!
//! A four-byte little-endian length, a four-byte channel, then the payload. Channel zero carries
//! control messages as JSON; every other channel carries bytes that mean whatever the channel was
//! opened for. JSON on the control channel, because the two wires this crate sits beside speak it
//! and because a peer one release ahead can be read as a value and skipped where it is not
//! understood.

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::HostError;

/// The control channel.
pub const CONTROL: u32 = 0;

/// The largest control frame either end will read.
pub const CONTROL_LIMIT: u32 = 16 * 1024 * 1024;

/// The largest data frame. Small, so a flood on one channel interleaves with the others.
pub const DATA_LIMIT: usize = 64 * 1024;

/// One frame.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Frame {
    pub channel: u32,
    pub payload: Vec<u8>,
}

impl Frame {
    /// A control frame carrying `value`.
    pub fn control<T: Serialize>(value: &T) -> Result<Self, HostError> {
        Ok(Self {
            channel: CONTROL,
            payload: encode(value)?,
        })
    }

    /// A data frame on `channel`.
    #[must_use]
    pub fn data(channel: u32, payload: Vec<u8>) -> Self {
        Self { channel, payload }
    }
}

/// `value` as JSON bytes.
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, HostError> {
    serde_json::to_vec(value).map_err(|error| HostError::Refused(error.to_string()))
}

/// A value from JSON bytes.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, HostError> {
    serde_json::from_slice(bytes).map_err(|error| HostError::Refused(error.to_string()))
}

/// Writes one frame.
pub async fn write(out: &mut (impl AsyncWrite + Unpin), frame: &Frame) -> std::io::Result<()> {
    let length = u32::try_from(frame.payload.len())
        .map_err(|_| std::io::Error::other("a frame too large to write"))?;
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&length.to_le_bytes());
    header[4..].copy_from_slice(&frame.channel.to_le_bytes());
    out.write_all(&header).await?;
    out.write_all(&frame.payload).await?;
    out.flush().await
}

/// Reads one frame. `None` when the stream has ended cleanly between frames.
pub async fn read(input: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Option<Frame>> {
    let mut header = [0u8; 8];
    match input.read_exact(&mut header).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let channel = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if length > CONTROL_LIMIT {
        return Err(std::io::Error::other(format!(
            "a frame of {length} bytes is too large"
        )));
    }
    let mut payload = vec![0u8; length as usize];
    input.read_exact(&mut payload).await?;
    Ok(Some(Frame { channel, payload }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn two_frames_in_one_stream_stay_apart() {
        let mut bytes = Vec::new();
        write(&mut bytes, &Frame::data(3, b"one".to_vec()))
            .await
            .expect("written");
        write(&mut bytes, &Frame::data(4, b"two".to_vec()))
            .await
            .expect("written");
        let mut input = bytes.as_slice();
        let first = read(&mut input).await.expect("read").expect("a frame");
        let second = read(&mut input).await.expect("read").expect("a frame");
        assert_eq!(first, Frame::data(3, b"one".to_vec()));
        assert_eq!(second, Frame::data(4, b"two".to_vec()));
        assert!(read(&mut input).await.expect("read").is_none());
    }
}
