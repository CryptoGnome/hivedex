//! Execution of `nft.*` ops (SPEC.md section 5).
//!
//! An op reads committed state, builds every change in an [`NftMutations`], and returns it only if the
//! whole op is valid, so a refused op never leaves a partial change.

use std::collections::{BTreeMap, BTreeSet};

use hivedex_protocol::*;
use redb::{ReadableTable, WriteTransaction};
use ruint::aliases::U256;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::executor::{hash_framed, read_reservation_w, read_token_w, EngineError};
use crate::nft_query::NftRole;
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

pub(crate) fn decode<T: DeserializeOwned>(raw: Option<redb::AccessGuard<'_, &'static [u8]>>) -> Result<Option<T>, EngineError> {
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

/// The sender's NFT, if no buyer or renter holds it. Its old lock and rental are dropped, so any owner
/// op that saves the result also ends the chance of a late payment.
fn read_owned(
    w: &WriteTransaction,
    block_num: u64,
    symbol: &str,
    id: u64,
    sender: &str,
) -> Result<NftRecord, EngineError> {
    let nft = read_nft(w, symbol, id)?;
    if nft.owner != sender {
        return Err(rejected("only the owner can do this"));
    }
    if nft.active_lock(block_num).is_some() {
        return Err(rejected("a buyer is paying for this NFT"));
    }
    if let Some(rental) = nft.active_rental(block_num) {
        return Err(match rental.until_block {
            Some(until) => rejected(&format!("NFT is rented or lent out until block {until}")),
            None => rejected("NFT is lent out"),
        });
    }
    Ok(NftRecord { lock: None, rental: None, ..nft })
}

/// [`read_owned`], and not listed either: what moving or destroying an NFT needs.
fn read_free(
    w: &WriteTransaction,
    block_num: u64,
    symbol: &str,
    id: u64,
    sender: &str,
) -> Result<NftRecord, EngineError> {
    let nft = read_owned(w, block_num, symbol, id, sender)?;
    if nft.open_listing(block_num).is_some() {
        return Err(rejected("NFT is listed"));
    }
    Ok(NftRecord { listing: None, ..nft })
}

/// The op's target collection plus the sender's role in it.
struct Target {
    col: NftCollectionRecord,
    is_issuer: bool,
    is_minter: bool,
    is_editor: bool,
}

impl Target {
    fn read(w: &WriteTransaction, symbol: &Symbol, sender: &str) -> Result<Self, EngineError> {
        let col = read_collection_w(w, symbol.as_str())?.ok_or_else(|| rejected("collection not found"))?;
        // Nobody acts for `@null`: a collection handed to it is frozen.
        let is_issuer = col.issuer == sender && sender != NULL_ACCOUNT;
        let is_minter = is_issuer || col.minters.iter().any(|m| m == sender);
        let is_editor = col.editors.iter().any(|e| e == sender);
        Ok(Self { col, is_issuer, is_minter, is_editor })
    }

    fn issuer_only(self) -> Result<NftCollectionRecord, EngineError> {
        if self.is_issuer { Ok(self.col) } else { Err(rejected("only the issuer can do this")) }
    }

    fn minters_only(self) -> Result<NftCollectionRecord, EngineError> {
        if self.is_minter { Ok(self.col) } else { Err(rejected("only the issuer or a minter can do this")) }
    }

    /// Many apps hold people's Posting authority, so it counts only for accounts made editors on purpose.
    fn editors_only(self, posting: bool) -> Result<NftCollectionRecord, EngineError> {
        if self.is_editor || (self.is_minter && !posting) {
            Ok(self.col)
        } else {
            Err(rejected("only the issuer, a minter (Active key) or an editor can do this"))
        }
    }
}

/// How many NFTs a payment covers.
fn paid_capacity(hive_raw: u128) -> u64 {
    let nfts = (hive_raw / SYMBOL_RESERVE_HIVE_RAW).saturating_mul(u128::from(NFT_CAPACITY_PER_RESERVE));
    nfts.min(u128::from(MAX_NFT_CAPACITY)) as u64
}

fn require_open_mint(col: &NftCollectionRecord) -> Result<(), EngineError> {
    if col.mint_closed { Err(rejected("minting is closed")) } else { Ok(()) }
}

fn names(accounts: &[AccountName]) -> Vec<String> {
    accounts.iter().map(|a| a.as_str().to_string()).collect()
}

impl NftMutations {
    /// A type as this op has left it so far, taken out of the pending changes if it is there.
    fn take_type(&mut self, w: &WriteTransaction, symbol: &str, type_id: u64) -> Result<NftTypeRecord, EngineError> {
        match self.types.remove(&type_id) {
            Some(staged) => Ok(staged),
            None => read_type(w, symbol, type_id),
        }
    }
}

/// Which table entry draw `i` of a pack picks (SPEC.md section 5.6). `live` holds the `(type, weight)`
/// entries that still have copies left; `None` only if it is empty.
fn draw(block_id: &[u8], symbol: &str, pack_id: u64, i: u64, live: &[(u64, u64)]) -> Option<u64> {
    let mut h = blake3::Hasher::new();
    for field in [b"hivedex:nft-pack:v1", block_id, symbol.as_bytes(), &pack_id.to_be_bytes(), &i.to_be_bytes()] {
        hash_framed(&mut h, field);
    }
    let total: u64 = live.iter().map(|(_, weight)| weight).sum();
    let n = U256::from_be_bytes(*h.finalize().as_bytes()).checked_rem(U256::from(total))?;
    let mut cumulative = 0;
    live.iter()
        .find(|(_, weight)| {
            cumulative += weight;
            n < U256::from(cumulative)
        })
        .map(|(type_id, _)| *type_id)
}

/// Execute an op for which [`ProtocolOp::is_nft`] is true. `posting`: signed with the Posting key, which the
/// parser allows for `nft.set_props` only.
pub(crate) fn execute(
    w: &WriteTransaction,
    block_num: u64,
    block_id: &str,
    sender: &str,
    posting: bool,
    op: &ProtocolOp,
) -> Result<(NftMutations, Vec<NftEvent>), EngineError> {
    let mut m = NftMutations::default();
    let (symbol, event) = match op {
        ProtocolOp::NftCreateCollection { symbol, capacity, royalty_bps, mutable_props, metadata, minters, editors } => {
            if read_token_w(w, symbol.as_str())?.is_some() || read_collection_w(w, symbol.as_str())?.is_some() {
                return Err(rejected("symbol already exists"));
            }
            let res = read_reservation_w(w, symbol.as_str())?
                .filter(|r| r.reserver == sender && r.paid_to == CLAIM_FEE_ACCOUNT && r.expires_block >= block_num)
                .ok_or_else(|| rejected("symbol not reserved for a collection by this account, or reservation expired"))?;
            if *capacity > paid_capacity(res.paid_hive_raw) {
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
                editors: names(editors),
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
                    in_pack: false,
                    pack: None,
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
                let mut ty = m.take_type(w, symbol.as_str(), item.type_id)?;
                if ty.pack_only() {
                    return Err(rejected("limited type in a pack table comes only from packs"));
                }
                if ty.sold_out() {
                    return Err(rejected("edition is sold out"));
                }
                ty.minted += 1;
                col.used += ty.units();
                if col.used > col.capacity {
                    return Err(rejected("collection is full"));
                }
                col.last_id = id;
                m.types.insert(item.type_id, ty);
                m.nfts.insert(id, Some(NftRecord {
                    owner: item.to.as_str().to_string(),
                    type_id: item.type_id,
                    props: item.props.clone(),
                    minted_block: block_num,
                    listing: None,
                    lock: None,
                    rental: None,
                }));
                minted.push((item.to.as_str(), item.type_id, id));
                *recipients.entry(item.to.as_str()).or_default() += 1;
            }
            m.collection = Some(col);
            let recipients: Vec<_> = recipients.into_iter().collect();
            (symbol, ("nft.minted", serde_json::json!({ "items": minted, "recipients": recipients })))
        }

        ProtocolOp::NftSetProps { symbol, items } => {
            let col = Target::read(w, symbol, sender)?.editors_only(posting)?;
            if !col.mutable_props || col.issuer == NULL_ACCOUNT {
                return Err(rejected("properties of this collection cannot change"));
            }
            for item in items {
                let nft = read_nft(w, symbol.as_str(), item.id)?;
                if nft.active_lock(block_num).is_some() {
                    return Err(rejected("a buyer is paying for this NFT"));
                }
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

        ProtocolOp::NftSetEditors { symbol, editors } => {
            let mut col = Target::read(w, symbol, sender)?.issuer_only()?;
            col.editors = names(editors);
            m.collection = Some(col);
            (symbol, ("nft.editors_set", serde_json::json!({ "editors": editors })))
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
            col.editors.clear();
            col.mint_closed |= new_issuer.as_str() == NULL_ACCOUNT;
            m.collection = Some(col);
            (symbol, ("nft.issuer_transferred", serde_json::json!({ "new_issuer": new_issuer })))
        }

        ProtocolOp::NftTransfer { symbol, ids, to, memo } => {
            if to.as_str() == NULL_ACCOUNT || to.as_str() == sender {
                return Err(rejected("cannot transfer to yourself or @null (use nft.burn)"));
            }
            for id in ids {
                let nft = read_free(w, block_num, symbol.as_str(), *id, sender)?;
                m.nfts.insert(*id, Some(NftRecord { owner: to.as_str().to_string(), ..nft }));
            }
            (symbol, ("nft.transferred", serde_json::json!({ "to": to, "ids": ids, "memo": memo })))
        }

        ProtocolOp::NftBurn { symbol, ids, memo } => {
            let mut col = Target::read(w, symbol, sender)?.col;
            for id in ids {
                let nft = read_free(w, block_num, symbol.as_str(), *id, sender)?;
                let units = read_type(w, symbol.as_str(), nft.type_id)?.units();
                m.nfts.insert(*id, None);
                col.used = col.used.checked_sub(units).ok_or(ProtocolError::Overflow)?;
            }
            m.collection = Some(col);
            (symbol, ("nft.burned", serde_json::json!({ "ids": ids, "memo": memo })))
        }

        ProtocolOp::NftList { symbol, ids, price_hive, expiry_block, rent_blocks } => {
            let ttl = expiry_block.saturating_sub(block_num);
            if !(MIN_ORDER_TTL_BLOCKS..=MAX_ORDER_TTL_BLOCKS).contains(&ttl) {
                return Err(rejected("listing expiry must be 60..=864000 blocks ahead"));
            }
            for id in ids {
                let mut nft = read_owned(w, block_num, symbol.as_str(), *id, sender)?;
                if rent_blocks.is_some() && read_type(w, symbol.as_str(), nft.type_id)?.pack.is_some() {
                    return Err(rejected("a pack cannot be rented out"));
                }
                nft.listing = Some(NftListing {
                    price_hive: *price_hive,
                    expiry_block: *expiry_block,
                    listed_block: block_num,
                    rent_blocks: *rent_blocks,
                });
                m.nfts.insert(*id, Some(nft));
            }
            let details = serde_json::json!({
                "ids": ids, "price_hive": price_hive.to_string(), "expiry_block": expiry_block, "rent_blocks": rent_blocks,
            });
            (symbol, ("nft.listed", details))
        }

        ProtocolOp::NftUnlist { symbol, ids } => {
            for id in ids {
                let mut nft = read_owned(w, block_num, symbol.as_str(), *id, sender)?;
                if nft.listing.take().is_none() {
                    return Err(rejected("NFT is not listed"));
                }
                m.nfts.insert(*id, Some(nft));
            }
            (symbol, ("nft.unlisted", serde_json::json!({ "ids": ids })))
        }

        ProtocolOp::NftDelegate { symbol, ids, to } => {
            if to.as_str() == NULL_ACCOUNT || to.as_str() == sender {
                return Err(rejected("cannot lend to yourself or @null"));
            }
            for id in ids {
                let nft = read_free(w, block_num, symbol.as_str(), *id, sender)?;
                if read_type(w, symbol.as_str(), nft.type_id)?.pack.is_some() {
                    return Err(rejected("a pack cannot be lent out"));
                }
                let rental = Some(NftRental { renter: to.as_str().to_string(), until_block: None });
                m.nfts.insert(*id, Some(NftRecord { rental, ..nft }));
            }
            (symbol, ("nft.delegated", serde_json::json!({ "to": to, "ids": ids })))
        }

        ProtocolOp::NftUndelegate { symbol, ids } => {
            let until_block = block_num.saturating_add(NFT_UNDELEGATE_BLOCKS);
            for id in ids {
                let mut nft = read_nft(w, symbol.as_str(), *id)?;
                if nft.owner != sender {
                    return Err(rejected("only the owner can do this"));
                }
                // A rental that was paid for always has an end.
                match &mut nft.rental {
                    Some(rental) if rental.until_block.is_none() => rental.until_block = Some(until_block),
                    _ => return Err(rejected("NFT is not lent out, or already on its way back")),
                }
                m.nfts.insert(*id, Some(nft));
            }
            (symbol, ("nft.undelegated", serde_json::json!({ "ids": ids, "until_block": until_block })))
        }

        ProtocolOp::NftSetPack { symbol, type_id, items, table } => {
            let col = Target::read(w, symbol, sender)?.issuer_only()?;
            require_open_mint(&col)?;
            let mut pack_type = read_type(w, symbol.as_str(), *type_id)?;
            if pack_type.pack.is_some() || pack_type.in_pack || pack_type.minted > 0 {
                return Err(rejected("type is already a pack, in a pack table, or minted"));
            }
            let mut always_available = false;
            for (id, _) in table {
                let mut ty = read_type(w, symbol.as_str(), *id)?;
                if ty.pack.is_some() || id == type_id {
                    return Err(rejected("a pack cannot contain packs"));
                }
                always_available |= ty.max_supply.is_none();
                ty.in_pack = true;
                m.types.insert(*id, ty);
            }
            if !always_available {
                return Err(rejected("a pack needs at least one type without max_supply"));
            }
            pack_type.pack = Some(NftPack { items: *items, table: table.clone() });
            m.types.insert(*type_id, pack_type);
            (symbol, ("nft.pack_set", serde_json::json!({ "type": type_id, "items": items })))
        }

        ProtocolOp::NftOpen { symbol, ids } => {
            let mut col = Target::read(w, symbol, sender)?.col;
            let block_id = hex::decode(block_id).map_err(|_| rejected("block id is not hex"))?;
            // Everything that can be refused comes before reading the table, which can hold 300 types.
            let mut pack_type = None;
            for pack_id in ids {
                let nft = read_free(w, block_num, symbol.as_str(), *pack_id, sender)?;
                if *pack_type.get_or_insert(nft.type_id) != nft.type_id {
                    return Err(rejected("packs opened together must be of the same type"));
                }
                m.nfts.insert(*pack_id, None);
            }
            let pack_type = pack_type.ok_or_else(|| rejected("no pack to open"))?;
            let pack = read_type(w, symbol.as_str(), pack_type)?.pack.ok_or_else(|| rejected("NFT is not a pack"))?;
            for (id, _) in &pack.table {
                m.types.insert(*id, read_type(w, symbol.as_str(), *id)?);
            }
            let mut drawn = BTreeSet::new();
            let mut events = Vec::with_capacity(ids.len());
            for pack_id in ids {
                let mut items = Vec::new();
                for i in 0..pack.items {
                    let live: Vec<_> =
                        pack.table.iter().copied().filter(|(id, _)| m.types.get(id).is_some_and(|t| !t.sold_out())).collect();
                    let type_id = draw(&block_id, symbol.as_str(), *pack_id, i, &live).ok_or_else(|| rejected("pack is empty"))?;
                    if let Some(ty) = m.types.get_mut(&type_id) {
                        ty.minted += 1;
                    }
                    drawn.insert(type_id);
                    // `used` stays the same: the pack held one unit for each of its items.
                    col.last_id = col.last_id.checked_add(1).ok_or(ProtocolError::Overflow)?;
                    m.nfts.insert(col.last_id, Some(NftRecord {
                        owner: sender.to_string(),
                        type_id,
                        props: String::new(),
                        minted_block: block_num,
                        listing: None,
                        lock: None,
                        rental: None,
                    }));
                    items.push((type_id, col.last_id));
                }
                events.push(("nft.pack_opened", serde_json::json!({
                    "symbol": symbol, "pack_id": pack_id, "pack_type": pack_type, "items": items,
                })));
            }
            m.symbol = symbol.as_str().to_string();
            m.collection = Some(col);
            // Types a pack could have given but did not are unchanged.
            m.types.retain(|id, _| drawn.contains(id));
            return Ok((m, events));
        }

        _ => return Err(rejected("not an NFT op")),
    };
    let (m, event) = finish(symbol, m, event);
    Ok((m, vec![event]))
}

fn finish(symbol: &Symbol, mut m: NftMutations, (kind, mut details): NftEvent) -> (NftMutations, NftEvent) {
    m.symbol = symbol.as_str().to_string();
    details["symbol"] = serde_json::json!(symbol);
    (m, (kind, details))
}

/// A payment for more room in the payer's own collection, at the same price as when it was created.
pub(crate) fn execute_expand(
    w: &WriteTransaction,
    tr: &L1TransferOp,
    symbol: &Symbol,
) -> Result<(NftMutations, NftEvent), EngineError> {
    if tr.to != CLAIM_FEE_ACCOUNT {
        return Err(rejected("payment for more room must be sent to @hive-swap-fees"));
    }
    let mut col = Target::read(w, symbol, &tr.from)?.issuer_only()?;
    require_open_mint(&col)?;
    let added = paid_capacity(tr.amount_raw).min(MAX_NFT_CAPACITY.saturating_sub(col.capacity));
    if added == 0 {
        return Err(rejected("less than 50.000 HIVE, or the collection already has the most room possible"));
    }
    col.capacity += added;
    let details = serde_json::json!({ "added": added, "capacity": col.capacity });
    let m = NftMutations { collection: Some(col), ..Default::default() };
    Ok(finish(symbol, m, ("nft.capacity_added", details)))
}

/// A lock-fee transfer: reserve a listed NFT for the payer and fix every amount they must pay.
pub(crate) fn execute_lock(
    w: &WriteTransaction,
    block_num: u64,
    tr: &L1TransferOp,
    symbol: &Symbol,
    id: u64,
    price: u128,
    rent_blocks: Option<u64>,
) -> Result<(NftMutations, NftEvent), EngineError> {
    if tr.to != CLAIM_FEE_ACCOUNT {
        return Err(rejected("lock fee must be sent to @hive-swap-fees"));
    }
    let mut nft = read_nft(w, symbol.as_str(), id)?;
    let listing = nft.open_listing(block_num).ok_or_else(|| rejected("NFT is not listed"))?;
    if listing.price_hive != price || listing.rent_blocks != rent_blocks {
        return Err(rejected("listing has a different price or terms"));
    }
    if listing.expiry_block < block_num.saturating_add(MIN_CLAIM_REMAINING_ORDER_BLOCKS) {
        return Err(rejected("listing too close to expiry to lock"));
    }
    if nft.active_lock(block_num).is_some() {
        return Err(rejected("another buyer is paying for this NFT"));
    }
    // An account name that no op accepts could never move what it bought.
    if tr.from == nft.owner || tr.from == CLAIM_FEE_ACCOUNT || AccountName::parse(&tr.from).is_err() {
        return Err(rejected("this account cannot buy or rent this NFT"));
    }
    if tr.amount_raw < required_claim_burn_for_block(price, block_num)? {
        return Err(rejected("insufficient HIVE lock fee"));
    }

    let col = read_collection_w(w, symbol.as_str())?.ok_or_else(|| rejected("collection not found"))?;
    let fee = compute_bps_ceil(price, NFT_SALE_FEE_BPS)?;
    let no_royalty = [tr.from.as_str(), nft.owner.as_str(), NULL_ACCOUNT].contains(&col.issuer.as_str());
    let royalty = if no_royalty { 0 } else { compute_bps_floor(price, col.royalty_bps)? };
    let lock = NftLock {
        buyer: tr.from.clone(),
        expires_block: block_num.saturating_add(CLAIM_WINDOW_BLOCKS),
        seller_amount: price.checked_sub(fee + royalty).ok_or(ProtocolError::Overflow)?,
        royalty,
        royalty_to: (royalty > 0).then_some(col.issuer),
        fee,
    };
    let details = serde_json::json!({
        "id": id,
        "seller": nft.owner,
        "price_hive": price.to_string(),
        "seller_amount": lock.seller_amount.to_string(),
        "royalty": lock.royalty.to_string(),
        "royalty_to": lock.royalty_to,
        "fee": lock.fee.to_string(),
        "rent_blocks": rent_blocks,
        "expires_block": lock.expires_block,
    });
    nft.lock = Some(lock);
    let mut m = NftMutations::default();
    m.nfts.insert(id, Some(nft));
    Ok(finish(symbol, m, ("nft.locked", details)))
}

/// The seller's part of a payment: deliver the NFT if `tx_ops`, the operations of the same Hive
/// transaction, also hold the fee and any royalty. This transfer is number `op_index` of them. Also returns
/// the price if this was a sale.
pub(crate) fn execute_fill(
    w: &WriteTransaction,
    block_num: u64,
    tr: &L1TransferOp,
    tx_ops: &[HiveOperation],
    op_index: usize,
    symbol: &Symbol,
    id: u64,
) -> Result<(NftMutations, NftEvent, Option<u128>), EngineError> {
    let mut nft = read_nft(w, symbol.as_str(), id)?;
    let still_listed = nft.open_listing(block_num).is_some();
    let in_time = nft.active_lock(block_num).is_some();
    let lock = nft.lock.take().filter(|l| l.buyer == tr.from).ok_or_else(|| rejected("NFT is not locked by the payer"))?;
    let listing = nft.listing.take().filter(|_| in_time || still_listed).ok_or_else(|| rejected("lock and listing expired"))?;
    if tr.to != nft.owner || tr.amount_raw < lock.seller_amount {
        return Err(rejected("wrong seller or amount"));
    }
    let payments = |part| {
        let want = L1MemoAction::NftPay { part, symbol: symbol.clone(), id };
        tx_ops.iter().enumerate().filter_map(move |(i, op)| match op {
            HiveOperation::Transfer(t)
                if t.asset == L1Asset::Hive && t.from == tr.from
                    && parse_l1_memo_canonical(&t.memo).as_ref() == Some(&want) => Some((i, t)),
            _ => None,
        })
    };
    // One fee and royalty pay for one sale, also if the NFT is listed again within the transaction.
    if payments(NftPayPart::Seller).any(|(i, _)| i < op_index) {
        return Err(rejected("a transaction can pay for the same NFT only once"));
    }
    let paid = |part, to: &str, amount| payments(part).any(|(_, t)| t.to == to && t.amount_raw >= amount);
    // Half of the fee may go to the site where the sale is made. An odd unit belongs to the protocol.
    let half = lock.fee / 2;
    let partner = payments(NftPayPart::Partner).map(|(_, t)| t).find(|t| half > 0 && t.amount_raw >= half && t.to != tr.from);
    let partner_fee = if partner.is_some() { half } else { 0 };
    if !paid(NftPayPart::Fee, CLAIM_FEE_ACCOUNT, lock.fee - partner_fee) {
        return Err(rejected("protocol fee missing from the transaction"));
    }
    if lock.royalty_to.as_deref().is_some_and(|to| !paid(NftPayPart::Royalty, to, lock.royalty)) {
        return Err(rejected("royalty missing from the transaction"));
    }

    let mut details = serde_json::json!({
        "id": id,
        "seller": nft.owner,
        "price_hive": listing.price_hive.to_string(),
        "royalty": lock.royalty.to_string(),
        "royalty_to": lock.royalty_to,
        "fee": lock.fee.to_string(),
        "partner_fee": partner_fee.to_string(),
        "partner_fee_to": partner.map(|t| &t.to),
    });
    let (kind, sale_price) = if let Some(blocks) = listing.rent_blocks {
        let until_block = block_num.saturating_add(blocks);
        details["until_block"] = serde_json::json!(until_block);
        nft.rental = Some(NftRental { renter: lock.buyer, until_block: Some(until_block) });
        ("nft.rented", None)
    } else {
        nft.owner = lock.buyer;
        nft.rental = None;
        ("nft.sold", Some(listing.price_hive))
    };
    let mut m = NftMutations::default();
    m.nfts.insert(id, Some(nft));
    let (m, event) = finish(symbol, m, (kind, details));
    Ok((m, event, sale_price))
}

const RECORD_SUM_KEY: &str = "nft_record_sum";
const RECORD_SUM_BYTES: usize = 2_048;

/// Running total of every stored type and NFT (LtHash: 1,024 numbers of 16 bits, SPEC.md section 5.7).
/// Records are added and taken away as they change, so a checkpoint never has to read them all.
struct RecordSum([u16; RECORD_SUM_BYTES / 2]);

impl RecordSum {
    fn change(&mut self, table: &str, symbol: &str, id: u64, record: &[u8], apply: fn(u16, u16) -> u16) {
        let mut h = blake3::Hasher::new();
        for field in [b"hivedex:nft-record:v1", table.as_bytes(), symbol.as_bytes(), &id.to_be_bytes(), record] {
            hash_framed(&mut h, field);
        }
        let mut element = [0u8; RECORD_SUM_BYTES];
        h.finalize_xof().fill(&mut element);
        for (n, pair) in self.0.iter_mut().zip(element.as_chunks::<2>().0) {
            *n = apply(*n, u16::from_le_bytes(*pair));
        }
    }

    fn add(&mut self, table: &str, symbol: &str, id: u64, record: &[u8]) {
        self.change(table, symbol, id, record, u16::wrapping_add);
    }

    fn remove(&mut self, table: &str, symbol: &str, id: u64, record: &[u8]) {
        self.change(table, symbol, id, record, u16::wrapping_sub);
    }
}

/// The running total as stored: little-endian numbers, all zero while there are no records.
pub(crate) fn read_record_sum(
    meta: &impl ReadableTable<&'static str, &'static [u8]>,
) -> Result<[u8; RECORD_SUM_BYTES], EngineError> {
    match meta.get(RECORD_SUM_KEY)? {
        Some(v) => v.value().try_into().map_err(|_| EngineError::Storage("corrupt NFT record total".into())),
        None => Ok([0; RECORD_SUM_BYTES]),
    }
}

fn connected_accounts(nft: &NftRecord) -> impl Iterator<Item = (&str, NftRole)> {
    let buyer = nft.lock.as_ref().map(|l| (l.buyer.as_str(), NftRole::Buyer));
    let renter = nft.rental.as_ref().map(|r| (r.renter.as_str(), NftRole::Renter));
    std::iter::once((nft.owner.as_str(), NftRole::Owner)).chain(buyer).chain(renter)
}

/// `(is_rent, price)`. Prices are at most `MAX_NFT_PRICE_RAW`, so they fit in `u64`.
/// Whether it is a rental, the price and the expiry block.
fn listing_entry(nft: &NftRecord) -> Result<Option<(bool, u64, u64)>, EngineError> {
    let Some(l) = &nft.listing else { return Ok(None) };
    Ok(Some((l.rent_blocks.is_some(), u64::try_from(l.price_hive).map_err(|_| ProtocolError::Overflow)?, l.expiry_block)))
}

/// Write an op's changes, and update the running total and local lookups with them.
pub(crate) fn apply(w: &WriteTransaction, m: &NftMutations) -> Result<(), EngineError> {
    let symbol = m.symbol.as_str();
    if let Some(col) = &m.collection {
        w.open_table(NFT_COLLECTIONS)?.insert(symbol, serde_json::to_vec(col).map_err(storage)?.as_slice())?;
    }
    if m.types.is_empty() && m.nfts.is_empty() {
        return Ok(());
    }

    let mut changes = w.open_table(NFT_CHANGES)?;
    let count = changes.get(symbol)?.map_or(0, |v| v.value());
    changes.insert(symbol, count + 1)?;

    let mut meta = w.open_table(META)?;
    let stored = read_record_sum(&meta)?;
    let mut sum = RecordSum(std::array::from_fn(|n| u16::from_le_bytes([stored[2 * n], stored[2 * n + 1]])));
    let mut types = w.open_table(NFT_TYPES)?;
    for (id, ty) in &m.types {
        let record = serde_json::to_vec(ty).map_err(storage)?;
        if let Some(old) = types.insert((symbol, *id), record.as_slice())? {
            sum.remove("nft_types", symbol, *id, old.value());
        }
        sum.add("nft_types", symbol, *id, &record);
    }
    let mut nfts = w.open_table(NFTS)?;
    let mut by_account = w.open_table(NFTS_BY_ACCOUNT)?;
    let mut by_price = w.open_table(NFTS_BY_PRICE)?;
    for (id, nft) in &m.nfts {
        let record = nft.as_ref().map(serde_json::to_vec).transpose().map_err(storage)?;
        let old = match &record {
            Some(record) => nfts.insert((symbol, *id), record.as_slice())?,
            None => nfts.remove((symbol, *id))?,
        };
        if let Some(old) = old {
            sum.remove("nfts", symbol, *id, old.value());
            let old: NftRecord = serde_json::from_slice(old.value()).map_err(storage)?;
            for (account, role) in connected_accounts(&old) {
                by_account.remove((account, role.as_str(), symbol, *id))?;
            }
            if let Some((is_rent, price, _)) = listing_entry(&old)? {
                by_price.remove((symbol, is_rent, price, *id))?;
            }
        }
        if let Some(nft) = nft {
            for (account, role) in connected_accounts(nft) {
                by_account.insert((account, role.as_str(), symbol, *id), ())?;
            }
            if let Some((is_rent, price, expiry_block)) = listing_entry(nft)? {
                by_price.insert((symbol, is_rent, price, *id), expiry_block)?;
            }
        }
        if let Some(record) = &record {
            sum.add("nfts", symbol, *id, record);
        }
    }
    let bytes: Vec<u8> = sum.0.iter().flat_map(|n| n.to_le_bytes()).collect();
    meta.insert(RECORD_SUM_KEY, bytes.as_slice())?;
    Ok(())
}
