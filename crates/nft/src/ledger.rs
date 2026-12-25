//! Checks token payments against this node's own HiveDEX ledger.

use crate::{ChainError, TokenLedger};
use hivedex_engine::{Engine, EngineError};

impl From<EngineError> for ChainError {
    fn from(e: EngineError) -> Self {
        ChainError::Storage(format!("token ledger: {e}"))
    }
}

impl TokenLedger for Engine {
    fn went_through(&self, block_num: u64, tx_id: &str, op_index: u32) -> Result<bool, ChainError> {
        if self.synced_block()? < block_num {
            return Err(ChainError::LedgerBehind(block_num));
        }
        // The engine records every token op, whether it went through or was refused. No record
        // means it was pruned (`HIVEDEX_HISTORY_DAYS`), and guessing would fork the NFT ledger.
        let results = self.get_tx_results(tx_id)?.unwrap_or_default();
        let ours = results.iter().find(|r| r.block_num == block_num && r.op_index == op_index);
        ours.map(|r| r.ok).ok_or(ChainError::HistoryGone(block_num))
    }
}
