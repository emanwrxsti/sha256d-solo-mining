use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use log::{debug, error, info, warn};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::broadcast;

use crate::config::Config;
use crate::job_manager::JobTemplate;
use crate::mining::{
    assemble_coinbase, bits_to_target, build_block_header, build_coinbase,
    compute_merkle_root, difficulty_to_target, encode_varint, hash_block_header,
    hash_coinbase, hash_meets_target, prevhash_to_internal, stratum_prevhash,
    to_segwit_coinbase,
};
use crate::protocol::{
    notify_new_job, notify_set_difficulty, response_err, response_ok,
    subscribe_response, ClientMessage, ClientRequest,
};
use crate::rpc::{BlockTemplate, RpcClient};

// ── Active job per session ────────────────────────────────────────────────────

struct ActiveJob {
    job_id: String,
    template: Arc<BlockTemplate>,
    coinbase1: Vec<u8>,
    coinbase2: Vec<u8>,
    merkle_branches: Vec<String>,
    miner_address: String,
    submitted: std::collections::HashSet<String>,
}

// ── Variable difficulty ───────────────────────────────────────────────────────

struct Vardiff {
    difficulty: f64,
    last_retarget: Instant,
    shares_since_retarget: u32,
    target_spm: f64,
    min: f64,
    max: f64,
}

impl Vardiff {
    fn new(initial: f64, min: f64, max: f64, target_spm: f64) -> Self {
        Self {
            difficulty: initial,
            last_retarget: Instant::now(),
            shares_since_retarget: 0,
            target_spm,
            min,
            max,
        }
    }

    /// Record a valid share; return Some(new_diff) if a retarget occurred.
    fn on_share(&mut self) -> Option<f64> {
        self.shares_since_retarget += 1;
        let elapsed_secs = self.last_retarget.elapsed().as_secs_f64();
        if elapsed_secs < 60.0 {
            return None;
        }
        let actual_spm = self.shares_since_retarget as f64 / (elapsed_secs / 60.0);
        let new_diff = (self.difficulty * (actual_spm / self.target_spm))
            .clamp(self.min, self.max);

        self.last_retarget = Instant::now();
        self.shares_since_retarget = 0;

        if (new_diff - self.difficulty).abs() / self.difficulty > 0.25 {
            self.difficulty = new_diff;
            Some(new_diff)
        } else {
            None
        }
    }
}

// ── Session ───────────────────────────────────────────────────────────────────

pub struct Session {
    addr: SocketAddr,
    config: Config,
    rpc: Arc<RpcClient>,
    extranonce1: [u8; 4],
    extranonce1_hex: String,
}

impl Session {
    pub fn new(addr: SocketAddr, config: Config, rpc: Arc<RpcClient>, extranonce1: u32) -> Self {
        let bytes = extranonce1.to_be_bytes();
        Self {
            addr,
            config,
            rpc,
            extranonce1: bytes,
            extranonce1_hex: hex::encode(bytes),
        }
    }

    /// Run the full session lifecycle.
    pub async fn run(
        self,
        stream: TcpStream,
        mut template_rx: broadcast::Receiver<Arc<JobTemplate>>,
        initial_template: Option<Arc<JobTemplate>>,
    ) {
        if let Err(e) = self.handle(stream, &mut template_rx, initial_template).await {
            debug!("[{}] Session closed: {}", self.addr, e);
        }
    }

