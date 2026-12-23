//! Execution of `nft.*` ops (SPEC.md section 5).
//!
//! An op reads committed state, builds every change in an [`NftMutations`], and returns it only if the
//! whole op is valid, so a refused op never leaves a partial change.

use std::collections::BTreeMap;

use hivedex_protocol::*;
use redb::{ReadableTable, WriteTransaction};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::executor::{read_reservation_w, read_token_w, EngineError};
use crate::state::*;
use crate::store::*;

/// Changes one op makes to one collection. Hashed into `state_root`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct NftMutations {
    symbol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    collection: Option<NftCollectionRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    types: BTreeMap<u64, NftTypeRecord>,
    /// `None` removes the NFT.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    nfts: BTreeMap<u64, Option<NftRecord>>,
}

/// `(event kind, details)`; the actor is always the sender.
type NftEvent = (&'static str, serde_json::Value);

fn rejected(reason: &str) -> EngineError {
    EngineError::Rejected(reason.into())
}

fn storage(e: serde_json::Error) -> EngineError {
    EngineError::Storage(e.to_string())
}

fn decode<T: DeserializeOwned>(raw: Option<redb::AccessGuard<'_, &'static [u8]>>) -> Result<Option<T>, EngineError> {
    raw.map(|v| serde_json::from_slice(v.value()).map_err(storage)).transpose()
}

pub(crate) fn read_collection_w(w: &WriteTransaction, symbol: &str) -> Result<Option<NftCollectionRecord>, EngineError> {
    decode(w.open_table(NFT_COLLECTIONS)?.get(symbol)?)
}

fn read_type(w: &WriteTransaction, symbol: &str, type_id: u64) -> Result<NftTypeRecord, EngineError> {
    decode(w.open_table(NFT_TYPES)?.get((symbol, type_id))?)?.ok_or_else(|| rejected("NFT type not found"))
}

fn read_nft(w: &WriteTransaction, symbol: &str, id: u64) -> Result<NftRecord, EngineError> {
    decode(w.open_table(NFTS)?.get((symbol, id))?)?.ok_or_else(|| rejected("NFT not found"))
}

fn read_owned(w: &WriteTransaction, symbol: &str, id: u64, sender: &str) -> Result<NftRecord, EngineError> {
    let nft = read_nft(w, symbol, id)?;
    if nft.owner != sender {
        return Err(rejected("only the owner can do this"));
    }
    Ok(nft)
}

/// The op's target collection plus the sender's role in it.
struct Target {
    col: NftCollectionRecord,
    is_issuer: bool,
    is_minter: bool,
}

impl Target {
    fn read(w: &WriteTransaction, symbol: &Symbol, sender: &str) -> Result<Self, EngineError> {
        let col = read_collection_w(w, symbol.as_str())?.ok_or_else(|| rejected("collection not found"))?;
        // Nobody acts for `@null`: a collection handed to it is frozen.
        let is_issuer = col.issuer == sender && sender != NULL_ACCOUNT;
        let is_minter = is_issuer || col.minters.iter().any(|m| m == sender);
        Ok(Self { col, is_issuer, is_minter })
    }

    fn issuer_only(self) -> Result<NftCollectionRecord, EngineError> {
        if self.is_issuer { Ok(self.col) } else { Err(rejected("only the issuer can do this")) }
    }

    fn minters_only(self) -> Result<NftCollectionRecord, EngineError> {
        if self.is_minter { Ok(self.col) } else { Err(rejected("only the issuer or a minter can do this")) }
    }
}

fn require_open_mint(col: &NftCollectionRecord) -> Result<(), EngineError> {
    if col.mint_closed { Err(rejected("minting is closed")) } else { Ok(()) }
}

fn names(accounts: &[AccountName]) -> Vec<String> {
    accounts.iter().map(|a| a.as_str().to_string()).collect()
}

/// Execute an op for which [`ProtocolOp::is_nft`] is true.
pub(crate) fn execute(
    w: &WriteTransaction,
    block_num: u64,
    sender: &str,
    op: &ProtocolOp,
) -> Result<(NftMutations, NftEvent), EngineError> {
    let mut m = NftMutations::default();
    let (symbol, event) = match op {
        ProtocolOp::NftCreateCollection { symbol, capacity, royalty_bps, mutable_props, metadata, minters } => {
            if read_token_w(w, symbol.as_str())?.is_some() || read_collection_w(w, symbol.as_str())?.is_some() {
                return Err(rejected("symbol already exists"));
            }
            let res = read_reservation_w(w, symbol.as_str())?
                .filter(|r| r.reserver == sender && r.expires_block >= block_num)
                .ok_or_else(|| rejected("symbol not reserved by this account, or reservation expired"))?;
            let paid_for = (res.paid_hive_raw / SYMBOL_RESERVE_HIVE_RAW)
                .saturating_mul(u128::from(NFT_CAPACITY_PER_RESERVE));
            if u128::from(*capacity) > paid_for {
                return Err(rejected("capacity exceeds 10,000 NFTs per 50.000 HIVE reserved"));
            }
            m.collection = Some(NftCollectionRecord {
                symbol: symbol.as_str().to_string(),
                issuer: sender.to_string(),
                metadata: metadata.clone(),
                capacity: *capacity,
                royalty_bps: *royalty_bps,
                mutable_props: *mutable_props,
                minters: names(minters),
                mint_closed: false,
                used: 0,
                last_id: 0,
                last_type: 0,
                created_block: block_num,
                last_meta_block: block_num,
            });
            let details = serde_json::json!({
                "capacity": capacity, "royalty_bps": royalty_bps, "mutable_props": mutable_props,
            });
            (symbol, ("nft.collection_created", details))
        }

        ProtocolOp::NftAddTypes { symbol, types } => {
            let mut col = Target::read(w, symbol, sender)?.issuer_only()?;
            require_open_mint(&col)?;
            let first_type = col.last_type + 1;
            for t in types {
                col.last_type += 1;
                m.types.insert(col.last_type, NftTypeRecord {
                    name: t.name.clone(),
                    image: t.image.clone(),
                    rarity: t.rarity.clone(),
                    metadata_uri: t.metadata_uri.clone(),
                    max_supply: t.max_supply,
                    minted: 0,
                });
            }
            if col.last_type > col.capacity.min(MAX_NFT_TYPES) {
                return Err(rejected("too many types for this collection"));
            }
            m.collection = Some(col);
            (symbol, ("nft.types_added", serde_json::json!({ "first_type": first_type, "count": types.len() })))
        }

        ProtocolOp::NftMint { symbol, items } => {
            let mut col = Target::read(w, symbol, sender)?.minters_only()?;
            require_open_mint(&col)?;
            let mut minted = Vec::with_capacity(items.len());
            let mut recipients = BTreeMap::<&str, u64>::new();
            for item in items {
                let id = match item.id {
                    Some(id) if id <= col.last_id => return Err(rejected("id must be higher than every earlier id")),
                    Some(id) => id,
                    None => col.last_id.checked_add(1).ok_or(ProtocolError::Overflow)?,
                };
                let mut ty = match m.types.remove(&item.type_id) {
                    Some(staged) => staged,
                    None => read_type(w, symbol.as_str(), item.type_id)?,
                };
                if ty.max_supply.is_some_and(|max| ty.minted >= max) {
                    return Err(rejected("edition is sold out"));
                }
                if col.used >= col.capacity {
                    return Err(rejected("collection is full"));
                }
                ty.minted += 1;
                col.used += 1;
                col.last_id = id;
                m.types.insert(item.type_id, ty);
                m.nfts.insert(id, Some(NftRecord {
                    owner: item.to.as_str().to_string(),
                    type_id: item.type_id,
                    props: item.props.clone(),
                    minted_block: block_num,
                }));
                minted.push((item.to.as_str(), item.type_id, id));
                *recipients.entry(item.to.as_str()).or_default() += 1;
            }
            m.collection = Some(col);
            let recipients: Vec<_> = recipients.into_iter().collect();
            (symbol, ("nft.minted", serde_json::json!({ "items": minted, "recipients": recipients })))
        }

        ProtocolOp::NftSetProps { symbol, items } => {
            let col = Target::read(w, symbol, sender)?.minters_only()?;
            if !col.mutable_props || col.issuer == NULL_ACCOUNT {
                return Err(rejected("properties of this collection cannot change"));
            }
            for item in items {
                let nft = read_nft(w, symbol.as_str(), item.id)?;
                m.nfts.insert(item.id, Some(NftRecord { props: item.props.clone(), ..nft }));
            }
            let ids: Vec<u64> = items.iter().map(|i| i.id).collect();
            (symbol, ("nft.props_set", serde_json::json!({ "ids": ids })))
        }

        ProtocolOp::NftSetMinters { symbol, minters } => {
            let mut col = Target::read(w, symbol, sender)?.issuer_only()?;
            col.minters = names(minters);
            m.collection = Some(col);
            (symbol, ("nft.minters_set", serde_json::json!({ "minters": minters })))
        }

        ProtocolOp::NftSetMeta { symbol, metadata } => {
            let mut col = Target::read(w, symbol, sender)?.issuer_only()?;
            if block_num < col.last_meta_block.saturating_add(SET_META_COOLDOWN_BLOCKS) {
                return Err(rejected("metadata update cooldown active"));
            }
            col.metadata = metadata.clone();
            col.last_meta_block = block_num;
            m.collection = Some(col);
            (symbol, ("nft.meta_updated", serde_json::json!({})))
        }

        ProtocolOp::NftCloseMint { symbol } => {
            let mut col = Target::read(w, symbol, sender)?.issuer_only()?;
            require_open_mint(&col)?;
            col.mint_closed = true;
            m.collection = Some(col);
            (symbol, ("nft.mint_closed", serde_json::json!({})))
        }

        ProtocolOp::NftTransferIssuer { symbol, new_issuer } => {
            let mut col = Target::read(w, symbol, sender)?.issuer_only()?;
            col.issuer = new_issuer.as_str().to_string();
            col.minters.clear();
            col.mint_closed |= new_issuer.as_str() == NULL_ACCOUNT;
            m.collection = Some(col);
            (symbol, ("nft.issuer_transferred", serde_json::json!({ "new_issuer": new_issuer })))
        }

        ProtocolOp::NftTransfer { symbol, ids, to, memo } => {
            if to.as_str() == NULL_ACCOUNT || to.as_str() == sender {
                return Err(rejected("cannot transfer to yourself or @null (use nft.burn)"));
            }
            for id in ids {
                let nft = read_owned(w, symbol.as_str(), *id, sender)?;
                m.nfts.insert(*id, Some(NftRecord { owner: to.as_str().to_string(), ..nft }));
            }
            (symbol, ("nft.transferred", serde_json::json!({ "to": to, "ids": ids, "memo": memo })))
        }

        ProtocolOp::NftBurn { symbol, ids, memo } => {
            let mut col = Target::read(w, symbol, sender)?.col;
            for id in ids {
                read_owned(w, symbol.as_str(), *id, sender)?;
                m.nfts.insert(*id, None);
                col.used = col.used.checked_sub(1).ok_or(ProtocolError::Overflow)?;
            }
            m.collection = Some(col);
            (symbol, ("nft.burned", serde_json::json!({ "ids": ids, "memo": memo })))
        }

        _ => return Err(rejected("not an NFT op")),
    };

    m.symbol = symbol.as_str().to_string();
    let (kind, mut details) = event;
    details["symbol"] = serde_json::json!(symbol);
    Ok((m, (kind, details)))
}

/// Write an op's changes.
pub(crate) fn apply(w: &WriteTransaction, m: &NftMutations) -> Result<(), EngineError> {
    let symbol = m.symbol.as_str();
    if let Some(col) = &m.collection {
        w.open_table(NFT_COLLECTIONS)?.insert(symbol, serde_json::to_vec(col).map_err(storage)?.as_slice())?;
    }
    if !m.types.is_empty() {
        let mut t = w.open_table(NFT_TYPES)?;
        for (id, ty) in &m.types {
            t.insert((symbol, *id), serde_json::to_vec(ty).map_err(storage)?.as_slice())?;
        }
    }
    if !m.nfts.is_empty() {
        let mut t = w.open_table(NFTS)?;
        for (id, nft) in &m.nfts {
            match nft {
                Some(nft) => t.insert((symbol, *id), serde_json::to_vec(nft).map_err(storage)?.as_slice())?,
                None => t.remove((symbol, *id))?,
            };
        }
    }
    Ok(())
}
