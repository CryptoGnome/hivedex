use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::constants::{MAX_BATCH_RECIPIENTS, MAX_PAYLOAD_BYTES, PROTOCOL_ID};
use crate::nft::{NftMintItem, NftPropsItem, NftTypeDef};
use crate::types::{
    is_canonical_u128_str, normalize_and_validate_node_url, opt_u128_str, u128_str, validate_opt_memo,
    validate_opt_node_field, AccountName, CustomJsonOp, ProtocolError, Symbol, TokenMetadata,
};

/// Compact `[to, amount]` recipient entry inside `token.transfer_many` and `token.issue_many`.
/// Wire format is a 2-element JSON array: `["alice", "1000"]`, with canonical base-10 `u128` amount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRecipient {
    pub to: AccountName,
    pub amount: u128,
}

impl Serialize for BatchRecipient {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        (&self.to, self.amount.to_string()).serialize(s)
    }
}

impl<'de> Deserialize<'de> for BatchRecipient {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (to, amount_str) = <(AccountName, String)>::deserialize(d)?;
        if !is_canonical_u128_str(&amount_str) {
            return Err(serde::de::Error::custom(
                "expected canonical base-10 unsigned integer string",
            ));
        }
        let amount = amount_str.parse::<u128>().map_err(serde::de::Error::custom)?;
        Ok(Self { to, amount })
    }
}

/// Block-by-block emission schedule for zero-custody Hive Power (HP) Delegation Fair Launches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmissionCurve {
    /// Constant tokens per block across `duration_blocks`.
    Flat,
    /// Smooth linear ramp-down (2x initial rate tapering to 0 at end — 75% emitted in first half).
    #[default]
    Decay,
    /// 4-stage geometric halving across `duration_blocks` (53.33% / 26.67% / 13.33% / 6.67% — 1 halving per year on a 4-year launch).
    Halving,
}

/// Consensus configuration for a 100% zero-custody Hive Power (HP) Delegation Fair Launch inside `token.create`.
/// Delegators keep 100% of their Hive Power in their own wallet (`delegate_vesting_shares` -> `delegatee`) and
/// earn tokens every Hive block along `emission_curve`, claimable anytime via `token.claim_launch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HpLaunchConfig {
    /// Hive account receiving HP delegations (`sender` by default; earns Hive curation APR without touching delegator principal).
    pub delegatee: AccountName,
    /// Distribution duration in Hive blocks (`28_800` [1d] ..= `52_560_000` [~5y]; 4 years = `42_048_000`).
    pub duration_blocks: u64,
    /// Optional start delay in Hive blocks (`0..=201_600` [up to 7 days]).
    #[serde(default)]
    pub start_delay_blocks: u64,
    /// Emission curve shape (`flat`, `decay`, or `halving`).
    #[serde(default)]
    pub emission_curve: EmissionCurve,
    /// If `true`, claimed HP-launch tokens are credited directly to staked balance (requires `unstake_cooldown_blocks > 0`).
    #[serde(default)]
    pub stake_on_claim: bool,
}

