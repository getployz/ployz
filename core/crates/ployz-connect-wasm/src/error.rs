//! Failures as JavaScript `Error`s carrying the Machine RPC error vocabulary.

use iroh::endpoint::{Connection, ConnectionError};
use ployz_core::{
    CLIENT_CLEARED_CLOSE, CLIENT_REFUSED_CLOSE, REVOKED_CLOSE, RpcError, RpcErrorCode,
    status_causes, status_details,
};
use serde_json::{Value, json};
use wasm_bindgen::JsValue;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Failure {
    #[error("The Management Capability is malformed.")]
    Capability(#[source] ployz_core::ValueError),
    #[error("The relay URL is invalid.")]
    RelayUrl(#[source] Box<dyn std::error::Error>),
    #[error("The request is not a Machine RPC request.")]
    Request(#[source] Box<dyn std::error::Error>),
    #[error("No Machine RPC is named `{0}`.")]
    UnknownCommand(String),
    #[error("The command `{0}` answers once; call it with `call`.")]
    AnsweredOnce(String),
    #[error("The command `{0}` streams; open it with `stream`.")]
    Streams(String),
    #[error("Couldn't reach the Machine through the relay.")]
    Unreachable(#[source] Box<dyn std::error::Error>),
    #[error("The Machine refused this Management Capability.")]
    Refused,
    #[error("The Machine revoked this Management Capability.")]
    Revoked,
    #[error("The Machine confirmed this Management Client was cleared.")]
    Cleared,
    #[error("The Machine's answer is unreadable.")]
    Answer(#[source] ployz_core::CodecError),
    #[error("The Machine's log frame is unreadable.")]
    Log(#[source] ployz_core::StreamProtocolError),
    #[error("{}", .0.message)]
    Remote(RpcError),
}

impl Failure {
    /// The Machine's reason for closing `connection`, when it closed it on this key, in
    /// place of whatever the call saw: a refusal reads only as a lost connection.
    pub(crate) fn on(connection: &Connection, error: Self) -> Self {
        match connection.close_reason() {
            Some(ConnectionError::ApplicationClosed(close)) => {
                match u32::try_from(close.error_code.into_inner()) {
                    Ok(CLIENT_REFUSED_CLOSE) => Self::Refused,
                    Ok(REVOKED_CLOSE) => Self::Revoked,
                    Ok(CLIENT_CLEARED_CLOSE) => Self::Cleared,
                    _ => error,
                }
            }
            _ => error,
        }
    }

    pub(crate) fn unreachable(error: impl std::error::Error + 'static) -> Self {
        Self::Unreachable(Box::new(error))
    }

    fn rpc_error(&self) -> RpcError {
        let (code, details) = match self {
            Self::Remote(error) => return error.clone(),
            Self::Capability(_)
            | Self::RelayUrl(_)
            | Self::Request(_)
            | Self::UnknownCommand(_)
            | Self::AnsweredOnce(_)
            | Self::Streams(_) => (RpcErrorCode::InvalidArgument, Value::Null),
            Self::Unreachable(_) => (RpcErrorCode::Unavailable, Value::Null),
            Self::Refused => (
                RpcErrorCode::Unauthenticated,
                json!({ "management_client": "refused" }),
            ),
            Self::Revoked => (
                RpcErrorCode::Unauthenticated,
                json!({ "management_client": "revoked" }),
            ),
            Self::Cleared => (
                RpcErrorCode::Unauthenticated,
                json!({ "management_client": "cleared" }),
            ),
            Self::Answer(_) | Self::Log(_) => (RpcErrorCode::Internal, Value::Null),
        };
        RpcError::caused(code, self).with_details(details)
    }
}

impl From<tonic::Status> for Failure {
    fn from(status: tonic::Status) -> Self {
        // tonic attaches a source only when the connection or stream itself failed.
        if std::error::Error::source(&status).is_some() {
            return Self::unreachable(status);
        }
        let code = match status.code() {
            tonic::Code::InvalidArgument => RpcErrorCode::InvalidArgument,
            tonic::Code::NotFound => RpcErrorCode::NotFound,
            tonic::Code::AlreadyExists | tonic::Code::Aborted => RpcErrorCode::Conflict,
            tonic::Code::Unavailable | tonic::Code::DeadlineExceeded => RpcErrorCode::Unavailable,
            tonic::Code::Unimplemented => RpcErrorCode::Unsupported,
            tonic::Code::Unauthenticated => RpcErrorCode::Unauthenticated,
            tonic::Code::PermissionDenied => RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
            tonic::Code::Ok
            | tonic::Code::Cancelled
            | tonic::Code::Unknown
            | tonic::Code::ResourceExhausted
            | tonic::Code::FailedPrecondition
            | tonic::Code::OutOfRange
            | tonic::Code::Internal
            | tonic::Code::DataLoss => RpcErrorCode::Internal,
        };
        Self::Remote(
            RpcError::new(code, status.message())
                .with_details(status_details(status.details()).unwrap_or(Value::Null))
                .with_causes(status_causes(status.details()).unwrap_or_default()),
        )
    }
}

impl From<Failure> for JsValue {
    fn from(failure: Failure) -> Self {
        let error = failure.rpc_error();
        let js = js_sys::Error::new(&error.message);
        js.set_name("RpcError");
        let set = |key: &str, value: JsValue| {
            let _set = js_sys::Reflect::set(&js, &key.into(), &value);
        };
        set("code", error.code.as_str().into());
        set("details", crate::to_js(&error.details));
        set("cause", crate::to_js(&json!(error.cause)));
        js.into()
    }
}
