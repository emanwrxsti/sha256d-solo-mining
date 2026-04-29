use std::sync::Arc;
use tokio::sync::{broadcast, RwLock};
use tokio::time::{self, Duration};
use log::{info, warn, error, debug};

use crate::rpc::{BlockTemplate, RpcClient};
use crate::mining::{gbt_txhash_to_internal, sha256d};

// ── Shared job template ───────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct JobTemplate {
    pub template: Arc<BlockTemplate>,
    /// Merkle branch list (hex, internal LE order) built from GBT tx hashes.
    pub merkle_branches: Vec<String>,
}

// ── Job manager ───────────────────────────────────────────────────────────────

pub struct JobManager {
    rpc: Arc<RpcClient>,
    template_tx: broadcast::Sender<Arc<JobTemplate>>,
    current: RwLock<Option<Arc<JobTemplate>>>,
    poll_interval: Duration,
}

impl JobManager {
    pub fn new(
        rpc: Arc<RpcClient>,
        poll_interval_ms: u64,
    ) -> (Arc<Self>, broadcast::Receiver<Arc<JobTemplate>>) {
        let (tx, rx) = broadcast::channel(32);
        let mgr = Arc::new(Self {
            rpc,
            template_tx: tx,
            current: RwLock::new(None),
            poll_interval: Duration::from_millis(poll_interval_ms),
        });
        (mgr, rx)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<JobTemplate>> {
        self.template_tx.subscribe()
    }

    pub async fn current(&self) -> Option<Arc<JobTemplate>> {
        self.current.read().await.clone()
    }

    pub async fn run(&self) {
        let mut last_prev_hash = String::new();
        let mut fail_streak: u32 = 0;

        info!(
            "Job manager started — polling Bitcoin node every {}ms",
            self.poll_interval.as_millis()
        );

        loop {
            match self.rpc.get_block_template().await {
                Ok(template) => {
                    fail_streak = 0;
                    if template.previousblockhash != last_prev_hash {
                        info!(
                            "New template: height={} txs={} value={:.8} BTC prev={}…",
                            template.height,
                            template.transactions.len(),
                            template.coinbasevalue as f64 / 1e8,
                            &template.previousblockhash[..16],
                        );
                        last_prev_hash = template.previousblockhash.clone();

                        let branches = build_merkle_branches(&template);
                        let jt = Arc::new(JobTemplate {
                            template: Arc::new(template),
                            merkle_branches: branches,
                        });

                        *self.current.write().await = Some(jt.clone());

                        match self.template_tx.send(jt) {
                            Ok(n) => debug!("Template broadcast to {} sessions", n),
                            Err(_) => debug!("No sessions active"),
                        }
                    }
                }
                Err(e) => {
                    fail_streak += 1;
                    if fail_streak > 5 {
                        error!("GBT failed {} consecutive times: {}", fail_streak, e);
                    } else {
                        warn!("GBT error: {}", e);
                    }
                }
            }
            time::sleep(self.poll_interval).await;
        }
    }
}

// ── Merkle branch construction ────────────────────────────────────────────────

fn build_merkle_branches(template: &BlockTemplate) -> Vec<String> {
    let mut hashes: Vec<[u8; 32]> = Vec::with_capacity(template.transactions.len() + 1);
    hashes.push([0u8; 32]); // coinbase placeholder

    for tx in &template.transactions {
        let txid: [u8; 32] = if let Some(s) = tx.txid.as_deref().or(tx.hash.as_deref()) {
            if s.len() == 64 {
                gbt_txhash_to_internal(s)
            } else {
                sha256d(&hex::decode(&tx.data).unwrap_or_default())
            }
        } else {
            sha256d(&hex::decode(&tx.data).unwrap_or_default())
        };
        hashes.push(txid);
    }

    let mut branches: Vec<[u8; 32]> = Vec::new();
    let mut layer = hashes;

    while layer.len() > 1 {
        if layer.len() > 1 {
            branches.push(layer[1]);
        }
        let mut next: Vec<[u8; 32]> = Vec::with_capacity((layer.len() + 1) / 2);
        for pair in layer.chunks(2) {
            let mut buf = [0u8; 64];
            buf[..32].copy_from_slice(&pair[0]);
            buf[32..].copy_from_slice(pair.get(1).unwrap_or(&pair[0]));
            next.push(sha256d(&buf));
        }
        layer = next;
    }

    branches.iter().map(|b| hex::encode(b)).collect()
}
