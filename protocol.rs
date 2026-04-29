/// Stratum V1 wire protocol — message types and helpers.
///
/// All messages are newline-delimited JSON over TCP.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// ── Inbound (client → server) ────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct ClientMessage {
    pub id: Option<Value>,
    pub method: Option<String>,
    pub params: Option<Value>,
    // For responses (usually server→client, but handle symmetrically)
    pub result: Option<Value>,
    pub error: Option<Value>,
}

// ── Parsed client requests ────────────────────────────────────────────────────

#[derive(Debug)]
pub enum ClientRequest {
    Subscribe {
        id: Value,
        user_agent: Option<String>,
    },
    Authorize {
        id: Value,
        username: String, // Bitcoin address[.workername]
        password: String,
    },
    Submit {
        id: Value,
        username: String,
        job_id: String,
        extranonce2: String,
        ntime: String,
        nonce: String,
    },
    ExtraNonceSubscribe {
        id: Value,
    },
    GetTransactions {
        id: Value,
        job_id: String,
    },
    Unknown {
        id: Value,
        method: String,
    },
}

impl ClientRequest {
    pub fn parse(msg: &ClientMessage) -> Option<Self> {
        let id = msg.id.clone().unwrap_or(Value::Null);
        let method = msg.method.as_deref()?;
        let params = msg.params.as_ref().cloned().unwrap_or(json!([]));

        Some(match method {
            "mining.subscribe" => Self::Subscribe {
                id,
                user_agent: params[0].as_str().map(|s| s.to_string()),
            },
            "mining.authorize" => Self::Authorize {
                id,
                username: params[0].as_str().unwrap_or("").to_string(),
                password: params[1].as_str().unwrap_or("x").to_string(),
            },
            "mining.submit" => Self::Submit {
                id,
                username:     params[0].as_str().unwrap_or("").to_string(),
                job_id:       params[1].as_str().unwrap_or("").to_string(),
                extranonce2:  params[2].as_str().unwrap_or("").to_string(),
                ntime:        params[3].as_str().unwrap_or("").to_string(),
                nonce:        params[4].as_str().unwrap_or("").to_string(),
            },
            "mining.extranonce.subscribe" => Self::ExtraNonceSubscribe { id },
            "mining.get_transactions" => Self::GetTransactions {
                id,
                job_id: params[0].as_str().unwrap_or("").to_string(),
            },
            _ => Self::Unknown { id, method: method.to_string() },
        })
    }
}

// ── Outbound (server → client) ───────────────────────────────────────────────

pub fn response_ok(id: &Value, result: Value) -> String {
    let msg = json!({ "id": id, "result": result, "error": null });
    format!("{}\n", msg)
}

pub fn response_err(id: &Value, code: i32, message: &str) -> String {
    let msg = json!({ "id": id, "result": null, "error": [code, message, null] });
    format!("{}\n", msg)
}

pub fn notify_set_difficulty(difficulty: f64) -> String {
    let msg = json!({
        "id": null,
        "method": "mining.set_difficulty",
        "params": [difficulty],
    });
    format!("{}\n", msg)
}

/// mining.notify
///
/// params: [job_id, prevhash, coinb1_hex, coinb2_hex,
///          [merkle_branch_hex…], version_hex, nbits_hex, ntime_hex, clean_jobs]
#[allow(clippy::too_many_arguments)]
pub fn notify_new_job(
    job_id: &str,
    prevhash: &str,       // stratum byte-order (per-word reversed)
    coinb1_hex: &str,
    coinb2_hex: &str,
    merkle_branches: &[String],
    version: u32,
    nbits: u32,
    ntime: u32,
    clean_jobs: bool,
) -> String {
    let msg = json!({
        "id": null,
        "method": "mining.notify",
        "params": [
            job_id,
            prevhash,
            coinb1_hex,
            coinb2_hex,
            merkle_branches,
            format!("{:08x}", version),
            format!("{:08x}", nbits),
            format!("{:08x}", ntime),
            clean_jobs,
        ],
    });
    format!("{}\n", msg)
}

/// Response to mining.subscribe
///
/// result: [[["mining.set_difficulty", sub_id1], ["mining.notify", sub_id2]],
///          extranonce1_hex, extranonce2_size]
pub fn subscribe_response(
    id: &Value,
    sub_id_diff: &str,
    sub_id_notify: &str,
    extranonce1_hex: &str,
    extranonce2_size: usize,
) -> String {
    let result = json!([
        [
            ["mining.set_difficulty", sub_id_diff],
            ["mining.notify",         sub_id_notify],
        ],
        extranonce1_hex,
        extranonce2_size,
    ]);
    response_ok(id, result)
}

pub fn notify_reconnect(host: &str, port: u16, wait_secs: u32) -> String {
    let msg = json!({
        "id": null,
        "method": "client.reconnect",
        "params": [host, port, wait_secs],
    });
    format!("{}\n", msg)
}
