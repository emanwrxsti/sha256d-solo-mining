use serde::Deserialize;
use serde_json::{json, Value};
use anyhow::{Context, Result};
use reqwest::Client;
use std::time::Duration;

// ── RPC Client ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct RpcClient {
    client: Client,
    url: String,
    user: String,
    password: String,
}

impl RpcClient {
    pub fn new(url: String, user: String, password: String) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .connection_verbose(false)
            .build()
            .context("Failed to build HTTP client")?;
        Ok(Self { client, url, user, password })
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let body = json!({
            "jsonrpc": "1.0",
            "id": "stratum",
            "method": method,
            "params": params,
        });

        let resp = self
            .client
            .post(&self.url)
            .basic_auth(&self.user, Some(&self.password))
            .json(&body)
            .send()
            .await
            .with_context(|| format!("RPC call '{}' failed", method))?;

        let status = resp.status();
        if !status.is_success() && status.as_u16() != 500 {
            anyhow::bail!("HTTP error {}: {}", status, method);
        }

        let json: Value = resp
            .json()
            .await
            .context("Failed to parse RPC JSON response")?;

        if let Some(err) = json.get("error") {
            if !err.is_null() {
                anyhow::bail!("RPC error for '{}': {}", method, err);
            }
        }

        Ok(json["result"].clone())
    }

    /// Fetch a fresh block template from the node.
    pub async fn get_block_template(&self) -> Result<BlockTemplate> {
        let params = json!([{ "rules": ["segwit"] }]);
        let result = self.call("getblocktemplate", params).await?;
        serde_json::from_value(result).context("Deserialize block template failed")
    }

    /// Submit a fully-assembled block hex.
    /// Returns None on success, Some(reason) on rejection.
    pub async fn submit_block(&self, block_hex: &str) -> Result<Option<String>> {
        let result = self.call("submitblock", json!([block_hex])).await?;
        if result.is_null() {
            Ok(None) // Accepted
        } else {
            Ok(Some(result.as_str().unwrap_or("unknown rejection").to_string()))
        }
    }

    /// Return the current best block count (height).
    pub async fn get_block_count(&self) -> Result<u64> {
        let result = self.call("getblockcount", json!([])).await?;
        result.as_u64().context("blockcount is not a number")
    }

    /// Return info dict (useful for startup check).
    pub async fn get_blockchain_info(&self) -> Result<Value> {
        self.call("getblockchaininfo", json!([])).await
    }
}

// ── Block Template ───────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, Clone)]
pub struct BlockTemplate {
    pub version: u32,
    pub previousblockhash: String,
    pub transactions: Vec<TemplateTransaction>,
    pub coinbasevalue: u64,   // satoshis
    pub target: String,       // 256-bit target as 64-char hex
    pub curtime: u32,
    pub bits: String,         // compact target, e.g. "1d00ffff"
    pub height: u32,
    /// Segwit: witness commitment scriptPubKey (full script hex, starts with 6a24aa21a9ed…)
    pub default_witness_commitment: Option<String>,
    pub mintime: Option<u32>,
    pub mutable: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct TemplateTransaction {
    /// Raw transaction hex
    pub data: String,
    pub txid: Option<String>,
    pub hash: Option<String>, // wtxid for segwit
    pub fee: Option<i64>,
}

impl BlockTemplate {
    /// True if this template expects segwit rules.
    pub fn is_segwit(&self) -> bool {
        self.default_witness_commitment.is_some()
    }

    /// Parse bits string to u32.
    pub fn bits_u32(&self) -> u32 {
        u32::from_str_radix(&self.bits, 16).expect("invalid bits field")
    }
}
