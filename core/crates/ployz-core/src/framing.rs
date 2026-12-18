use thiserror::Error;

pub const GRPC_FRAME_HEADER_LEN: usize = 5;

#[must_use]
pub fn encode_grpc_frame(payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len()).expect("gRPC message exceeds the 4 GiB frame limit");
    let mut frame = Vec::with_capacity(GRPC_FRAME_HEADER_LEN + payload.len());
    frame.push(0);
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}

pub fn grpc_frame_length(bytes: &[u8]) -> Result<usize, FramingError> {
    if bytes.len() < GRPC_FRAME_HEADER_LEN {
        return Err(FramingError::TruncatedHeader);
    }
    let compression = *bytes.first().expect("the gRPC header length was checked");
    if compression > 1 {
        return Err(FramingError::InvalidCompressionFlag(compression));
    }
    let declared = u32::from_be_bytes(
        bytes
            .get(1..GRPC_FRAME_HEADER_LEN)
            .expect("the gRPC header length was checked")
            .try_into()
            .expect("the gRPC message length is four bytes"),
    ) as usize;
    let available = bytes.len() - GRPC_FRAME_HEADER_LEN;
    if available < declared {
        return Err(FramingError::TruncatedMessage {
            declared,
            available,
        });
    }
    Ok(GRPC_FRAME_HEADER_LEN + declared)
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FramingError {
    #[error("truncated gRPC frame header")]
    TruncatedHeader,
    #[error("invalid gRPC compression flag {0}")]
    InvalidCompressionFlag(u8),
    #[error("gRPC frame declares {declared} bytes but only {available} remain")]
    TruncatedMessage { declared: usize, available: usize },
}
