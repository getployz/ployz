//! Access to the local volume plugin's storage admission boundary.

use std::path::PathBuf;

use ployz_core::{RpcError, StorageCapacityError};
use serde::{Serialize, de::DeserializeOwned};

/// The socket-activated volume plugin, reached over its Docker plugin socket.
#[derive(Clone, Debug)]
pub struct Plugin {
    socket: PathBuf,
}

impl Default for Plugin {
    fn default() -> Self {
        Self::at(crate::VOLUME_PLUGIN_SOCKET.into())
    }
}

impl Plugin {
    #[must_use]
    pub fn at(socket: PathBuf) -> Self {
        Self { socket }
    }

    /// Ask the plugin for a bounded storage operation.
    ///
    /// # Errors
    ///
    /// Returns [`RpcError`] when the plugin cannot be reached or rejects the request.
    pub async fn call<T: DeserializeOwned>(
        &self,
        route: &str,
        request: &impl Serialize,
    ) -> Result<T, RpcError> {
        async {
            ployz_core::http_client_builder()
                .unix_socket(self.socket.clone())
                .timeout(ployz_core::VOLUME_PLUGIN_CALL_TIMEOUT)
                .build()?
                .post(format!("http://localhost/{route}"))
                .json(request)
                .send()
                .await?
                .error_for_status()?
                .json::<Result<T, RpcError>>()
                .await
        }
        .await
        .map_err(|error: reqwest::Error| {
            StorageCapacityError::StorageCapacityUnknown {
                message: ployz_core::error_chain::inline(&error),
            }
            .into_rpc_error()
        })?
    }

    /// Docker's own `VolumeDriver.Remove` of `name`, for a root Docker never registered and
    /// so can't remove itself: the plugin moves it to the Trash as any delete does.
    ///
    /// # Errors
    ///
    /// Returns [`RpcError`] when the plugin cannot be reached or refuses the remove.
    pub async fn remove(&self, name: &ployz_core::DockerVolumeName) -> Result<(), RpcError> {
        #[derive(serde::Deserialize)]
        struct Removed {
            #[serde(rename = "Err", default)]
            error: String,
        }
        let removed = async {
            ployz_core::http_client_builder()
                .unix_socket(self.socket.clone())
                .timeout(ployz_core::VOLUME_PLUGIN_CALL_TIMEOUT)
                .build()?
                .post("http://localhost/VolumeDriver.Remove")
                .json(&serde_json::json!({ "Name": name.as_str() }))
                .send()
                .await?
                .error_for_status()?
                .json::<Removed>()
                .await
        }
        .await
        .map_err(|error: reqwest::Error| {
            StorageCapacityError::StorageCapacityUnknown {
                message: ployz_core::error_chain::inline(&error),
            }
            .into_rpc_error()
        })?;
        if removed.error.is_empty() {
            Ok(())
        } else {
            Err(RpcError::conflict(removed.error))
        }
    }

    /// Stream a request body to the plugin and decode its JSON response.
    ///
    /// # Errors
    ///
    /// Returns [`RpcError`] when encoding, transport, or the plugin itself fails.
    pub async fn stream<T: DeserializeOwned>(
        &self,
        route: &str,
        (header, request): (&str, &impl Serialize),
        body: reqwest::Body,
    ) -> Result<T, RpcError> {
        let request = serde_json::to_string(request)
            .map_err(|error| RpcError::internal(format!("the request doesn't encode: {error}")))?;
        async {
            ployz_core::http_client_builder()
                .unix_socket(self.socket.clone())
                .build()?
                .post(format!("http://localhost/{route}"))
                .header(header, request)
                .body(body)
                .send()
                .await?
                .error_for_status()?
                .json::<Result<T, RpcError>>()
                .await
        }
        .await
        .map_err(|error: reqwest::Error| {
            RpcError::internal(format!(
                "the volume plugin's {route} broke: {}",
                ployz_core::error_chain::inline(&error)
            ))
        })?
    }
}