/// All `custom_json` operations supported by HiveDEX v1 (100% Zero-Custody Native L1 HIVE).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum ProtocolOp {
    #[serde(rename = "token.create")]
    TokenCreate {
        symbol: Symbol,
        precision: u8,
        #[serde(with = "u128_str")]
        max_supply: u128,
        mintable: bool,
        /// Optional initial supply minted directly to creator on creation (on HP Delegation Fair Launches, capped at `0%..=20%` with `0%` default).
        #[serde(default, with = "opt_u128_str")]
        initial_supply: Option<u128>,
        /// Unstake/undelegate cooldown in blocks (`1_200..=806_400`, then immutable; or `0` = staking disabled,
        /// until `token.enable_staking`).
        #[serde(default)]
        unstake_cooldown_blocks: Option<u64>,
        #[serde(default)]
        metadata: Option<TokenMetadata>,
        /// Optional 100% zero-custody HP Delegation Fair-Launch config (forces `mintable = false` and distributes remaining supply to HP delegators).
        #[serde(default)]
        hp_launch: Option<HpLaunchConfig>,
    },
    /// Claim accrued tokens from an HP Delegation Fair Launch (free; accepts Posting OR Active authority).
    #[serde(rename = "token.claim_launch")]
    TokenClaimLaunch { symbol: Symbol },
    /// Distribute liquid tokens pro-rata to all owned stakers of `symbol` in O(1) (requires Active authority & staking enabled).
    #[serde(rename = "token.distribute_stakers")]
    TokenDistributeStakers {
        symbol: Symbol,
        #[serde(with = "u128_str")]
        amount: u128,
        #[serde(default)]
        memo: Option<String>,
    },
    /// Claim accrued O(1) staker reward dividends for `symbol` into sender's liquid balance (free; accepts Posting OR Active authority).
    #[serde(rename = "token.claim_stake_rewards")]
    TokenClaimStakeRewards { symbol: Symbol },
    #[serde(rename = "token.issue")]
    TokenIssue {
        symbol: Symbol,
        to: AccountName,
        #[serde(with = "u128_str")]
        amount: u128,
        #[serde(default)]
        memo: Option<String>,
    },
    /// Batch-mint tokens to `1..=MAX_BATCH_RECIPIENTS` recipients atomically (Active authority only;
    /// active from `BATCH_TOKEN_OPS_ACTIVATION_BLOCK`). Duplicate recipients are allowed and summed.
    #[serde(rename = "token.issue_many")]
    TokenIssueMany {
        symbol: Symbol,
        recipients: Vec<BatchRecipient>,
        #[serde(default)]
        memo: Option<String>,
    },
    #[serde(rename = "token.renounce_mint")]
    TokenRenounceMint { symbol: Symbol },
    /// Transfer issuer role to another Hive account (or `@null` to permanently freeze minting & metadata).
    #[serde(rename = "token.transfer_issuer")]
    TokenTransferIssuer {
        symbol: Symbol,
        new_issuer: AccountName,
    },
    #[serde(rename = "token.transfer")]
    TokenTransfer {
        symbol: Symbol,
        to: AccountName,
        #[serde(with = "u128_str")]
        amount: u128,
        #[serde(default)]
        memo: Option<String>,
    },
    /// Batch-transfer tokens to `1..=MAX_BATCH_RECIPIENTS` recipients atomically (Active authority only;
    /// active from `BATCH_TOKEN_OPS_ACTIVATION_BLOCK`). Duplicate recipients are allowed and summed.
    #[serde(rename = "token.transfer_many")]
    TokenTransferMany {
        symbol: Symbol,
        recipients: Vec<BatchRecipient>,
        #[serde(default)]
        memo: Option<String>,
    },
    #[serde(rename = "token.burn")]
    TokenBurn {
        symbol: Symbol,
        #[serde(with = "u128_str")]
        amount: u128,
        #[serde(default)]
        memo: Option<String>,
    },
    #[serde(rename = "token.set_meta")]
    TokenSetMeta {
        symbol: Symbol,
        metadata: TokenMetadata,
    },
    /// Turn staking on for good for a token created without it (active from `NFT_ACTIVATION_BLOCK`).
    #[serde(rename = "token.enable_staking")]
    TokenEnableStaking { symbol: Symbol, unstake_cooldown_blocks: u64 },
    /// Lock liquid tokens into staked balance (instant; optional `to` stakes directly to another account).
    #[serde(rename = "token.stake")]
    TokenStake {
        symbol: Symbol,
        #[serde(with = "u128_str")]
        amount: u128,
        #[serde(default)]
        to: Option<AccountName>,
    },
    /// Batch-stake liquid tokens to `1..=MAX_BATCH_RECIPIENTS` recipients atomically (Active authority only;
    /// active from `BATCH_TOKEN_OPS_ACTIVATION_BLOCK`). Duplicate recipients are allowed and summed.
    #[serde(rename = "token.stake_many")]
    TokenStakeMany {
        symbol: Symbol,
        recipients: Vec<BatchRecipient>,
        #[serde(default)]
        memo: Option<String>,
    },
    /// Begin cooldown unstaking from owned staked balance back to liquid balance.
    #[serde(rename = "token.unstake")]
    TokenUnstake {
        symbol: Symbol,
        #[serde(with = "u128_str")]
        amount: u128,
    },
    /// Cancel a pending unstake before `unlock_block` and return tokens immediately to staked balance.
    #[serde(rename = "token.cancel_unstake")]
    TokenCancelUnstake { unstake_id: u64 },
    /// Delegate owned staked balance weight to another Hive account without transferring ownership.
    #[serde(rename = "token.delegate")]
    TokenDelegate {
        symbol: Symbol,
        to: AccountName,
        #[serde(with = "u128_str")]
        amount: u128,
    },
    /// Remove delegated stake from `from` (enters the token's unstake cooldown before returning to owner's stake).
    #[serde(rename = "token.undelegate")]
    TokenUndelegate {
        symbol: Symbol,
        from: AccountName,
        #[serde(with = "u128_str")]
        amount: u128,
    },
    /// Post a zero-custody Token -> Native L1 HIVE sell order on the order book.
    #[serde(rename = "order.create")]
    OrderCreate {
        token: Symbol,
        #[serde(with = "u128_str")]
        sell_amount: u128,
        #[serde(with = "u128_str")]
        want_hive: u128,
        #[serde(default, with = "opt_u128_str")]
        min_fill_hive: Option<u128>,
        expiry_block: u64,
    },
    #[serde(rename = "order.cancel")]
    OrderCancel { order_id: u64 },
    /// 1-click designated-solver sell intent: locks `sell_amount` of `token` for `solver` to pay >= `min_hive` native L1 HIVE directly to sender.
    #[serde(rename = "intent.sell")]
    IntentSell {
        token: Symbol,
        #[serde(with = "u128_str")]
        sell_amount: u128,
        #[serde(with = "u128_str")]
        min_hive: u128,
        solver: AccountName,
        expiry_block: u64,
        /// Optional partner / integrator Hive account to receive an additional fee on top of the 0.25% base protocol fee.
        #[serde(default)]
        fee_to: Option<AccountName>,
        /// Optional partner fee in basis points (`0..=75`, i.e. up to `0.75%`, for `1.00%` max total with the `0.25%` base fee).
        /// `Some(0)` explicitly sets 0% partner fee; `None` with `fee_to` keeps backwards-compat default (`25` bps).
        #[serde(default)]
        fee_bps: Option<u16>,
    },
    /// Cancel an unfilled `intent.sell` early and return escrowed tokens immediately.
    #[serde(rename = "intent.cancel")]
    IntentCancel { intent_id: u64 },
    /// Announce or update a public HiveDEX RPC / indexer endpoint (non-consensus directory; free; Active or Posting auth).
    #[serde(rename = "node.announce")]
    NodeAnnounce {
        url: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        region: Option<String>,
        #[serde(default)]
        archive: bool,
        #[serde(default)]
        contact: Option<String>,
    },
    /// Remove the sender's announced HiveDEX RPC / indexer endpoint (Active or Posting auth).
    #[serde(rename = "node.remove")]
    NodeRemove,
    /// Prove live consensus sync for an announced `hivedexd` RPC node by submitting `(block_num, state_root)` (Active or Posting auth).
    #[serde(rename = "node.heartbeat")]
    NodeHeartbeat { block_num: u64, state_root: String },
    /// Announce or update a public Market Maker / Liquidity Solver quote endpoint (non-consensus directory; free; Active or Posting auth).
    #[serde(rename = "solver.announce")]
    SolverAnnounce {
        url: String,
        /// List of token symbols this solver quotes (`1..=32` symbols).
        tokens: Vec<Symbol>,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        spread_bps: Option<u16>,
        #[serde(default)]
        contact: Option<String>,
    },
    /// Remove the sender's announced Market Maker / Solver endpoint (Active or Posting auth).
    #[serde(rename = "solver.remove")]
    SolverRemove,

    // NFT ops (active from `NFT_ACTIVATION_BLOCK`; Active authority only, except that an editor may sign
    // `nft.set_props` with Posting; SPEC.md section 5).
    /// Create a collection, using the sender's active symbol reservation.
    #[serde(rename = "nft.create_collection")]
    NftCreateCollection {
        symbol: Symbol,
        capacity: u64,
        royalty_bps: u16,
        mutable_props: bool,
        metadata: TokenMetadata,
        #[serde(default)]
        minters: Vec<AccountName>,
        #[serde(default)]
        editors: Vec<AccountName>,
    },
    #[serde(rename = "nft.add_types")]
    NftAddTypes { symbol: Symbol, types: Vec<NftTypeDef> },
    #[serde(rename = "nft.mint")]
    NftMint { symbol: Symbol, items: Vec<NftMintItem> },
    #[serde(rename = "nft.set_props")]
    NftSetProps { symbol: Symbol, items: Vec<NftPropsItem> },
    /// Replace the accounts that may mint and edit properties besides the issuer.
    #[serde(rename = "nft.set_minters")]
    NftSetMinters { symbol: Symbol, minters: Vec<AccountName> },
    /// Replace the accounts that may edit properties and nothing else, with a Posting or Active key.
    #[serde(rename = "nft.set_editors")]
    NftSetEditors { symbol: Symbol, editors: Vec<AccountName> },
    #[serde(rename = "nft.set_meta")]
    NftSetMeta { symbol: Symbol, metadata: TokenMetadata },
    /// Permanently end minting and adding types.
    #[serde(rename = "nft.close_mint")]
    NftCloseMint { symbol: Symbol },
    /// Hand over the issuer role (or `@null` to freeze the collection). Clears the minters.
    #[serde(rename = "nft.transfer_issuer")]
    NftTransferIssuer { symbol: Symbol, new_issuer: AccountName },
    #[serde(rename = "nft.transfer")]
    NftTransfer {
        symbol: Symbol,
        ids: Vec<u64>,
        to: AccountName,
        #[serde(default)]
        memo: Option<String>,
    },
    #[serde(rename = "nft.burn")]
    NftBurn {
        symbol: Symbol,
        ids: Vec<u64>,
        #[serde(default)]
        memo: Option<String>,
    },
    /// Offer NFTs at `price_hive` each: for sale, or for rent when `rent_blocks` is set.
    #[serde(rename = "nft.list")]
    NftList {
        symbol: Symbol,
        ids: Vec<u64>,
        #[serde(with = "u128_str")]
        price_hive: u128,
        expiry_block: u64,
        #[serde(default)]
        rent_blocks: Option<u64>,
    },
    /// Lend NFTs for free to `to`, until the owner asks for them back.
    #[serde(rename = "nft.delegate")]
    NftDelegate { symbol: Symbol, ids: Vec<u64>, to: AccountName },
    /// Ask for lent NFTs back. They are free again `NFT_UNDELEGATE_BLOCKS` later.
    #[serde(rename = "nft.undelegate")]
    NftUndelegate { symbol: Symbol, ids: Vec<u64> },
    #[serde(rename = "nft.unlist")]
    NftUnlist { symbol: Symbol, ids: Vec<u64> },
    /// Turn a type into a pack of `items` NFTs drawn from `table` (`[type, weight]`).
    #[serde(rename = "nft.set_pack")]
    NftSetPack {
        symbol: Symbol,
        #[serde(rename = "type")]
        type_id: u64,
        items: u64,
        table: Vec<(u64, u64)>,
    },
    /// Burn packs and mint their contents to the owner.
    #[serde(rename = "nft.open")]
    NftOpen { symbol: Symbol, ids: Vec<u64> },
}

