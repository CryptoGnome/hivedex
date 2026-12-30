//! NFT op payloads and their validation (SPEC.md section 5).

use std::collections::BTreeSet;
use std::fmt;

use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::constants::*;
use crate::types::{
    has_unsafe_text_chars, is_combining_mark, is_invisible_format_char, validate_opt_memo, AccountName,
    ProtocolError, TokenMetadata,
};
use crate::ProtocolOp;

/// One entry of `nft.add_types`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NftTypeDef {
    pub name: String,
    pub image: String,
    #[serde(default)]
    pub rarity: String,
    #[serde(default)]
    pub metadata_uri: String,
    /// Copies that can ever be minted; unlimited when absent.
    #[serde(default)]
    pub max_supply: Option<u64>,
}

/// One entry of `nft.mint`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NftMintItem {
    pub to: AccountName,
    #[serde(rename = "type")]
    pub type_id: u64,
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub props: String,
}

/// One entry of `nft.set_props`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NftPropsItem {
    pub id: u64,
    pub props: String,
}

/// Where a picture or details file is: `ipfs://`, or `https://` on a server of the creator's choice. Only the
/// shape is checked; nodes never fetch the address.
pub fn validate_art_uri(uri: &str) -> Result<(), ProtocolError> {
    let Some(rest) = uri.strip_prefix("https://") else {
        return validate_ipfs_uri(uri);
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_ok = host.contains('.')
        && host.split('.').all(|label| !label.is_empty())
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
    let chars_ok = rest.bytes().all(|b| b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b));
    if uri.len() <= MAX_META_URL_BYTES && host_ok && chars_ok {
        Ok(())
    } else {
        Err(ProtocolError::InvalidPayload("not a valid https:// address of at most 256 bytes"))
    }
}

/// `ipfs://<cid>[/<path>]`.
fn validate_ipfs_uri(uri: &str) -> Result<(), ProtocolError> {
    let err = ProtocolError::InvalidPayload("must be an https:// address, or an ipfs:// address of at most 128 bytes");
    let Some(rest) = uri.strip_prefix("ipfs://").filter(|_| uri.len() <= MAX_IPFS_URI_BYTES) else {
        return Err(err);
    };
    let mut parts = rest.split('/');
    let cid = parts.next().unwrap_or_default();
    let cid_v0 = cid.len() == 46
        && cid.starts_with("Qm")
        && cid.bytes().all(|b| b.is_ascii_alphanumeric() && !matches!(b, b'0' | b'O' | b'I' | b'l'));
    let cid_v1 = (59..=101).contains(&cid.len())
        && cid.starts_with('b')
        && cid.bytes().skip(1).all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'));
    let path_ok = parts.all(|seg| {
        !matches!(seg, "" | "." | "..")
            && seg.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'))
    });
    if (cid_v0 || cid_v1) && path_ok {
        Ok(())
    } else {
        Err(err)
    }
}

/// Same character rules as a token `name`.
fn validate_text(s: &str, max_bytes: usize) -> Result<(), ProtocolError> {
    let combining_only =
        s.chars().any(is_combining_mark) && s.chars().all(|c| is_combining_mark(c) || c.is_whitespace());
    if s.len() > max_bytes || has_unsafe_text_chars(s) || s.chars().any(is_invisible_format_char) || combining_only {
        return Err(ProtocolError::InvalidPayload("text too long or contains unsafe characters"));
    }
    Ok(())
}

/// The stats in an NFT's `props`, in the order written, if they follow the optional standard (SPEC.md
/// section 5.10). `None` means plain text. For readers only: consensus stores any text, so the standard
/// can grow without an upgrade.
pub fn nft_stats(props: &str) -> Option<Vec<(String, Value)>> {
    struct Stats(Vec<(String, Value)>);

    impl<'de> Deserialize<'de> for Stats {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Members;
            impl<'de> Visitor<'de> for Members {
                type Value = Stats;

                fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    f.write_str("a JSON object of stats")
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Stats, A::Error> {
                    let mut out: Vec<(String, Value)> = Vec::new();
                    while let Some((name, value)) = map.next_entry::<String, Value>()? {
                        let ok = !name.is_empty()
                            && validate_text(&name, MAX_NFT_STAT_NAME_BYTES).is_ok()
                            && out.iter().all(|(seen, _)| *seen != name)
                            && match &value {
                                Value::Bool(_) => true,
                                Value::String(s) => validate_text(s, MAX_NFT_PROPS_BYTES).is_ok(),
                                // The largest whole number JavaScript holds exactly.
                                Value::Number(n) => n.as_f64().is_some_and(|n| n.abs() <= 9_007_199_254_740_991.0),
                                _ => false,
                            };
                        if !ok {
                            return Err(A::Error::custom("not a stat"));
                        }
                        out.push((name, value));
                    }
                    Ok(Stats(out))
                }
            }
            d.deserialize_map(Members)
        }
    }

    serde_json::from_str::<Stats>(props).ok().map(|s| s.0)
}

fn validate_metadata(m: &TokenMetadata) -> Result<(), ProtocolError> {
    m.validate()?;
    m.validate_v3()?;
    if m.name.is_empty() {
        return Err(ProtocolError::InvalidPayload("collection name is required"));
    }
    for uri in [&m.icon_url, &m.metadata_uri] {
        if !uri.is_empty() {
            validate_art_uri(uri)?;
        }
    }
    Ok(())
}

/// A collection's list of minters or of editors.
fn validate_helpers(accounts: &[AccountName]) -> Result<(), ProtocolError> {
    let distinct: BTreeSet<_> = accounts.iter().collect();
    if accounts.len() > MAX_NFT_HELPERS
        || distinct.len() != accounts.len()
        || accounts.iter().any(|a| a.as_str() == NULL_ACCOUNT)
    {
        return Err(ProtocolError::InvalidPayload("minters or editors must be at most 10 distinct accounts, not @null"));
    }
    Ok(())
}

