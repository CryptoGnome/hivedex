//! HiveDEX NFTs. Every node reads the same irreversible Hive blocks, applies these rules, and gets
//! the same collections and owners.
//!
//! This is a ledger of its own, in its own file with its own fingerprint. It only reads the token
//! ledger, to check NFT payments made in tokens, so nothing here can change HiveDEX's `state_root`.

mod chain;
mod ledger;
mod ops;

pub use chain::*;
pub use ops::*;
