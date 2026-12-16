use std::io::{self, Read, Write};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{Diagnostic, SchemaLimits, payload};

use super::{NativeHelperFrame, NativeHostFrame, NativeMessage};

pub const MAX_NATIVE_FRAME_BYTES: u32 = SchemaLimits::MAXIMUM.max_payload_bytes;

#[derive(Debug, thiserror::Error)]
pub enum NativeFrameError {
    #[error("native helper frame length is outside 1 through {limit} bytes")]
    Length { limit: u32 },
    #[error("native helper frame I/O failed")]
    Io(#[from] io::Error),
    #[error("native helper frame is not valid bounded UTF-8 JSON")]
    Json(#[from] serde_json::Error),
    #[error("native helper payload exceeds the protocol limits")]
    Payload(Box<Diagnostic>),
}

/// Length-prefixed control frames over a blocking stream on the transport worker.
/// Clean EOF is reported only at a frame boundary. Any frame error ends the stream.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeFraming {
    // None selects the hard maximum before negotiation.
    limit: Option<u32>,
}

impl NativeFraming {
    /// Constrains the codec to the frame size negotiated by the two peers.
    pub fn new(max_frame_bytes: u32) -> Result<Self, NativeFrameError> {
        if !(1..=MAX_NATIVE_FRAME_BYTES).contains(&max_frame_bytes) {
            return Err(NativeFrameError::Length {
                limit: MAX_NATIVE_FRAME_BYTES,
            });
        }
        Ok(Self {
            limit: Some(max_frame_bytes),
        })
    }

    pub fn read_helper(&self, input: &mut impl Read) -> Result<Option<NativeHelperFrame>, NativeFrameError> {
        Ok(self.read(input)?.map(|(frame, _)| frame))
    }

    pub fn read_host(&self, input: &mut impl Read) -> Result<Option<NativeHostFrame>, NativeFrameError> {
        Ok(self.read(input)?.map(|(frame, _)| frame))
    }

    pub fn write_helper(&self, output: &mut impl Write, frame: &NativeHelperFrame) -> Result<(), NativeFrameError> {
        let payload = match frame {
            NativeHelperFrame::Message { message } => message.payload(),
            NativeHelperFrame::Hello { .. } => None,
        };
        self.write(output, frame, payload)
    }

    pub fn write_host(&self, output: &mut impl Write, frame: &NativeHostFrame) -> Result<(), NativeFrameError> {
        let payload = match frame {
            NativeHostFrame::Message { message } => message.payload(),
            NativeHostFrame::Accept { .. } => None,
        };
        self.write(output, frame, payload)
    }

    pub(super) fn encode_message(&self, message: &NativeMessage) -> Result<Vec<u8>, NativeFrameError> {
        #[derive(Serialize)]
        struct MessageFrame<'a> {
            kind: &'static str,
            message: &'a NativeMessage,
        }
        let mut encoded = Vec::new();
        self.write(
            &mut encoded,
            &MessageFrame {
                kind: "message",
                message,
            },
            message.payload(),
        )?;
        Ok(encoded)
    }

    fn limits(&self) -> SchemaLimits {
        SchemaLimits {
            max_payload_bytes: self.limit.unwrap_or(MAX_NATIVE_FRAME_BYTES),
            ..SchemaLimits::MAXIMUM
        }
    }

    pub(super) fn read<T: DeserializeOwned>(
        &self,
        input: &mut impl Read,
    ) -> Result<Option<(T, u32)>, NativeFrameError> {
        let mut length = [0; 4];
        loop {
            match input.read(&mut length[..1]) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
        input.read_exact(&mut length[1..])?;
        let length = u32::from_le_bytes(length);
        let limit = self.limits().max_payload_bytes;
        if !(1..=limit).contains(&length) {
            return Err(NativeFrameError::Length { limit });
        }
        let mut bytes = vec![0; length as usize];
        input.read_exact(&mut bytes)?;
        Ok(Some((serde_json::from_value(self.decode(&bytes)?)?, length)))
    }

    fn write(
        &self,
        output: &mut impl Write,
        frame: &impl Serialize,
        payload: Option<&Value>,
    ) -> Result<(), NativeFrameError> {
        let limits = self.limits();
        if let Some(value) = payload {
            // Check nested data before passing it to recursive JSON serialization.
            payload::check_value(value, limits).map_err(NativeFrameError::Payload)?;
        }
        let mut buffer = CappedBuffer {
            bytes: Vec::new(),
            limit: limits.max_payload_bytes as usize,
            full: false,
        };
        if let Err(error) = serde_json::to_writer(&mut buffer, frame) {
            return Err(if buffer.full {
                NativeFrameError::Length {
                    limit: limits.max_payload_bytes,
                }
            } else {
                error.into()
            });
        }
        self.decode(&buffer.bytes)?;
        output.write_all(&(buffer.bytes.len() as u32).to_le_bytes())?;
        output.write_all(&buffer.bytes)?;
        Ok(())
    }

    fn decode(&self, bytes: &[u8]) -> serde_json::Result<Value> {
        let limits = self.limits();
        payload::decode_bounded_json(bytes, limits.max_value_depth, limits.max_values as usize)
    }
}

struct CappedBuffer {
    bytes: Vec<u8>,
    limit: usize,
    full: bool,
}

impl Write for CappedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.limit - self.bytes.len() {
            self.full = true;
            return Err(io::Error::other("native frame exceeds its byte limit"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
