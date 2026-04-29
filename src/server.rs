use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use log::{error, info, warn};
use tokio::net::TcpListener;

use crate::config::Config;
use crate::job_manager::JobManager;
use crate::rpc::RpcClient;
use crate::session::Session;

pub struct StratumServer {
    config: Config,
    rpc: Arc<RpcClient>,
    job_manager: Arc<JobManager>,
    extranonce_counter: Arc<AtomicU32>,
}

impl StratumServer {
    pub async fn new(config: Config) -> Result<Self> {
        let rpc = Arc::new(RpcClient::new(
            config.bitcoin.rpc_url.clone(),
            config.bitcoin.rpc_user.clone(),
            config.bitcoin.rpc_password.clone(),
        )?);

        info!("Connecting to Bitcoin node at {} ...", config.bitcoin.rpc_url);
        match rpc.get_blockchain_info().await {
            Ok(info) => {
                let chain   = info["chain"].as_str().unwrap_or("?");
                let blocks  = info["blocks"].as_u64().unwrap_or(0);
                let headers = info["headers"].as_u64().unwrap_or(0);
                let ibd     = info["initialblockdownload"].as_bool().unwrap_or(false);
                info!("Node OK — chain={} height={}/{} ibd={}", chain, blocks, headers, ibd);
                if ibd {
                    warn!("⚠  Node is still syncing (IBD) — mining will produce orphans");
                }
            }
            Err(e) => {
                return Err(e).context(
                    "Cannot reach Bitcoin node. Verify rpc_url/rpc_user/rpc_password in config.toml"
                );
            }
        }

        let (job_manager, _) = JobManager::new(rpc.clone(), config.mining.poll_interval_ms);

        Ok(Self {
            config,
            rpc,
            job_manager,
            extranonce_counter: Arc::new(AtomicU32::new(1)),
        })
    }

    pub async fn run(self) -> Result<()> {
        let addr = format!("{}:{}", self.config.server.host, self.config.server.port);
        let listener = TcpListener::bind(&addr)
            .await
            .with_context(|| format!("Cannot bind to {}", addr))?;

        info!("═══════════════════════════════════════════════");
        info!("  Stratum V1 listening on {}", addr);
        info!("  Coin: {}", self.config.mining.coin_name);
        info!("  Network: {}", self.config.mining.network);
        info!("  Miner username format:  <bitcoin_address>[.<worker>]");
        info!("  Payout goes directly to the miner's address.");
        info!("═══════════════════════════════════════════════");

        // Start the job manager
        let jm = self.job_manager.clone();
        tokio::spawn(async move { jm.run().await });

        let rpc     = self.rpc.clone();
        let config  = self.config.clone();
        let jm      = self.job_manager.clone();
        let counter = self.extranonce_counter.clone();

        loop {
            match listener.accept().await {
                Ok((stream, peer_addr)) => {
                    info!("[{}] New connection", peer_addr);

                    if let Err(e) = stream.set_nodelay(true) {
                        warn!("[{}] set_nodelay: {}", peer_addr, e);
                    }

                    let extranonce1 = counter.fetch_add(1, Ordering::Relaxed);
                    let session     = Session::new(peer_addr, config.clone(), rpc.clone(), extranonce1);
                    let rx          = jm.subscribe();

                    // Give the session the current template so it can send
                    // a job immediately after the miner authorises.
                    let current = jm.current().await;

                    tokio::spawn(async move {
                        session.run(stream, rx, current).await;
                        info!("[{}] Session ended", peer_addr);
                    });
                }
                Err(e) => {
                    error!("accept() error: {}", e);
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    }
}
