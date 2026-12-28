//! Read-only NFT queries for the API. Nothing here is part of consensus.
//!
//! Listings, locks and rentals are shown only while they would still count in the next block, so a
//! reader never has to compare block numbers. Answers carry no block number of their own: readers compare
//! them between nodes, which are often a block apart.

use std::collections::{BTreeSet, HashMap};
use std::ops::Bound::{Excluded, Unbounded};

use hivedex_protocol::{nft_stats, u128_str};
use redb::ReadTransaction;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::executor::{read_synced_block, Engine, EngineError};
use crate::nft::decode;
use crate::state::*;
use crate::store::*;

/// Rows one request may read. A page that hits this is short but still has a `next_cursor`.
const MAX_ROWS_PER_PAGE: usize = 5_000;
/// Listings read to find a floor price. More expired ones than this at the low end hide it.
const MAX_FLOOR_ROWS: usize = 500;

/// `(price, id)`; the price is `0` in id order.
pub type NftCursor = (u64, u64);

/// How an account is connected to an NFT. `as_str` is the key in `NFTS_BY_ACCOUNT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NftRole {
    Owner,
    /// Holds a lock and still has to pay.
    Buyer,
    Renter,
}

impl NftRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Buyer => "buyer",
            Self::Renter => "renter",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NftOffer {
    Sale,
    Rent,
}

#[derive(Debug, Clone, Default)]
pub struct NftFilter {
    pub type_id: Option<u64>,
    pub rarity: Option<String>,
    /// Only NFTs offered now, cheapest first.
    pub listed: Option<NftOffer>,
}