fn validate_len(len: usize, max: usize) -> Result<(), ProtocolError> {
    if (1..=max).contains(&len) {
        Ok(())
    } else {
        Err(ProtocolError::InvalidPayload("empty list or too many entries in one op"))
    }
}

/// `1..=max` distinct ids.
fn validate_ids(ids: impl ExactSizeIterator<Item = u64>, max: usize) -> Result<(), ProtocolError> {
    let len = ids.len();
    validate_len(len, max)?;
    if ids.collect::<BTreeSet<_>>().len() != len {
        return Err(ProtocolError::InvalidPayload("duplicate id"));
    }
    Ok(())
}

impl ProtocolOp {
    /// Ops that exist only from `NFT_ACTIVATION_BLOCK`.
    pub fn is_nft(&self) -> bool {
        matches!(
            self,
            Self::NftCreateCollection { .. }
                | Self::NftAddTypes { .. }
                | Self::NftMint { .. }
                | Self::NftSetProps { .. }
                | Self::NftSetMinters { .. }
                | Self::NftSetEditors { .. }
                | Self::NftSetMeta { .. }
                | Self::NftCloseMint { .. }
                | Self::NftTransferIssuer { .. }
                | Self::NftTransfer { .. }
                | Self::NftBurn { .. }
                | Self::NftList { .. }
                | Self::NftUnlist { .. }
                | Self::NftDelegate { .. }
                | Self::NftUndelegate { .. }
                | Self::NftSetPack { .. }
                | Self::NftOpen { .. }
        )
    }

    /// Limits of an NFT op that do not depend on state. Does nothing for other ops.
    pub(crate) fn validate_nft(&self) -> Result<(), ProtocolError> {
        match self {
            Self::NftCreateCollection { capacity, royalty_bps, metadata, minters, editors, .. } => {
                if !(1..=MAX_NFT_CAPACITY).contains(capacity) || *royalty_bps > MAX_NFT_ROYALTY_BPS {
                    return Err(ProtocolError::InvalidPayload("capacity or royalty_bps out of range"));
                }
                validate_metadata(metadata)?;
                validate_helpers(minters)?;
                validate_helpers(editors)
            }
            Self::NftAddTypes { types, .. } => {
                validate_len(types.len(), MAX_NFT_TYPES_PER_OP)?;
                for t in types {
                    if t.name.is_empty() || t.max_supply == Some(0) {
                        return Err(ProtocolError::InvalidPayload("a type needs a name, and max_supply above 0 if set"));
                    }
                    validate_text(&t.name, MAX_META_NAME_BYTES)?;
                    validate_text(&t.rarity, MAX_NFT_RARITY_BYTES)?;
                    validate_art_uri(&t.image)?;
                    if !t.metadata_uri.is_empty() {
                        validate_art_uri(&t.metadata_uri)?;
                    }
                }
                Ok(())
            }
            Self::NftMint { items, .. } => {
                validate_len(items.len(), MAX_NFT_MINTS_PER_OP)?;
                for i in items {
                    if i.to.as_str() == NULL_ACCOUNT || i.id.is_some_and(|id| id > MAX_CHOSEN_NFT_ID) {
                        return Err(ProtocolError::InvalidPayload("cannot mint to @null or choose an id above 2^52"));
                    }
                    validate_text(&i.props, MAX_NFT_PROPS_BYTES)?;
                }
                Ok(())
            }
            Self::NftSetProps { items, .. } => {
                validate_ids(items.iter().map(|i| i.id), MAX_NFTS_PER_OP)?;
                items.iter().try_for_each(|i| validate_text(&i.props, MAX_NFT_PROPS_BYTES))
            }
            Self::NftSetMinters { minters: accounts, .. } | Self::NftSetEditors { editors: accounts, .. } => {
                validate_helpers(accounts)
            }
            Self::NftSetMeta { metadata, .. } => validate_metadata(metadata),
            Self::NftTransfer { ids, memo, .. } | Self::NftBurn { ids, memo, .. } => {
                validate_ids(ids.iter().copied(), MAX_NFTS_PER_OP)?;
                validate_opt_memo(memo)
            }
            Self::NftList { ids, price_hive, rent_blocks, .. } => {
                validate_ids(ids.iter().copied(), MAX_NFTS_PER_OP)?;
                if !(MIN_ORDER_HIVE_V2_RAW..=MAX_NFT_PRICE_RAW).contains(price_hive)
                    || rent_blocks.is_some_and(|b| !(MIN_NFT_RENT_BLOCKS..=MAX_NFT_RENT_BLOCKS).contains(&b))
                {
                    return Err(ProtocolError::InvalidPayload("price_hive or rent_blocks out of range"));
                }
                Ok(())
            }
            Self::NftUnlist { ids, .. } | Self::NftDelegate { ids, .. } | Self::NftUndelegate { ids, .. } => {
                validate_ids(ids.iter().copied(), MAX_NFTS_PER_OP)
            }
            Self::NftSetPack { items, table, .. } => {
                validate_ids(table.iter().map(|(t, _)| *t), MAX_NFT_PACK_TABLE)?;
                if !(1..=MAX_NFT_PACK_ITEMS).contains(items)
                    || table.iter().any(|(_, weight)| !(1..=MAX_NFT_PACK_WEIGHT).contains(weight))
                {
                    return Err(ProtocolError::InvalidPayload("pack items or weight out of range"));
                }
                Ok(())
            }
            Self::NftOpen { ids, .. } => validate_ids(ids.iter().copied(), MAX_NFT_PACKS_PER_OP),
            _ => Ok(()),
        }
    }
}
