//! Access to the local volume plugin's storage admission boundary.

use std::{path::PathBuf, sync::Arc};

use ployz_core::{RpcError, StorageCapacityError};
use serde::{Serialize, de::DeserializeOwned};

/// The socket-activated volume plugin, reached over its Docker plugin socket.
#[derive(Clone, Debug)]
pub struct Plugin {
    /// One connection pool for every call, built once; a client that failed to build
    /// fails each call with why.
    client: Result<reqwest::Client, Arc<reqwest::Error>>,
}

impl Default for Plugin {
    fn default() -> Self {
        Self::at(crate::VOLUME_PLUGIN_SOCKET.into())
    }
}

impl Plugin {
    #[must_use]
    pub fn at(socket: PathBuf) -> Self {
        let client = ployz_core::http_client_builder()
            .unix_socket(socket)
            .build()
            .map_err(Arc::new);
        Self { client }
    }

    fn client(&self) -> Result<&reqwest::Client, RpcError> {
        self.client.as_ref().map_err(|error| {
            StorageCapacityError::StorageCapacityUnknown {
                message: ployz_core::error_chain::inline(error.as_ref()),
            }
            .into_rpc_error()
        })
    }

    /// Every Volume the plugin's Docker Get would show, read in one call.
    ///
    /// # Errors
    ///
    /// Returns [`RpcError`] when the plugin cannot be reached, doesn't serve the route, or
    /// can't read its Volumes.
    pub async fn volumes(&self) -> Result<Vec<crate::volume_copy::PluginVolume>, RpcError> {
        self.call(crate::volume_copy::VOLUME_STATUSES_ROUTE, &())
            .await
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
        let client = self.client()?;
        async {
            client
                .post(format!("http://localhost/{route}"))
                .timeout(ployz_core::VOLUME_PLUGIN_CALL_TIMEOUT)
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
        let client = self.client()?;
        let removed = async {
            client
                .post("http://localhost/VolumeDriver.Remove")
                .timeout(ployz_core::VOLUME_PLUGIN_CALL_TIMEOUT)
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
        let client = self.client()?;
        async {
            client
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
