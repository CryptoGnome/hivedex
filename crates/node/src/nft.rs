//! Keeps the optional NFT ledger (`HIVEDEX_NFT_TEST=true`) level with Hive.
//!
//! It runs beside the token sync loop and only reads the token ledger, so whatever goes wrong here
//! can't hold up or change HiveDEX itself.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use hivedex_engine::Engine;
use hivedex_hive_rpc::HiveRpcClient;
use hivedex_nft::{ChainConfig, ChainError, NftChain, TEST_START_BLOCK};
use tokio::sync::watch;
use tracing::{info, warn};

const MAX_BATCH: u64 = 50;

pub fn open(data_dir: &Path) -> Result<Arc<NftChain>> {
    std::fs::create_dir_all(data_dir)?;
    let chain = NftChain::open(data_dir.join("nft.redb"), ChainConfig::testnet(TEST_START_BLOCK))?;
    info!(chain = %chain.config().id, synced_block = ?chain.synced_block()?, "NFT test ledger is on");
    Ok(Arc::new(chain))
}

/// `chain_lib` is the last irreversible block the token sync loop has confirmed.
pub async fn run(
    chain: Arc<NftChain>,
    engine: Arc<Engine>,
    rpc: Arc<HiveRpcClient>,
    chain_lib: Arc<AtomicU64>,
    poll: Duration,
    mut stop: watch::Receiver<bool>,
) {
    let mut last_error = String::new();
    while !*stop.borrow() {
        let step = tokio::select! {
            r = step(&chain, &engine, &rpc, chain_lib.load(Ordering::Relaxed)) => r,
            _ = stop.changed() => break,
        };
        match step {
            Ok(true) => {
                last_error.clear();
                continue;
            }
            Ok(false) => last_error.clear(),
            Err(e) => {
                let e = e.to_string();
                if e != last_error {
                    warn!(error = %e, "NFT ledger is waiting and will retry; HiveDEX itself is not affected");
                    last_error = e;
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(poll) => {}
            _ = stop.changed() => break,
        }
    }
}

/// Applies the next few blocks. `true` means there may be more right away.
async fn step(chain: &Arc<NftChain>, engine: &Arc<Engine>, rpc: &HiveRpcClient, lib: u64) -> Result<bool> {
    let next = chain.synced_block()?.map_or(chain.config().start_block, |b| b + 1);
    // Staying behind the token ledger means payments can always be checked right away.
    let target = lib.min(engine.synced_block()?);
    if target < next {
        return Ok(false);
    }
    let blocks = rpc.get_block_range(next, (target - next + 1).min(MAX_BATCH) as u32).await?;
    let (chain, engine) = (Arc::clone(chain), Arc::clone(engine));
    let applied = tokio::task::spawn_blocking(move || {
        blocks.iter().try_for_each(|b| chain.apply_block(b, engine.as_ref()).map(|_| ()))
    })
    .await?;
    match applied {
        Ok(()) => Ok(next + MAX_BATCH <= target),
        Err(e @ ChainError::HistoryGone(_)) => anyhow::bail!(
            "{e}. The NFT ledger needs token history back to block {TEST_START_BLOCK}: set \
             HIVEDEX_HISTORY_DAYS=0 and sync HiveDEX again from genesis, or turn HIVEDEX_NFT_TEST off"
        ),
        Err(e) => Err(e.into()),
    }
}