    async fn handle(
        &self,
        stream: TcpStream,
        template_rx: &mut broadcast::Receiver<Arc<JobTemplate>>,
        initial_template: Option<Arc<JobTemplate>>,
    ) -> Result<()> {
        let (reader, mut writer) = tokio::io::split(stream);
        let mut lines = BufReader::new(reader).lines();

        let cfg = &self.config.mining;
        let mut subscribed = false;
        let mut authorized = false;
        let mut miner_address: Option<String> = None;
        let mut jobs: HashMap<String, ActiveJob> = HashMap::new();
        let mut job_counter: u64 = 0;
        let mut vardiff = Vardiff::new(
            cfg.default_difficulty,
            cfg.vardiff_min,
            cfg.vardiff_max,
            cfg.vardiff_target_shares_per_min,
        );
        let mut total_shares: u64 = 0;
        let mut valid_shares: u64 = 0;

        // Pre-computed initial template (send job as soon as miner authorises)
        let mut pending_template: Option<Arc<JobTemplate>> = initial_template;

        macro_rules! send {
            ($msg:expr) => {
                writer.write_all($msg.as_bytes()).await?;
            };
        }

        loop {
            tokio::select! {
                // ── Incoming line from miner ─────────────────────────────────
                line = lines.next_line() => {
                    let line = match line? {
                        Some(l) => l,
                        None => {
                            info!("[{}] Disconnected", self.addr);
                            return Ok(());
                        }
                    };
                    if line.is_empty() { continue; }
                    debug!("[{}] ← {}", self.addr, &line[..line.len().min(200)]);

                    let msg: ClientMessage = match serde_json::from_str(&line) {
                        Ok(m) => m,
                        Err(e) => { warn!("[{}] Bad JSON: {}", self.addr, e); continue; }
                    };
                    let req = match ClientRequest::parse(&msg) {
                        Some(r) => r,
                        None => continue,
                    };

                    match req {
                        // ── mining.subscribe ─────────────────────────────────
                        ClientRequest::Subscribe { id, user_agent } => {
                            if let Some(ua) = &user_agent {
                                info!("[{}] Subscribe ua={}", self.addr, ua);
                            }
                            subscribed = true;
                            send!(subscribe_response(
                                &id,
                                &format!("diff_{}", self.extranonce1_hex),
                                &format!("notify_{}", self.extranonce1_hex),
                                &self.extranonce1_hex,
                                4,
                            ));
                        }

                        // ── mining.authorize ─────────────────────────────────
                        ClientRequest::Authorize { id, username, .. } => {
                            if !subscribed {
                                send!(response_err(&id, 24, "Not subscribed"));
                                continue;
                            }
                            let address = username
                                .splitn(2, '.')
                                .next()
                                .unwrap_or(&username)
                                .trim()
                                .to_string();

                            match crate::mining::address_to_script(&address) {
                                Ok(_) => {
                                    info!("[{}] Authorized addr={}", self.addr, address);
                                    authorized = true;
                                    miner_address = Some(address.clone());
                                    send!(response_ok(&id, Value::Bool(true)));
                                    send!(notify_set_difficulty(vardiff.difficulty));

                                    // Send job immediately if a template is available
                                    if let Some(jt) = pending_template.take() {
                                        match self.make_job(
                                            &mut job_counter, &mut jobs,
                                            &jt, &address, cfg.max_active_jobs, true,
                                        ) {
                                            Ok(notify) => { send!(notify); }
                                            Err(e) => error!("[{}] Initial job failed: {}", self.addr, e),
                                        }
                                    }
                                }
                                Err(e) => {
                                    warn!("[{}] Invalid addr '{}': {}", self.addr, address, e);
                                    send!(response_err(&id, 24, "Invalid Bitcoin address"));
                                }
                            }
                        }

                        // ── mining.submit ─────────────────────────────────────
                        ClientRequest::Submit { id, job_id, extranonce2, ntime, nonce, .. } => {
                            total_shares += 1;

                            if !authorized {
                                send!(response_err(&id, 24, "Unauthorized"));
                                continue;
                            }

                            let job = match jobs.get_mut(&job_id) {
                                Some(j) => j,
                                None => {
                                    debug!("[{}] Stale job_id={}", self.addr, job_id);
                                    send!(response_err(&id, 21, "Job not found"));
                                    continue;
                                }
                            };

                            // Replay protection
                            let share_key = format!("{}{}{}", extranonce2, ntime, nonce);
                            if !job.submitted.insert(share_key) {
                                send!(response_err(&id, 22, "Duplicate share"));
                                continue;
                            }

                            // Parse fields
                            let en2 = match hex::decode(&extranonce2) {
                                Ok(b) if b.len() == 4 => b,
                                _ => { send!(response_err(&id, 20, "Bad extranonce2")); continue; }
                            };
                            let ntime_val = match u32::from_str_radix(&ntime, 16) {
                                Ok(v) => v,
                                Err(_) => { send!(response_err(&id, 20, "Bad ntime")); continue; }
                            };
                            let nonce_val = match u32::from_str_radix(&nonce, 16) {
                                Ok(v) => v,
                                Err(_) => { send!(response_err(&id, 20, "Bad nonce")); continue; }
                            };

                            // ntime sanity check
                            let now = now_unix();
                            if ntime_val < job.template.curtime.saturating_sub(600)
                                || ntime_val > now + 7200
                            {
                                send!(response_err(&id, 20, "Invalid ntime"));
                                continue;
                            }

                            // Reconstruct coinbase (non-witness format for txid/merkle)
                            let coinbase_bytes = assemble_coinbase(
                                &job.coinbase1, &self.extranonce1, &en2, &job.coinbase2,
                            );
                            let coinbase_hash = hash_coinbase(&coinbase_bytes);

                            let merkle_root = match compute_merkle_root(&coinbase_hash, &job.merkle_branches) {
                                Ok(r) => r,
                                Err(e) => {
                                    error!("[{}] Merkle error: {}", self.addr, e);
                                    send!(response_err(&id, 20, "Internal error"));
                                    continue;
                                }
                            };

                            let prev_internal = prevhash_to_internal(&job.template.previousblockhash);
                            let header = build_block_header(
                                job.template.version,
                                &prev_internal,
                                &merkle_root,
                                ntime_val,
                                job.template.bits_u32(),
                                nonce_val,
                            );
                            let hash = hash_block_header(&header);

                            // Check share difficulty
                            if !hash_meets_target(&hash, &difficulty_to_target(vardiff.difficulty)) {
                                let hash_disp = { let mut h = hash; h.reverse(); hex::encode(h) };
                                debug!("[{}] Low-diff share hash={}…", self.addr, &hash_disp[..16]);
                                send!(response_err(&id, 23, "Low difficulty share"));
                                continue;
                            }

                            valid_shares += 1;
                            send!(response_ok(&id, Value::Bool(true)));
                            info!(
                                "[{}] ✓ Share accepted ({}/{}) diff={:.2}",
                                self.addr, valid_shares, total_shares, vardiff.difficulty
                            );

                            // Vardiff
                            if let Some(nd) = vardiff.on_share() {
                                info!("[{}] Vardiff {} → {:.2}", self.addr, vardiff.difficulty, nd);
                                send!(notify_set_difficulty(nd));
                            }

                            // Check network difficulty
                            let net_target = bits_to_target(job.template.bits_u32());
                            if hash_meets_target(&hash, &net_target) {
                                let hash_disp = { let mut h = hash; h.reverse(); hex::encode(h) };
                                info!(
                                    "[{}] *** BLOCK FOUND height={} hash={}… addr={} ***",
                                    self.addr, job.template.height, &hash_disp[..16],
                                    job.miner_address,
                                );
                                // Clone what we need before the borrow ends
                                let template = job.template.clone();
                                let miner_addr = job.miner_address.clone();
                                match submit_block(
                                    &self.rpc, &header, &coinbase_bytes, &template,
                                ).await {
                                    Ok(None) => info!(
                                        "[{}] Block {} ACCEPTED → payout to {}",
                                        self.addr, template.height, miner_addr
                                    ),
                                    Ok(Some(reason)) => error!(
                                        "[{}] Block REJECTED: {}", self.addr, reason
                                    ),
                                    Err(e) => error!("[{}] submitblock error: {}", self.addr, e),
                                }
                            }
                        }

                        ClientRequest::ExtraNonceSubscribe { id } => {
                            send!(response_ok(&id, Value::Bool(true)));
                        }
                        ClientRequest::GetTransactions { id, .. } => {
                            send!(response_ok(&id, Value::Array(vec![])));
                        }
                        ClientRequest::Unknown { id, method } => {
                            debug!("[{}] Unknown method: {}", self.addr, method);
                            send!(response_err(&id, 20, "Method not found"));
                        }
                    }
                }

                // ── New template broadcast ──────────────────────────────────
                result = template_rx.recv() => {
                    match result {
                        Ok(jt) => {
                            if !authorized {
                                // Save for when miner authorises
                                pending_template = Some(jt);
                                continue;
                            }
                            let addr = match &miner_address {
                                Some(a) => a.clone(),
                                None => continue,
                            };
                            match self.make_job(
                                &mut job_counter, &mut jobs, &jt, &addr,
                                cfg.max_active_jobs, true,
                            ) {
                                Ok(notify) => {
                                    send!(notify_set_difficulty(vardiff.difficulty));
                                    send!(notify);
                                }
                                Err(e) => error!("[{}] Job gen failed: {}", self.addr, e),
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            warn!("[{}] Missed {} templates", self.addr, n);
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }

    fn make_job(
        &self,
        counter: &mut u64,
        jobs: &mut HashMap<String, ActiveJob>,
        jt: &JobTemplate,
        miner_address: &str,
        max_jobs: usize,
        clean: bool,
    ) -> Result<String> {
        *counter += 1;
        let job_id = format!("{:08x}", *counter);
        let template = &jt.template;

        let parts = build_coinbase(
            template.height,
            miner_address,
            template.coinbasevalue,
            template.default_witness_commitment.as_deref(),
            4, // extranonce1 len
            4, // extranonce2 len
        )?;

        if jobs.len() >= max_jobs {
            if let Some(k) = jobs.keys().next().cloned() {
                jobs.remove(&k);
            }
        }

        jobs.insert(job_id.clone(), ActiveJob {
            job_id: job_id.clone(),
            template: template.clone(),
            coinbase1: parts.coinbase1.clone(),
            coinbase2: parts.coinbase2.clone(),
            merkle_branches: jt.merkle_branches.clone(),
            miner_address: miner_address.to_string(),
            submitted: Default::default(),
        });

        Ok(notify_new_job(
            &job_id,
            &stratum_prevhash(&template.previousblockhash),
            &hex::encode(&parts.coinbase1),
            &hex::encode(&parts.coinbase2),
            &jt.merkle_branches,
            template.version,
            template.bits_u32(),
            template.curtime,
            clean,
        ))
    }
}

// ── Block submission ──────────────────────────────────────────────────────────

async fn submit_block(
    rpc: &RpcClient,
    header: &[u8; 80],
    coinbase_non_witness: &[u8],
    template: &BlockTemplate,
) -> Result<Option<String>> {
    let mut block = Vec::new();
    block.extend_from_slice(header);

    let tx_count = template.transactions.len() as u64 + 1;
    block.extend(encode_varint(tx_count));

    // For SegWit blocks the coinbase MUST include the witness (32 zero bytes)
    if template.is_segwit() {
        block.extend(to_segwit_coinbase(coinbase_non_witness));
    } else {
        block.extend_from_slice(coinbase_non_witness);
    }

    for tx in &template.transactions {
        block.extend(hex::decode(&tx.data).map_err(|e| anyhow::anyhow!("tx decode: {}", e))?);
    }

    rpc.submit_block(&hex::encode(&block)).await
}

fn now_unix() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as u32
}