/// One page, read from a single state.
#[derive(Debug, Clone)]
pub struct NftPage<T, C> {
    pub items: Vec<T>,
    pub next: Option<C>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NftCollectionView {
    #[serde(flatten)]
    pub collection: NftCollectionRecord,
    /// Cheapest NFT for sale now.
    #[serde(serialize_with = "opt_u128")]
    pub floor_hive: Option<u128>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NftTypeView {
    #[serde(rename = "type")]
    pub type_id: u64,
    #[serde(flatten)]
    pub record: NftTypeRecord,
    pub pack_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NftAttribute {
    pub trait_type: String,
    pub value: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct NftView {
    pub symbol: String,
    pub id: u64,
    pub owner: String,
    #[serde(rename = "type")]
    pub type_id: u64,
    pub name: String,
    pub image: String,
    pub rarity: String,
    pub metadata_uri: String,
    pub is_pack: bool,
    pub props: String,
    /// `props` in the common NFT layout if it follows the stats standard (SPEC.md section 5.10).
    pub attributes: Option<Vec<NftAttribute>>,
    pub minted_block: u64,
    pub listing: Option<NftListing>,
    pub lock: Option<NftLock>,
    pub rental: Option<NftRental>,
}

fn opt_u128<S: serde::Serializer>(v: &Option<u128>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(v) => u128_str::serialize(v, s),
        None => s.serialize_none(),
    }
}

/// Types already read for this page.
pub(crate) struct Types<'a> {
    r: &'a ReadTransaction,
    seen: HashMap<(String, u64), NftTypeRecord>,
}

impl<'a> Types<'a> {
    pub(crate) fn new(r: &'a ReadTransaction) -> Self {
        Self { r, seen: HashMap::new() }
    }

    pub(crate) fn get(&mut self, symbol: &str, type_id: u64) -> Result<&NftTypeRecord, EngineError> {
        let key = (symbol.to_string(), type_id);
        if !self.seen.contains_key(&key) {
            let ty = decode(self.r.open_table(NFT_TYPES)?.get((symbol, type_id))?)?
                .ok_or_else(|| EngineError::Storage(format!("missing NFT type {symbol} {type_id}")))?;
            self.seen.insert(key.clone(), ty);
        }
        Ok(&self.seen[&key])
    }
}

pub(crate) fn view(symbol: &str, id: u64, nft: NftRecord, ty: &NftTypeRecord, next_block: u64) -> NftView {
    NftView {
        symbol: symbol.to_string(),
        id,
        type_id: nft.type_id,
        name: ty.name.clone(),
        image: ty.image.clone(),
        rarity: ty.rarity.clone(),
        metadata_uri: ty.metadata_uri.clone(),
        is_pack: ty.pack.is_some(),
        attributes: nft_stats(&nft.props)
            .map(|stats| stats.into_iter().map(|(trait_type, value)| NftAttribute { trait_type, value }).collect()),
        minted_block: nft.minted_block,
        listing: nft.open_listing(next_block).cloned(),
        lock: nft.active_lock(next_block).cloned(),
        rental: nft.active_rental(next_block).cloned(),
        owner: nft.owner,
        props: nft.props,
    }
}

fn floor(r: &ReadTransaction, symbol: &str, next_block: u64) -> Result<Option<u128>, EngineError> {
    let nfts = r.open_table(NFTS)?;
    for entry in r.open_table(NFTS_BY_PRICE)?.range((symbol, false, 0, 0)..=(symbol, false, u64::MAX, u64::MAX))?.take(MAX_FLOOR_ROWS) {
        let (_, _, price, id) = entry?.0.value();
        let nft: Option<NftRecord> = decode(nfts.get((symbol, id))?)?;
        if nft.is_some_and(|n| n.open_listing(next_block).is_some()) {
            return Ok(Some(u128::from(price)));
        }
    }
    Ok(None)
}

impl Engine {
    pub fn get_nft_collection(&self, symbol: &str) -> Result<Option<NftCollectionView>, EngineError> {
        let r = self.begin_read()?;
        let Some(collection) = decode(r.open_table(NFT_COLLECTIONS)?.get(symbol)?)? else {
            return Ok(None);
        };
        let floor_hive = floor(&r, symbol, read_synced_block(&r)? + 1)?;
        Ok(Some(NftCollectionView { collection, floor_hive }))
    }

    /// Collections in symbol order, after symbol `after`.
    pub fn list_nft_collections(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<NftPage<NftCollectionView, String>, EngineError> {
        let r = self.begin_read()?;
        let next_block = read_synced_block(&r)? + 1;
        let mut page = NftPage { items: vec![], next: None };
        for entry in r.open_table(NFT_COLLECTIONS)?.range::<&str>((Excluded(after.unwrap_or("")), Unbounded))? {
            let (k, v) = entry?;
            if page.items.len() == limit {
                page.next = page.items.last().map(|c: &NftCollectionView| c.collection.symbol.clone());
                break;
            }
            let floor_hive = floor(&r, k.value(), next_block)?;
            page.items.push(NftCollectionView { collection: decode_bytes(v.value())?, floor_hive });
        }
        Ok(page)
    }

    /// Types in the order added, after type `after`. `None` if there is no such collection.
    pub fn list_nft_types(
        &self,
        symbol: &str,
        after: u64,
        limit: usize,
    ) -> Result<Option<NftPage<NftTypeView, u64>>, EngineError> {
        let r = self.begin_read()?;
        if r.open_table(NFT_COLLECTIONS)?.get(symbol)?.is_none() {
            return Ok(None);
        }
        let mut page = NftPage { items: vec![], next: None };
        for entry in r.open_table(NFT_TYPES)?.range((Excluded((symbol, after)), Unbounded))? {
            let (k, v) = entry?;
            if k.value().0 != symbol {
                break;
            }
            if page.items.len() == limit {
                page.next = page.items.last().map(|t: &NftTypeView| t.type_id);
                break;
            }
            let record: NftTypeRecord = decode_bytes(v.value())?;
            page.items.push(NftTypeView { type_id: k.value().1, pack_only: record.pack_only(), record });
        }
        Ok(Some(page))
    }

    pub fn get_nft(&self, symbol: &str, id: u64) -> Result<Option<NftView>, EngineError> {
        let r = self.begin_read()?;
        let next_block = read_synced_block(&r)? + 1;
        let Some(nft) = decode::<NftRecord>(r.open_table(NFTS)?.get((symbol, id))?)? else {
            return Ok(None);
        };
        let mut types = Types::new(&r);
        let ty = types.get(symbol, nft.type_id)?;
        Ok(Some(view(symbol, id, nft, ty, next_block)))
    }

    /// These NFTs of a collection, in id order; ids that do not exist are left out. `None` if there is no such
    /// collection.
    pub fn get_nfts(&self, symbol: &str, ids: &BTreeSet<u64>) -> Result<Option<Vec<NftView>>, EngineError> {
        let r = self.begin_read()?;
        if r.open_table(NFT_COLLECTIONS)?.get(symbol)?.is_none() {
            return Ok(None);
        }
        let next_block = read_synced_block(&r)? + 1;
        let mut types = Types::new(&r);
        let nfts = r.open_table(NFTS)?;
        let mut items = vec![];
        for id in ids {
            if let Some(nft) = decode::<NftRecord>(nfts.get((symbol, *id))?)? {
                let ty = types.get(symbol, nft.type_id)?;
                items.push(view(symbol, *id, nft, ty, next_block));
            }
        }
        Ok(Some(items))
    }

    /// NFTs of a collection in id order, or cheapest first when `filter.listed` is set. `None` if there
    /// is no such collection.
    pub fn list_nfts(
        &self,
        symbol: &str,
        filter: &NftFilter,
        after: NftCursor,
        limit: usize,
    ) -> Result<Option<NftPage<NftView, NftCursor>>, EngineError> {
        let r = self.begin_read()?;
        if r.open_table(NFT_COLLECTIONS)?.get(symbol)?.is_none() {
            return Ok(None);
        }
        let next_block = read_synced_block(&r)? + 1;
        let mut types = Types::new(&r);
        let mut page = NftPage { items: vec![], next: None };
        // Returns false once the page is full.
        let mut consider = |key: NftCursor, nft: NftRecord, rows: usize| -> Result<bool, EngineError> {
            if page.items.len() == limit || rows == MAX_ROWS_PER_PAGE {
                return Ok(false);
            }
            page.next = Some(key);
            let offered = nft.open_listing(next_block).map(|l| if l.rent_blocks.is_some() { NftOffer::Rent } else { NftOffer::Sale });
            if filter.type_id.is_some_and(|t| t != nft.type_id) || (filter.listed.is_some() && filter.listed != offered) {
                return Ok(true);
            }
            let ty = types.get(symbol, nft.type_id)?;
            if filter.rarity.as_ref().is_none_or(|r| *r == ty.rarity) {
                page.items.push(view(symbol, key.1, nft, ty, next_block));
            }
            Ok(true)
        };

        let nfts = r.open_table(NFTS)?;
        let mut finished = true;
        if let Some(offer) = filter.listed {
            let rent = offer == NftOffer::Rent;
            let index = r.open_table(NFTS_BY_PRICE)?;
            let range = index.range((Excluded((symbol, rent, after.0, after.1)), Unbounded))?;
            for (rows, entry) in range.enumerate() {
                let (k, _) = entry?;
                let (sym, is_rent, price, id) = k.value();
                if sym != symbol || is_rent != rent {
                    break;
                }
                let nft = decode(nfts.get((symbol, id))?)?
                    .ok_or_else(|| EngineError::Storage(format!("listed NFT {symbol} {id} is missing")))?;
                if !consider((price, id), nft, rows)? {
                    finished = false;
                    break;
                }
            }
        } else {
            for (rows, entry) in nfts.range((Excluded((symbol, after.1)), Unbounded))?.enumerate() {
                let (k, v) = entry?;
                let (sym, id) = k.value();
                if sym != symbol {
                    break;
                }
                if !consider((0, id), decode_bytes(v.value())?, rows)? {
                    finished = false;
                    break;
                }
            }
        }
        if finished {
            page.next = None;
        }
        Ok(Some(page))
    }

    /// NFTs `account` owns, rents or is paying for, by symbol and id, after `(symbol, id)`.
    pub fn list_account_nfts(
        &self,
        account: &str,
        role: NftRole,
        symbol: Option<&str>,
        after: Option<(&str, u64)>,
        limit: usize,
    ) -> Result<NftPage<NftView, (String, u64)>, EngineError> {
        let r = self.begin_read()?;
        let next_block = read_synced_block(&r)? + 1;
        let mut types = Types::new(&r);
        let mut page = NftPage { items: vec![], next: None };
        let (from_symbol, from_id) = after.unwrap_or((symbol.unwrap_or(""), 0));
        let nfts = r.open_table(NFTS)?;
        let index = r.open_table(NFTS_BY_ACCOUNT)?;
        for (rows, entry) in index.range((Excluded((account, role.as_str(), from_symbol, from_id)), Unbounded))?.enumerate() {
            let (k, _) = entry?;
            let (acct, in_role, sym, id) = k.value();
            if acct != account || in_role != role.as_str() || symbol.is_some_and(|s| s != sym) {
                page.next = None;
                return Ok(page);
            }
            if page.items.len() == limit || rows == MAX_ROWS_PER_PAGE {
                return Ok(page);
            }
            page.next = Some((sym.to_string(), id));
            let nft: NftRecord = decode(nfts.get((sym, id))?)?
                .ok_or_else(|| EngineError::Storage(format!("indexed NFT {sym} {id} is missing")))?;
            let current = match role {
                NftRole::Owner => true,
                NftRole::Buyer => nft.active_lock(next_block).is_some(),
                NftRole::Renter => nft.active_rental(next_block).is_some(),
            };
            if current {
                let ty = types.get(sym, nft.type_id)?;
                page.items.push(view(sym, id, nft, ty, next_block));
            }
        }
        page.next = None;
        Ok(page)
    }
}

pub(crate) fn decode_bytes<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Result<T, EngineError> {
    serde_json::from_slice(raw).map_err(|e| EngineError::Storage(e.to_string()))
}
