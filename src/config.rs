use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use axum::http::{Uri, uri::Authority};
use serde::Deserialize;

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub name: String,
    pub bind: SocketAddr,
    pub allow_remote: bool,
    pub allowed_hosts: Vec<String>,
    pub allowed_origins: Vec<String>,
    pub page_limit: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: "Bifröst".into(),
            bind: ([127, 0, 0, 1], 8842).into(),
            allow_remote: false,
            allowed_hosts: Vec::new(),
            allowed_origins: Vec::new(),
            page_limit: 50,
        }
    }
}

impl Config {
    pub fn load(data: &Path) -> Result<Self> {
        match std::fs::read_to_string(data.join("config.toml")) {
            Ok(contents) => toml::from_str(&contents).context("invalid config.toml"),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).context("reading config.toml"),
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.bind.ip().is_loopback() || self.allow_remote,
            "non-loopback bind requires allow_remote = true"
        );
        ensure!(
            self.bind.ip().is_loopback() || !self.allowed_hosts.is_empty(),
            "non-loopback bind requires allowed_hosts"
        );
        ensure!(
            (1..=100).contains(&self.page_limit),
            "page_limit must be between 1 and 100"
        );
        ensure!(
            !self.name.trim().is_empty() && self.name.chars().count() <= 80,
            "invalid instance name"
        );
        ensure!(
            self.allowed_hosts
                .iter()
                .all(|host| host.parse::<Authority>().is_ok_and(|authority| {
                    !authority.host().is_empty() && !host.contains(['@', '*'])
                })),
            "allowed_hosts must contain literal HTTP authorities"
        );
        ensure!(
            self.allowed_origins.iter().all(|origin| {
                origin.parse::<Uri>().is_ok_and(|uri| {
                    matches!(uri.scheme_str(), Some("http" | "https"))
                        && uri
                            .authority()
                            .is_some_and(|authority| !authority.as_str().contains(['@', '*']))
                        && origin
                            .split_once("://")
                            .is_some_and(|(_, suffix)| !suffix.contains(['/', '?', '#']))
                })
            }),
            "allowed_origins must contain literal HTTP(S) origins"
        );
        Ok(())
    }

    pub fn hosts(&self, bound: SocketAddr) -> Vec<String> {
        let mut hosts = self.allowed_hosts.clone();
        if bound.ip().is_loopback() {
            hosts.extend(
                ["localhost", "127.0.0.1", "[::1]"].map(|host| format!("{host}:{}", bound.port())),
            );
            if matches!(bound.port(), 80 | 443) {
                hosts.extend(["localhost", "127.0.0.1", "[::1]"].map(str::to_owned));
            }
        }
        hosts
    }
}

pub fn data_dir(path: Option<PathBuf>) -> Result<PathBuf> {
    path.or_else(|| dirs::home_dir().map(|home| home.join(".bifrost")))
        .context("no home directory; specify --data-dir")
}

pub fn create_data_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_configuration_binds_loopback_and_uses_the_bound_port() {
        let config = Config::default();
        assert!(config.validate().is_ok());
        assert_eq!(config.bind, "127.0.0.1:8842".parse().unwrap());
        assert_eq!(
            config.hosts("[::1]:9010".parse().unwrap()),
            ["localhost:9010", "127.0.0.1:9010", "[::1]:9010"]
        );
    }

    #[test]
    fn remote_binding_requires_an_explicit_authority() {
        let mut config = Config {
            bind: "0.0.0.0:8842".parse().unwrap(),
            ..Config::default()
        };
        assert!(config.validate().is_err());
        config.allow_remote = true;
        assert!(config.validate().is_err());
        config.allowed_hosts.push("*.example.invalid".into());
        assert!(config.validate().is_err());
        config.allowed_hosts[0] = "hub.example.invalid".into();
        config
            .allowed_origins
            .push("https://hub.example.invalid/path".into());
        assert!(config.validate().is_err());
        config.allowed_origins[0] = "https://hub.example.invalid".into();
        assert!(config.validate().is_ok());
    }
}
