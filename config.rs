use serde::Deserialize;
use std::fs;
use anyhow::{Context, Result};

#[derive(Debug, Deserialize, Clone)]
pub struct Config {
    pub server: ServerConfig,
    pub bitcoin: BitcoinConfig,
    pub mining: MiningConfig,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Deserialize, Clone)]
pub struct BitcoinConfig {
    pub rpc_url: String,
    pub rpc_user: String,
    pub rpc_password: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct MiningConfig {
    pub coin_name: String,
    pub default_difficulty: f64,
    pub vardiff_min: f64,
    pub vardiff_max: f64,
    pub vardiff_target_shares_per_min: f64,
    pub poll_interval_ms: u64,
    pub max_active_jobs: usize,
    pub network: String,
}

impl Config {
    pub fn load(path: &str) -> Result<Self> {
        let content = fs::read_to_string(path)
            .with_context(|| format!("Failed to read config file: {}", path))?;
        let config: Config = toml::from_str(&content)
            .context("Failed to parse config.toml")?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        anyhow::ensure!(self.server.port > 0, "Server port must be > 0");
        anyhow::ensure!(!self.bitcoin.rpc_url.is_empty(), "RPC URL must not be empty");
        anyhow::ensure!(!self.bitcoin.rpc_user.is_empty(), "RPC user must not be empty");
        anyhow::ensure!(self.mining.default_difficulty >= 1.0, "Default difficulty must be >= 1");
        anyhow::ensure!(
            matches!(self.mining.network.as_str(), "mainnet" | "testnet" | "signet" | "regtest"),
            "Network must be one of: mainnet, testnet, signet, regtest"
        );
        Ok(())
    }

    pub fn bitcoin_network(&self) -> bitcoin::Network {
        match self.mining.network.as_str() {
            "testnet" => bitcoin::Network::Testnet,
            "signet"  => bitcoin::Network::Signet,
            "regtest" => bitcoin::Network::Regtest,
            _         => bitcoin::Network::Bitcoin,
        }
    }
}
