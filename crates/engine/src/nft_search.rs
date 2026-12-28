//! Marketplace search over one collection: trait counts, rarity ranks, filters and sorting. Not part of
//! consensus. Trait filters and ranks need every NFT, so a collection is read once and kept until one of its
//! NFTs changes.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hivedex_protocol::nft_stats;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::executor::{read_synced_block, Engine, EngineError};
use crate::nft::decode;
use crate::nft_query::{decode_bytes, view, NftOffer, NftView, Types};
use crate::state::*;
use crate::store::*;

/// A text stat with more different values than this, or a longer value, is a name or a note, not a trait.
const MAX_TRAIT_VALUES: usize = 200;
const MAX_TRAIT_VALUE_BYTES: usize = 64;
/// Traits in the summary, those on most NFTs first, and the values they may have together.
const MAX_TRAITS: usize = 50;
const MAX_SUMMARY_VALUES: usize = 2_000;
/// Creators choose what goes in stats, so only this many different names of a collection count, the first by NFT
/// number, and fewer in a large collection.
const MAX_STAT_NAMES: usize = 200;
const MAX_STATS: usize = 16_000_000;
/// Memory for collections that are ready to search. The latest one is kept whatever its size.
const MAX_INDEX_BYTES: usize = 100 << 20;
/// A collection that takes a noticeable time to read is not read again for every change but kept for ten times as
/// long as reading it took (a minute or two for 1,000,000 NFTs).
const SLOW_READ: Duration = Duration::from_millis(100);
const SLOW_READ_KEEP: u32 = 10;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NftTraitFilter {
    pub name: String,
    /// Any of these values; `true` and `false` as text.
    #[serde(default)]
    pub any: Vec<String>,
    /// Bounds for a number, both included.
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NftSort {
    /// Cheapest first; NFTs that are not offered come last.
    #[default]
    Price,
    PriceDesc,
    Rarest,
    /// Latest offers first.
    Recent,
    /// Latest minted first.
    Newest,
    Id,
    /// By a number stat; NFTs without it are left out.
    Stat { name: String, desc: bool },
}

impl NftSort {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "price" => Self::Price,
            "price_desc" => Self::PriceDesc,
            "rarest" => Self::Rarest,
            "recent" => Self::Recent,
            "newest" => Self::Newest,
            "id" => Self::Id,
            _ => {
                let (kind, name) = s.split_once(':').filter(|(_, name)| !name.is_empty())?;
                let desc = match kind {
                    "stat" => false,
                    "stat_desc" => true,
                    _ => return None,
                };
                Self::Stat { name: name.to_string(), desc }
            }
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct NftSearch {
    pub listed: Option<NftOffer>,
    pub type_id: Option<u64>,
    /// Any of these; all when empty.
    pub rarities: Vec<String>,
    /// Part of the type's name in any case, or an NFT's number.
    pub text: Option<String>,
    pub min_price: Option<u64>,
    pub max_price: Option<u64>,
    pub traits: Vec<NftTraitFilter>,
    pub sort: NftSort,
}

impl NftSearch {
    /// Only NFTs with an open offer can match.
    fn priced(&self) -> bool {
        self.listed.is_some() || self.min_price.is_some() || self.max_price.is_some()
    }

    fn in_price_range(&self, price: u128) -> bool {
        self.min_price.is_none_or(|min| price >= min.into()) && self.max_price.is_none_or(|max| price <= max.into())
    }
}

/// An NFT with its place in the collection, 1 being the rarest. NFTs that are alike share a place.
#[derive(Debug, Clone, Serialize)]
pub struct NftRanked {
    #[serde(flatten)]
    pub nft: NftView,
    pub rank: u32,
}

#[derive(Debug, Clone)]
pub struct NftSearchPage {
    pub items: Vec<NftRanked>,
    /// Matches on all pages.
    pub total: usize,
    pub next: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NftTraitValue {
    pub value: String,
    pub count: u64,
    pub for_sale: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NftTrait {
    pub name: String,
    pub count: u64,
    /// The most common first; empty for a number.
    pub values: Vec<NftTraitValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NftTraits {
    pub total: u64,
    pub owners: u64,
    pub for_sale: u64,
    pub for_rent: u64,
    pub rarities: Vec<NftTraitValue>,
    pub traits: Vec<NftTrait>,
}

/// A stat's value, with texts as numbers from `Index::words`.
#[derive(Clone, Copy, PartialEq)]
enum Stat {
    Text(u32),
    Number(f64),
}

/// A name from `Index::words` and its value in 12 bytes, as a full collection has millions of them. The name's
/// top bit is set for a number.
#[derive(Clone, Copy)]
struct Packed(u32, [u8; 8]);

const IS_NUMBER: u32 = 1 << 31;

impl Packed {
    fn new(name: u32, value: Stat) -> Self {
        match value {
            Stat::Text(v) => Self(name, u64::from(v).to_le_bytes()),
            Stat::Number(n) => Self(name | IS_NUMBER, n.to_le_bytes()),
        }
    }

    fn name(self) -> u32 {
        self.0 & !IS_NUMBER
    }

    fn value(self) -> Stat {
        if self.0 & IS_NUMBER == 0 {
            Stat::Text(u64::from_le_bytes(self.1) as u32)
        } else {
            Stat::Number(f64::from_le_bytes(self.1))
        }
    }
}

struct Offer {
    price: u64,
    rent: bool,
    expiry_block: u64,
    listed_block: u64,
}

struct Row {
    id: u64,
    type_id: u64,
    minted_block: u64,
    owner: u32,
    rank: u32,
    offer: Option<Box<Offer>>,
    stats: Box<[Packed]>,
}

/// One collection as it was at `version`.
struct Index {
    version: u64,
    read_at: Instant,
    read_in: Duration,
    /// About how much memory it takes.
    bytes: usize,
    /// Name and rarity.
    types: HashMap<u64, (String, String)>,
    words: HashMap<String, u32>,
    rows: Vec<Row>,
}

/// Read collections, the most recently used last.
#[derive(Default)]
pub(crate) struct NftIndexes {
    ready: Mutex<Vec<(String, Arc<Index>)>>,
    /// Held while reading one, so that visitors arriving together cause a single read.
    building: Mutex<()>,
}

impl NftIndexes {
    fn get(&self, symbol: &str, version: u64) -> Option<Arc<Index>> {
        let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        let at = ready.iter().position(|(s, i)| {
            // A newer one than asked for will do: this visitor started just before the last block.
            s == symbol
                && (i.version >= version || i.read_in > SLOW_READ && i.read_at.elapsed() < i.read_in * SLOW_READ_KEEP)
        })?;
        let found = ready.remove(at);
        let index = Arc::clone(&found.1);
        ready.push(found);
        Some(index)
    }

    /// Forget the old one before the new one is read, so that both never take memory at once.
    fn drop_old(&self, symbol: &str) {
        self.ready.lock().unwrap_or_else(|e| e.into_inner()).retain(|(s, _)| s != symbol);
    }

    fn put(&self, symbol: &str, index: Arc<Index>) {
        let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        ready.push((symbol.to_string(), index));
        let mut bytes: usize = ready.iter().map(|(_, i)| i.bytes).sum();
        while ready.len() > 1 && bytes > MAX_INDEX_BYTES {
            bytes -= ready.remove(0).1.bytes;
        }
    }
}

impl Row {
    /// The price asked now for this kind of offer.
    fn offer(&self, kind: NftOffer, next_block: u64) -> Option<&Offer> {
        self.offer.as_deref().filter(|o| next_block < o.expiry_block && o.rent == (kind == NftOffer::Rent))
    }

    fn stat(&self, name: u32) -> Option<Stat> {
        self.stats.iter().find(|s| s.name() == name).map(|s| s.value())
    }

    fn number(&self, name: u32) -> Option<f64> {
        match self.stat(name)? {
            Stat::Number(n) => Some(n),
            Stat::Text(_) => None,
        }
    }
}

/// Text stats with few enough different values to be traits: how many NFTs have each value.
fn text_traits(rows: &[Row]) -> HashMap<u32, HashMap<u32, u64>> {
    let mut traits: HashMap<u32, HashMap<u32, u64>> = HashMap::new();
    for stat in rows.iter().flat_map(|r| r.stats.iter()) {
        if let Stat::Text(value) = stat.value() {
            let values = traits.entry(stat.name()).or_default();
            // One more than allowed is enough to know it is not a trait.
            if values.len() <= MAX_TRAIT_VALUES || values.contains_key(&value) {
                *values.entry(value).or_default() += 1;
            }
        }
    }
    traits.retain(|_, values| values.len() <= MAX_TRAIT_VALUES);
    traits
}

/// Places by the OpenRarity method: the sum of `-log2(share of the collection)` over an NFT's type and traits,
/// where not having a trait counts as a value of its own. NFTs with the most one-of-a-kind values come first.
fn rank(rows: &mut [Row]) {
    let total = rows.len() as f64;
    let rare = |count: u64| -(count as f64 / total).log2();
    let mut types: HashMap<u64, u64> = HashMap::new();
    for row in rows.iter() {
        *types.entry(row.type_id).or_default() += 1;
    }
    // What a value adds compared with not having the trait, so each NFT only costs its own stats.
    let mut adds: HashMap<(u32, u32), (f64, u64)> = HashMap::new();
    for (name, values) in text_traits(rows) {
        let without = rows.len() as u64 - values.values().sum::<u64>();
        let base = if without == 0 { 0.0 } else { rare(without) };
        adds.extend(values.into_iter().map(|(value, count)| ((name, value), (rare(count) - base, count))));
    }
    let mut order: Vec<(u32, f64, usize)> = rows
        .iter()
        .enumerate()
        .map(|(at, row)| {
            let of_type = types[&row.type_id];
            let (mut unique, mut score) = (u32::from(of_type == 1), rare(of_type));
            // `stats` are in one order for all, so equal NFTs get exactly equal scores.
            for stat in row.stats.iter() {
                if let Stat::Text(value) = stat.value() {
                    if let Some((add, count)) = adds.get(&(stat.name(), value)) {
                        score += add;
                        unique += u32::from(*count == 1);
                    }
                }
            }
            (unique, score, at)
        })
        .collect();
    order.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
    let mut place = 0;
    for i in 0..order.len() {
        if i == 0 || (order[i].0, order[i].1) != (order[i - 1].0, order[i - 1].1) {
            place = i as u32 + 1;
        }
        rows[order[i].2].rank = place;
    }
}

fn word(words: &mut HashMap<String, u32>, text: String) -> u32 {
    let next = words.len() as u32;
    *words.entry(text).or_insert(next)
}

/// What `read_index` remembers of the names and texts in a collection's stats.
#[derive(Default)]
struct Words {
    ids: HashMap<String, u32>,
    /// Text values of each stat name that counts, at most one more than a trait may have.
    values: HashMap<u32, HashSet<u32>>,
}

impl Words {
    /// `None` if this stat does not count.
    fn pack(&mut self, name: String, value: Value, max_names: usize) -> Option<Packed> {
        let value = match value {
            Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
            Value::String(s) if s.len() > MAX_TRAIT_VALUE_BYTES => return None,
            Value::String(s) => Err(s),
            other => Err(other.to_string()),
        };
        let known = self.ids.get(&name).copied().filter(|id| self.values.contains_key(id));
        if known.is_none() && self.values.len() >= max_names {
            return None;
        }
        let name = word(&mut self.ids, name);
        let values = self.values.entry(name).or_default();
        let value = match value {
            Ok(n) => Stat::Number(n),
            Err(text) => {
                if values.len() > MAX_TRAIT_VALUES && !self.ids.get(&text).is_some_and(|id| values.contains(id)) {
                    return None;
                }
                let id = word(&mut self.ids, text);
                values.insert(id);
                Stat::Text(id)
            }
        };
        Some(Packed::new(name, value))
    }
}

fn read_index(r: &redb::ReadTransaction, symbol: &str, version: u64, nfts: u64) -> Result<Index, EngineError> {
    let started = Instant::now();
    let mut types = HashMap::new();
    for entry in r.open_table(NFT_TYPES)?.range((symbol, 0)..=(symbol, u64::MAX))? {
        let (k, v) = entry?;
        let ty: NftTypeRecord = decode_bytes(v.value())?;
        types.insert(k.value().1, (ty.name, ty.rarity));
    }
    let max_names = MAX_STAT_NAMES.min(MAX_STATS / nfts.max(1) as usize);
    let (mut words, mut owners, mut rows) = (Words::default(), HashMap::new(), vec![]);
    for entry in r.open_table(NFTS)?.range((symbol, 0)..=(symbol, u64::MAX))? {
        let (k, v) = entry?;
        let nft: NftRecord = decode_bytes(v.value())?;
        let mut stats: Vec<Packed> = nft_stats(&nft.props)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(name, value)| words.pack(name, value, max_names))
            .collect();
        stats.sort_unstable_by_key(|s| s.name());
        rows.push(Row {
            id: k.value().1,
            type_id: nft.type_id,
            minted_block: nft.minted_block,
            owner: word(&mut owners, nft.owner),
            rank: 0,
            offer: match nft.listing {
                Some(l) => Some(Box::new(Offer {
                    price: u64::try_from(l.price_hive).map_err(|e| EngineError::Storage(e.to_string()))?,
                    rent: l.rent_blocks.is_some(),
                    expiry_block: l.expiry_block,
                    listed_block: l.listed_block,
                })),
                None => None,
            },
            stats: stats.into_boxed_slice(),
        });
    }
    drop(owners);
    rank(&mut rows);
    let words = words.ids;
    let heap = 16; // what every separate piece of memory takes on top of its contents
    let texts = words.keys().map(String::len).chain(types.values().map(|(name, rarity)| name.len() + rarity.len() + heap));
    let bytes = rows.iter().map(|row| {
        size_of::<Row>() + size_of_val(&*row.stats) + heap + row.offer.as_ref().map_or(0, |o| size_of_val(&**o) + heap)
    });
    let bytes = texts.map(|len| len + heap + 64).chain(bytes).sum();
    Ok(Index { version, read_at: Instant::now(), read_in: started.elapsed(), bytes, types, words, rows })
}

/// A trait filter with its texts looked up. A text no NFT has matches nothing.
struct TraitTest {
    name: Option<u32>,
    any: Option<HashSet<u32>>,
    min: Option<f64>,
    max: Option<f64>,
}

impl TraitTest {
    fn new(index: &Index, f: &NftTraitFilter) -> Self {
        Self {
            name: index.words.get(&f.name).copied(),
            any: (!f.any.is_empty()).then(|| f.any.iter().filter_map(|v| index.words.get(v).copied()).collect()),
            min: f.min,
            max: f.max,
        }
    }

    fn passes(&self, row: &Row) -> bool {
        match self.name.and_then(|name| row.stat(name)) {
            None => false,
            Some(Stat::Text(v)) => self.min.is_none() && self.max.is_none() && self.any.as_ref().is_none_or(|any| any.contains(&v)),
            Some(Stat::Number(n)) => self.any.is_none() && self.min.is_none_or(|min| n >= min) && self.max.is_none_or(|max| n <= max),
        }
    }
}

impl Index {
    fn search(&self, q: &NftSearch, next_block: u64) -> Vec<&Row> {
        let kind = q.listed.unwrap_or(NftOffer::Sale);
        let id = q.text.as_ref().and_then(|t| t.trim_start_matches('#').parse::<u64>().ok());
        let text = q.text.as_ref().map(|t| t.to_lowercase());
        let types: HashSet<u64> = self
            .types
            .iter()
            .filter(|(t, ty)| q.type_id.is_none_or(|want| want == **t) && (q.rarities.is_empty() || q.rarities.contains(&ty.1)))
            .map(|(t, _)| *t)
            .collect();
        let named: HashSet<u64> = match &text {
            Some(text) => self.types.iter().filter(|(_, ty)| ty.0.to_lowercase().contains(text)).map(|(t, _)| *t).collect(),
            None => HashSet::new(),
        };
        let traits: Vec<TraitTest> = q.traits.iter().map(|f| TraitTest::new(self, f)).collect();
        let stat = match &q.sort {
            NftSort::Stat { name, .. } => Some(self.words.get(name).copied()),
            _ => None,
        };
        let priced = q.priced();
        self.rows
            .iter()
            .filter(|row| {
                types.contains(&row.type_id)
                    && (!priced
                        || row.offer(kind, next_block).is_some_and(|o| q.in_price_range(o.price.into())))
                    && (text.is_none() || named.contains(&row.type_id) || id == Some(row.id))
                    && stat.is_none_or(|name| name.is_some_and(|name| row.number(name).is_some()))
                    && traits.iter().all(|t| t.passes(row))
            })
            .collect()
    }

    fn compare(&self, q: &NftSearch, next_block: u64) -> impl Fn(&&Row, &&Row) -> Ordering {
        let kind = q.listed.unwrap_or(NftOffer::Sale);
        let sort = q.sort.clone();
        let stat = match &sort {
            NftSort::Stat { name, .. } => self.words.get(name).copied().unwrap_or(u32::MAX),
            _ => u32::MAX,
        };
        // NFTs that are not offered come last in both directions.
        let offered = move |a: &Row, b: &Row, by: fn(&Offer, &Offer) -> Ordering| {
            match (a.offer(kind, next_block), b.offer(kind, next_block)) {
                (Some(a), Some(b)) => by(a, b),
                (a, b) => b.is_some().cmp(&a.is_some()),
            }
        };
        move |a, b| {
            let first = match &sort {
                NftSort::Price => offered(a, b, |a, b| a.price.cmp(&b.price)),
                NftSort::PriceDesc => offered(a, b, |a, b| b.price.cmp(&a.price)),
                NftSort::Recent => offered(a, b, |a, b| b.listed_block.cmp(&a.listed_block)),
                NftSort::Rarest => a.rank.cmp(&b.rank),
                NftSort::Newest => b.minted_block.cmp(&a.minted_block).then(b.id.cmp(&a.id)),
                NftSort::Id => Ordering::Equal,
                NftSort::Stat { desc, .. } => {
                    let (a, b) = (a.number(stat).unwrap_or(0.0), b.number(stat).unwrap_or(0.0));
                    if *desc { b.total_cmp(&a) } else { a.total_cmp(&b) }
                }
            };
            first.then(a.id.cmp(&b.id))
        }
    }

    fn traits(&self, next_block: u64) -> NftTraits {
        let for_sale = |row: &Row| row.offer(NftOffer::Sale, next_block).is_some();
        let names: HashMap<u32, &String> = self.words.iter().map(|(text, n)| (*n, text)).collect();
        let mut rarities: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
        let mut on_sale: HashMap<(u32, u32), u64> = HashMap::new();
        let mut numbers: HashMap<u32, (u64, f64, f64)> = HashMap::new();
        for row in &self.rows {
            let sale = u64::from(for_sale(row));
            if let Some(ty) = self.types.get(&row.type_id).filter(|ty| !ty.1.is_empty()) {
                let r = rarities.entry(&ty.1).or_default();
                *r = (r.0 + 1, r.1 + sale);
            }
            for stat in row.stats.iter() {
                match stat.value() {
                    Stat::Text(value) if sale == 1 => *on_sale.entry((stat.name(), value)).or_default() += 1,
                    Stat::Text(_) => {}
                    Stat::Number(n) => {
                        let s = numbers.entry(stat.name()).or_insert((0, n, n));
                        *s = (s.0 + 1, s.1.min(n), s.2.max(n));
                    }
                }
            }
        }
        let sorted = |mut values: Vec<NftTraitValue>| {
            values.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
            values
        };
        let mut traits: HashMap<u32, NftTrait> = HashMap::new();
        for (name, values) in text_traits(&self.rows) {
            traits.insert(name, NftTrait {
                name: names[&name].clone(),
                count: values.values().sum(),
                values: sorted(values.into_iter().map(|(value, count)| NftTraitValue {
                    value: names[&value].clone(), count, for_sale: on_sale.get(&(name, value)).copied().unwrap_or(0),
                }).collect()),
                min: None,
                max: None,
            });
        }
        for (name, (count, min, max)) in numbers {
            let t = traits.entry(name).or_insert_with(|| NftTrait {
                name: names[&name].clone(), count: 0, values: vec![], min: None, max: None,
            });
            t.count += count;
            (t.min, t.max) = (Some(min), Some(max));
        }
        let mut traits: Vec<NftTrait> = traits.into_values().collect();
        traits.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
        traits.truncate(MAX_TRAITS);
        let mut left = MAX_SUMMARY_VALUES;
        traits.retain(|t| match left.checked_sub(t.values.len()) {
            Some(rest) => {
                left = rest;
                true
            }
            None => false,
        });
        let mut rarities = sorted(rarities.into_iter().map(|(value, (count, for_sale))| NftTraitValue {
            value: value.to_string(), count, for_sale,
        }).collect());
        rarities.truncate(MAX_TRAIT_VALUES);
        NftTraits {
            total: self.rows.len() as u64,
            owners: self.rows.iter().map(|r| r.owner).collect::<HashSet<_>>().len() as u64,
            for_sale: self.rows.iter().filter(|r| for_sale(r)).count() as u64,
            for_rent: self.rows.iter().filter(|r| r.offer(NftOffer::Rent, next_block).is_some()).count() as u64,
            rarities,
            traits,
        }
    }
}

impl Engine {
    fn nft_index(&self, r: &redb::ReadTransaction, symbol: &str) -> Result<Option<Arc<Index>>, EngineError> {
        let Some(collection) = decode::<NftCollectionRecord>(r.open_table(NFT_COLLECTIONS)?.get(symbol)?)? else {
            return Ok(None);
        };
        let version = r.open_table(NFT_CHANGES)?.get(symbol)?.map_or(0, |v| v.value());
        if let Some(index) = self.nft_indexes.get(symbol, version) {
            return Ok(Some(index));
        }
        let _building = self.nft_indexes.building.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = self.nft_indexes.get(symbol, version) {
            return Ok(Some(index));
        }
        self.nft_indexes.drop_old(symbol);
        let index = Arc::new(read_index(r, symbol, version, collection.used)?);
        self.nft_indexes.put(symbol, Arc::clone(&index));
        Ok(Some(index))
    }

    /// One page of matches, starting at match number `offset`. `None` if there is no such collection.
    pub fn search_nfts(
        &self,
        symbol: &str,
        q: &NftSearch,
        offset: usize,
        limit: usize,
    ) -> Result<Option<NftSearchPage>, EngineError> {
        let r = self.begin_read()?;
        let Some(index) = self.nft_index(&r, symbol)? else {
            return Ok(None);
        };
        let next_block = read_synced_block(&r)? + 1;
        let kind = q.listed.unwrap_or(NftOffer::Sale);
        let mut found = index.search(q, next_block);
        let total = found.len();
        if offset >= total {
            return Ok(Some(NftSearchPage { items: vec![], total, next: None }));
        }
        let end = offset.saturating_add(limit).min(total);
        let compare = index.compare(q, next_block);
        // Only this page and the ones before it need to be in order.
        if end > 0 && end < total {
            found.select_nth_unstable_by(end - 1, &compare);
        }
        found[..end].sort_unstable_by(&compare);
        let mut types = Types::new(&r);
        let nfts = r.open_table(NFTS)?;
        let mut items = vec![];
        for row in &found[offset.min(end)..end] {
            // A large collection may have changed since it was read: show the NFT as it is now, or not at all.
            let Some(nft) = decode::<NftRecord>(nfts.get((symbol, row.id))?)? else { continue };
            let offer = nft.open_listing(next_block).filter(|l| l.rent_blocks.is_some() == (kind == NftOffer::Rent));
            if q.priced() && !offer.is_some_and(|l| q.in_price_range(l.price_hive)) {
                continue;
            }
            let ty = types.get(symbol, nft.type_id)?;
            items.push(NftRanked { nft: view(symbol, row.id, nft, ty, next_block), rank: row.rank });
        }
        Ok(Some(NftSearchPage { items, total, next: (end < total).then_some(end) }))
    }

    /// Everything a collection page offers as a filter, with counts. `None` if there is no such collection.
    pub fn nft_traits(&self, symbol: &str) -> Result<Option<NftTraits>, EngineError> {
        let r = self.begin_read()?;
        let Some(index) = self.nft_index(&r, symbol)? else {
            return Ok(None);
        };
        Ok(Some(index.traits(read_synced_block(&r)? + 1)))
    }
}
