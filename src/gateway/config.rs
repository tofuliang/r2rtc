use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

use crate::webrtc::{CamAppIngressConfig, CamAppIngressConfigError};

const DEFAULT_CONFIG_PATH: &str = "/etc/r2rtc/config.toml";
const DEFAULT_LISTEN: &str = "0.0.0.0:1984";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    cam_app_socket: Option<PathBuf>,
    #[serde(default)]
    cam_app_station_id: Option<u16>,
    #[serde(default)]
    cam_app_topic: Option<u32>,
    #[serde(default = "default_listen")]
    listen: String,
}

/// Typed process configuration for the fixed CamApp-backed gateway.
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    ingress: CamAppIngressConfig,
    listen: SocketAddr,
}

impl GatewayConfig {
    /// Creates a gateway backed by `cam_app`'s local read-only publisher.
    pub fn new(ingress: CamAppIngressConfig, listen: &str) -> Result<Self, GatewayConfigError> {
        Ok(Self {
            ingress,
            listen: listen.parse().map_err(GatewayConfigError::ListenAddress)?,
        })
    }

    /// Reads the fixed default configuration path.
    pub async fn load_default() -> Result<Self, GatewayConfigError> {
        Self::load(Path::new(DEFAULT_CONFIG_PATH)).await
    }

    /// Reads an explicitly selected absolute configuration path.
    pub async fn load_absolute(path: &Path) -> Result<Self, GatewayConfigError> {
        if !path.is_absolute() {
            return Err(GatewayConfigError::AbsolutePathRequired);
        }
        Self::load(path).await
    }

    async fn load(path: &Path) -> Result<Self, GatewayConfigError> {
        let contents = tokio::fs::read_to_string(path)
            .await
            .map_err(GatewayConfigError::Read)?;
        let raw: RawConfig =
            toml::from_str(&contents).map_err(|_error| GatewayConfigError::Toml)?;
        let defaults = CamAppIngressConfig::default();
        let ingress = CamAppIngressConfig::new(
            raw.cam_app_socket
                .unwrap_or_else(|| defaults.socket().to_path_buf()),
            raw.cam_app_station_id
                .unwrap_or_else(|| defaults.station_id()),
            raw.cam_app_topic.unwrap_or_else(|| defaults.topic()),
        )?;
        Self::new(ingress, &raw.listen)
    }

    pub(super) const fn ingress(&self) -> &CamAppIngressConfig {
        &self.ingress
    }

    pub(super) const fn listen(&self) -> SocketAddr {
        self.listen
    }
}

/// Invalid or unreadable gateway configuration.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GatewayConfigError {
    /// The configuration file could not be read.
    #[error("gateway configuration could not be read")]
    Read(#[source] std::io::Error),
    /// The TOML document did not match the fixed schema.
    #[error("gateway configuration TOML is invalid")]
    Toml,
    /// An explicit configuration path was not absolute.
    #[error("gateway configuration path must be absolute")]
    AbsolutePathRequired,
    /// The `cam_app` subscription settings are invalid.
    #[error(transparent)]
    CamApp(#[from] CamAppIngressConfigError),
    /// The listener was not a concrete socket address.
    #[error("gateway listen address is invalid")]
    ListenAddress(#[source] std::net::AddrParseError),
}

fn default_listen() -> String {
    DEFAULT_LISTEN.to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::SystemTime;

    use super::{DEFAULT_CONFIG_PATH, GatewayConfig, GatewayConfigError};

    #[test]
    fn default_config_path_remains_fixed() {
        assert_eq!(DEFAULT_CONFIG_PATH, "/etc/r2rtc/config.toml");
    }

    #[tokio::test]
    async fn omitted_fields_use_cam_app_defaults() -> Result<(), Box<dyn std::error::Error>> {
        let path = temp_config_path("defaults")?;
        tokio::fs::write(&path, "listen = \"127.0.0.1:0\"\n").await?;

        let config = GatewayConfig::load_absolute(&path).await?;

        assert_eq!(config.listen().to_string(), "127.0.0.1:0");
        assert_eq!(
            config.ingress().socket(),
            Path::new("/tmp/delivery_socket100")
        );
        assert_eq!(config.ingress().station_id(), 60_000);
        assert_eq!(config.ingress().topic(), 10_000);
        tokio::fs::remove_file(path).await?;
        Ok(())
    }

    #[tokio::test]
    async fn explicit_fields_override_cam_app_defaults() -> Result<(), Box<dyn std::error::Error>> {
        let path = temp_config_path("custom")?;
        tokio::fs::write(
            &path,
            concat!(
                "cam_app_socket = \"/tmp/custom-delivery\"\n",
                "cam_app_station_id = 61000\n",
                "cam_app_topic = 10001\n",
            ),
        )
        .await?;

        let config = GatewayConfig::load_absolute(&path).await?;

        assert_eq!(config.ingress().socket(), Path::new("/tmp/custom-delivery"));
        assert_eq!(config.ingress().station_id(), 61_000);
        assert_eq!(config.ingress().topic(), 10_001);
        tokio::fs::remove_file(path).await?;
        Ok(())
    }

    #[tokio::test]
    async fn legacy_ingress_fields_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let path = temp_config_path("legacy")?;
        tokio::fs::write(
            &path,
            "ingress = \"legacy\"\nsource_endpoint = \"http://127.0.0.1\"\n",
        )
        .await?;

        let result = GatewayConfig::load_absolute(&path).await;

        assert!(matches!(result, Err(GatewayConfigError::Toml)));
        tokio::fs::remove_file(path).await?;
        Ok(())
    }

    #[tokio::test]
    async fn relative_path_is_rejected_before_file_io() {
        let result = GatewayConfig::load_absolute(Path::new("missing-config.toml")).await;
        assert!(matches!(
            result,
            Err(GatewayConfigError::AbsolutePathRequired)
        ));
    }

    fn temp_config_path(label: &str) -> Result<PathBuf, std::time::SystemTimeError> {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos();
        Ok(std::env::temp_dir().join(format!(
            "r2rtc-cam-app-{label}-{}-{nonce}.toml",
            std::process::id()
        )))
    }

    use std::path::PathBuf;
}