/// Authenticated and parsed protocol operation extracted from a Hive `custom_json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCustomJson {
    pub sender: AccountName,
    /// Signed with the Posting key instead of the Active key.
    pub posting: bool,
    pub op: ProtocolOp,
}

/// Whether `json` has a field that `op`, read from it, does not. A misspelled option would otherwise be left
/// out in silence, for example listing an NFT for sale instead of for rent. Only `nft.*` ops are checked: the
/// others have always ignored such fields.
fn has_unknown_field(json: &str, op: &ProtocolOp) -> bool {
    fn extra(given: &Value, known: &Value) -> bool {
        match (given, known) {
            (Value::Object(g), Value::Object(k)) => g.iter().any(|(name, v)| k.get(name).is_none_or(|known| extra(v, known))),
            (Value::Array(g), Value::Array(k)) => g.iter().zip(k).any(|(g, k)| extra(g, k)),
            _ => false,
        }
    }
    match (serde_json::from_str(json), serde_json::to_value(op)) {
        (Ok(given), Ok(known)) => extra(&given, &known),
        _ => true,
    }
}

/// Parse and authenticate a Hive `custom_json` op according to v1 rules.
/// Returns `Ok(None)` if `custom_json.id != PROTOCOL_ID`.
pub fn parse_custom_json(cj: &CustomJsonOp) -> Result<Option<ParsedCustomJson>, ProtocolError> {
    if cj.id != PROTOCOL_ID {
        return Ok(None);
    }
    if cj.json.len() > MAX_PAYLOAD_BYTES {
        return Err(ProtocolError::InvalidPayload("payload exceeds 8192 bytes"));
    }

    let mut op: ProtocolOp =
        serde_json::from_str(&cj.json).map_err(|_| ProtocolError::InvalidPayload("invalid json"))?;
    if op.is_nft() && has_unknown_field(&cj.json, &op) {
        return Err(ProtocolError::InvalidPayload("unknown field"));
    }

    // Directory ops (`node.*` / `solver.*`) and self-credit reward claim ops (`token.claim_launch` /
    // `token.claim_stake_rewards`) accept either 1 Active OR 1 Posting authority so operators never need
    // an Active key on an RPC node and users can claim their own rewards with 1 click.
    // `nft.set_props` accepts Posting too, but the engine then lets only the collection's editors through.
    // All value-spending / token / order / intent / stake / distribute ops strictly require 1 Active authority.
    let allows_posting = matches!(
        op,
        ProtocolOp::NodeAnnounce { .. }
            | ProtocolOp::NodeRemove
            | ProtocolOp::NodeHeartbeat { .. }
            | ProtocolOp::SolverAnnounce { .. }
            | ProtocolOp::SolverRemove
            | ProtocolOp::TokenClaimLaunch { .. }
            | ProtocolOp::TokenClaimStakeRewards { .. }
            | ProtocolOp::NftSetProps { .. }
    );
    let sender = if cj.required_auths.len() == 1 && cj.required_posting_auths.is_empty() {
        AccountName::parse(&cj.required_auths[0])?
    } else if allows_posting
        && cj.required_auths.is_empty()
        && cj.required_posting_auths.len() == 1
    {
        AccountName::parse(&cj.required_posting_auths[0])?
    } else {
        return Err(ProtocolError::InvalidPayload(
            "must have exactly 1 active authority (posting auth is not allowed)",
        ));
    };

    // Validate bounded optional memos / metadata / directory fields.
    match &mut op {
        ProtocolOp::TokenCreate {
            metadata: Some(m), ..
        } => m.validate()?,
        ProtocolOp::TokenSetMeta { metadata, .. } => metadata.validate()?,
        ProtocolOp::TokenIssue { memo, .. }
        | ProtocolOp::TokenTransfer { memo, .. }
        | ProtocolOp::TokenBurn { memo, .. }
        | ProtocolOp::TokenDistributeStakers { memo, .. } => validate_opt_memo(memo)?,
        ProtocolOp::TokenIssueMany {
            recipients, memo, ..
        }
        | ProtocolOp::TokenTransferMany {
            recipients, memo, ..
        }
        | ProtocolOp::TokenStakeMany {
            recipients, memo, ..
        } => {
            if recipients.is_empty() || recipients.len() > MAX_BATCH_RECIPIENTS {
                return Err(ProtocolError::InvalidPayload(
                    "recipients must contain 1..=200 entries",
                ));
            }
            validate_opt_memo(memo)?;
        }
        ProtocolOp::NodeHeartbeat { state_root, .. } => {
            *state_root = state_root.trim().to_ascii_lowercase();
            if state_root.len() != 64 || !state_root.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ProtocolError::InvalidPayload(
                    "node.heartbeat state_root must be 64 hex characters",
                ));
            }
        }
        ProtocolOp::NodeAnnounce {
            url,
            label,
            region,
            contact,
            ..
        } => {
            *url = normalize_and_validate_node_url(url)?;
            validate_opt_node_field(label, 48)?;
            validate_opt_node_field(region, 32)?;
            validate_opt_node_field(contact, 64)?;
        }
        ProtocolOp::SolverAnnounce {
            url,
            tokens,
            label,
            spread_bps,
            contact,
        } => {
            *url = normalize_and_validate_node_url(url)?;
            if tokens.is_empty() || tokens.len() > 32 {
                return Err(ProtocolError::InvalidPayload(
                    "solver must list 1..=32 token symbols",
                ));
            }
            if let Some(bps) = spread_bps {
                if *bps > 5_000 {
                    return Err(ProtocolError::InvalidPayload(
                        "solver spread_bps must be <= 5000",
                    ));
                }
            }
            validate_opt_node_field(label, 48)?;
            validate_opt_node_field(contact, 64)?;
        }
        other => other.validate_nft()?,
    }

    Ok(Some(ParsedCustomJson { sender, posting: cj.required_auths.is_empty(), op }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NftPayPart {
    Seller,
    Royalty,
    Fee,
    /// Half of the fee, for the site where the sale is made.
    Partner,
}

/// Deterministic memo actions triggered by native Hive L1 `HIVE` transfer ops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum L1MemoAction {
    /// `hivedex:reserve:<SYMBOL>` — 50.000 HIVE token creation & symbol reservation sent to `TOKEN_CREATE_FEE_ACCOUNT` (`@hive-swap.com`),
    /// or, for an NFT collection, to `CLAIM_FEE_ACCOUNT` (SPEC.md section 5.2)
    ReserveSymbol { symbol: Symbol },
    /// `hivedex:claim:<order_id>:<hive_raw>[:<partner_acct>[:<partner_bps>]]` — anti-griefing lock fee sent to `CLAIM_FEE_ACCOUNT` (`@hive-swap-fees`)
    ClaimOrder {
        order_id: u64,
        hive_amount: u128,
        fee_to: Option<AccountName>,
        fee_bps: u16,
    },
    /// `hivedex:fill:<claim_id>` — direct L1 HIVE payment from buyer to seller
    FillClaim { claim_id: u64 },
    /// `hivedex:fill_intent:<intent_id>` — direct L1 HIVE payment from designated solver to seller
    FillIntent { intent_id: u64 },
    /// Buy more room for a collection (SPEC.md section 5.2).
    NftExpand { symbol: Symbol },
    /// Reserve a listed NFT for its buyer or renter (SPEC.md section 5.3).
    NftLock { symbol: Symbol, id: u64, price: u128, rent_blocks: Option<u64> },
    /// One of the transfers that pay for a locked NFT (SPEC.md section 5.4).
    NftPay { part: NftPayPart, symbol: Symbol, id: u64 },
}

/// Parse a Hive L1 transfer memo into a protocol trigger if it uses the `hivedex:` prefix.
pub fn parse_l1_memo(memo: &str) -> Option<L1MemoAction> {
    let trimmed = memo.trim();
    let rest = trimmed.strip_prefix("hivedex:")?;
    let parts: Vec<&str> = rest.split(':').collect();
    match parts.as_slice() {
        ["reserve", sym] => Symbol::parse(sym)
            .ok()
            .map(|symbol| L1MemoAction::ReserveSymbol { symbol }),
        ["claim", oid, amt] => {
            let order_id = oid.parse::<u64>().ok()?;
            let hive_amount = amt.parse::<u128>().ok()?;
            Some(L1MemoAction::ClaimOrder {
                order_id,
                hive_amount,
                fee_to: None,
                fee_bps: 0,
            })
        }
        ["claim", oid, amt, fee_acct] => {
            let order_id = oid.parse::<u64>().ok()?;
            let hive_amount = amt.parse::<u128>().ok()?;
            let fee_to = AccountName::parse(fee_acct).ok()?;
            // Backwards-compat: if a legacy client passed `hive-swap-fees`, treat as 0 extra partner fee
            // (base 0.25% protocol fee already routes to `CLAIM_FEE_ACCOUNT` automatically).
            if fee_to.as_str() == crate::constants::CLAIM_FEE_ACCOUNT {
                Some(L1MemoAction::ClaimOrder {
                    order_id,
                    hive_amount,
                    fee_to: None,
                    fee_bps: 0,
                })
            } else {
                Some(L1MemoAction::ClaimOrder {
                    order_id,
                    hive_amount,
                    fee_to: Some(fee_to),
                    fee_bps: crate::constants::PROTOCOL_TRADE_FEE_BPS,
                })
            }
        }
        ["claim", oid, amt, fee_acct, bps_str] => {
            let order_id = oid.parse::<u64>().ok()?;
            let hive_amount = amt.parse::<u128>().ok()?;
            let fee_to = AccountName::parse(fee_acct).ok()?;
            let fee_bps = bps_str.parse::<u16>().ok()?;
            if fee_bps > crate::constants::MAX_PARTNER_FEE_BPS {
                return None;
            }
            if fee_bps == 0 || fee_to.as_str() == crate::constants::CLAIM_FEE_ACCOUNT {
                Some(L1MemoAction::ClaimOrder {
                    order_id,
                    hive_amount,
                    fee_to: None,
                    fee_bps: 0,
                })
            } else {
                Some(L1MemoAction::ClaimOrder {
                    order_id,
                    hive_amount,
                    fee_to: Some(fee_to),
                    fee_bps,
                })
            }
        }
        ["fill", cid] => cid
            .parse::<u64>()
            .ok()
            .map(|claim_id| L1MemoAction::FillClaim { claim_id }),
        ["fill_intent", iid] => iid
            .parse::<u64>()
            .ok()
            .map(|intent_id| L1MemoAction::FillIntent { intent_id }),
        ["nft_expand", sym] => Some(L1MemoAction::NftExpand { symbol: Symbol::parse(sym).ok()? }),
        ["nft_claim", sym, id, price] => Some(L1MemoAction::NftLock {
            symbol: Symbol::parse(sym).ok()?,
            id: id.parse().ok()?,
            price: price.parse().ok()?,
            rent_blocks: None,
        }),
        ["nft_rent", sym, id, price, blocks] => Some(L1MemoAction::NftLock {
            symbol: Symbol::parse(sym).ok()?,
            id: id.parse().ok()?,
            price: price.parse().ok()?,
            rent_blocks: Some(blocks.parse().ok()?),
        }),
        [part @ ("nft_fill" | "nft_royalty" | "nft_fee" | "nft_partner"), sym, id] => Some(L1MemoAction::NftPay {
            part: match *part {
                "nft_fill" => NftPayPart::Seller,
                "nft_royalty" => NftPayPart::Royalty,
                "nft_partner" => NftPayPart::Partner,
                _ => NftPayPart::Fee,
            },
            symbol: Symbol::parse(sym).ok()?,
            id: id.parse().ok()?,
        }),
        _ => None,
    }
}

/// `parse_l1_memo` with the `SECURITY_V2_ACTIVATION_BLOCK` rule: every numeric memo field (order,
/// claim and intent ids, HIVE amount, partner bps) must be canonical base-10 (ASCII digits, no `+`,
/// no leading zeros except `"0"`), the same rule as JSON amounts. Returns `None` otherwise.
pub fn parse_l1_memo_canonical(memo: &str) -> Option<L1MemoAction> {
    let action = parse_l1_memo(memo)?;
    let parts: Vec<&str> = memo.trim().strip_prefix("hivedex:")?.split(':').collect();
    let numeric: &[usize] = match parts.as_slice() {
        ["claim", _, _, _, _] => &[1, 2, 4],
        ["claim", ..] => &[1, 2],
        ["fill" | "fill_intent", _] => &[1],
        ["nft_rent", ..] => &[2, 3, 4],
        ["nft_claim", ..] => &[2, 3],
        ["nft_fill" | "nft_royalty" | "nft_fee" | "nft_partner", ..] => &[2],
        _ => &[],
    };
    numeric
        .iter()
        .all(|&i| is_canonical_u128_str(parts[i]))
        .then_some(action)
}
