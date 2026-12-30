# HiveDEX Protocol Specification (v1)

**Protocol ID:** `hivedex`
**License:** MIT OR Apache-2.0
**Design Principle:** Zero admin keys, zero mutable smart contracts, zero custody. Every trade settles in native Hive L1 `HIVE` paid directly from buyer to seller. State is a 100% deterministic integer state machine indexed from Hive Layer 1 irreversible blocks.

This document describes what `crates/protocol` and `crates/engine` implement. If the two disagree, the code is authoritative and this file is a bug.

---

## 1. Ingestion, Ordering & Authentication

- **Finality & Hash Chain:** Nodes index strictly up to Hive's `last_irreversible_block_num` (LIB), verify `block_id` 4-byte prefix matches `block_num`, and enforce continuous `block.previous == prev_block.block_id` links.
- **Ordering:** Per block, the expiry hooks (§3.4) run first, then operations execute in canonical `(tx_idx, op_idx)` order.
- **`custom_json` authentication:**
  - `id == "hivedex"`, UTF-8 JSON payload `<= 8192` bytes.
  - Default: exactly 1 Active authority (`required_auths.len() == 1`, `required_posting_auths` empty); `sender = required_auths[0]`.
  - Exactly 1 Posting authority (and no Active authority) is accepted **only** for `token.claim_launch`, `token.claim_stake_rewards`, `node.announce`, `node.remove`, `node.heartbeat`, `solver.announce` and `solver.remove`. Every other op rejects posting auth.
- **Hive L1 triggers:** native `transfer` ops (`from`, `to`, `amount`, `memo`) with a `hivedex:` memo (§3.1, §3.3), and `delegate_vesting_shares` ops for HP launches (§3.2). Only `HIVE` transfers can trigger state changes; `HBD` transfers never do.

## 2. Numeric Types & Validation

- **Amounts:** Unsigned `u128` raw base units, serialized as canonical base-10 strings in JSON (`"1000000"`: ASCII digits only, no sign, no leading zeros except `"0"`).
- **L1 memo numbers:** Before block `112,553,450` (`SECURITY_V2_ACTIVATION_BLOCK`), numeric memo fields are parsed leniently (`+5` and `005` read as `5`). From that block, every numeric memo field (order, claim and intent ids, HIVE amount, partner bps) must be canonical like a JSON amount; a memo with a non-canonical number is ignored.
- **Intermediate math:** `U256`/`U512` (`ruint`); no floating-point arithmetic anywhere in consensus.
- **Token symbols:** `^[A-Z][A-Z0-9]{1,9}$`. Native L1 symbols (`HIVE`, `HBD`, `VESTS`, `HP`, `STEEM`, `SBD`) are permanently reserved.
- **Token precision:** `0..=8` decimals; `max_supply` in `1..=10^27` raw units.
- **Hive L1 assets:** `HIVE` has precision `3` (`1.000 HIVE` = `1_000` raw units).
- **Hive account names:** 3–16 lowercase chars (`a-z`, `0-9`, `-`, `.`, no `--`). Hive itself allows `--`, and a few accounts have it: their ops are ignored, and from `NFT_BLOCK` (§5) they cannot lock an order or an NFT either (§5.7).
- **Token metadata:** `name <= 64B`, `description <= 280B` (neither may contain control characters or Unicode bidi overrides), `icon_url <= 256B` (`https://` or `ipfs://`), `website <= 256B` (`https://`), `metadata_uri <= 256B` (`https://` or `ipfs://`). From block `112,553,450`, `token.create` and `token.set_meta` also reject a `name` containing an invisible format character (Unicode category `Cf`, e.g. `U+200B..U+200F`, `U+2060..U+2064`, `U+FEFF`, plus the Hangul filler letters) or made only of combining marks (and whitespace).
- **Optional L2 memos** (`token.issue`, `token.issue_many`, `token.transfer`, `token.transfer_many`, `token.burn`, `token.distribute_stakers`): `<= 256B`, no control or bidi characters.

## 3. Operations & Native L1 Triggers

### 3.1 Tokens
- **Symbol Reservation (L1 `transfer`):** Send `>= 50.000 HIVE` (`50_000` raw) to `@hive-swap.com` with memo `hivedex:reserve:<SYMBOL>` (for an NFT collection, to `@hive-swap-fees` instead, §5.2). Reserves `<SYMBOL>` for `from` for `1_000` blocks. Rejected while the symbol exists or another reservation is still active. Reservation and `token.create` can be batched in one atomic Hive L1 transaction.
- **`token.create`:** Consumes the sender's active reservation. Immutable fields: `precision`, `max_supply`, `mintable`, optional `initial_supply` (minted to the creator; must be `> 0` if `!mintable` and there is no `hp_launch`), optional `unstake_cooldown_blocks` (`0` = staking disabled, which only `token.enable_staking` can change, or `1_200..=806_400`), optional `metadata`, optional `hp_launch` (§3.2).
- **`token.issue`:** Issuer mints `amount > 0` to `to != @null` while `mintable` and `supply + amount <= max_supply`.
- **`token.issue_many`:** (Active from `BATCH_TOKEN_OPS_ACTIVATION_BLOCK`.) Issuer atomically mints `1..=200` compact `[to, amount]` recipient entries (`amount > 0`, `to != @null`) while `mintable` and `supply + total <= max_supply`. Duplicate recipients are allowed and summed; emits one summary `token.issued_many` event (`symbol`, `total_amount`, `count`, `recipients`, `memo`).
- **`token.renounce_mint`:** Issuer irreversibly sets `mintable = false`.
- **`token.transfer_issuer`:** Issuer hands the role to `new_issuer`; `@null` also sets `mintable = false` and freezes metadata.
- **`token.transfer`:** Moves `amount > 0` from `sender` to `to` (`to != sender`, `to != @null`).
- **`token.transfer_many`:** (Active from `BATCH_TOKEN_OPS_ACTIVATION_BLOCK`.) Atomically moves `1..=200` compact `[to, amount]` recipient entries (`amount > 0`, `to != sender`, `to != @null`) from `sender` when balance `>= total`. Duplicate recipients are allowed and summed; emits one summary `token.transferred_many` event (`symbol`, `total_amount`, `count`, `recipients`, `memo`).
- **`token.burn`:** Burns `amount > 0` from `sender` and reduces `supply`.
- **`token.set_meta`:** Issuer replaces `metadata`, at most once per `100` blocks.
- **`token.enable_staking`:** (Active from `NFT_ACTIVATION_BLOCK`.) Issuer turns staking on for a token whose `unstake_cooldown_blocks` is `0`, by setting it to `1_200..=806_400`. It works once and cannot be undone, and changes nothing else: an HP launch without `stake_on_claim` keeps paying liquid tokens. Emits `token.staking_enabled` (`symbol`, `unstake_cooldown_blocks`).
- **Staking & delegation** (only when `unstake_cooldown_blocks > 0`, zero protocol inflation):
  - **`token.stake`:** Liquid -> staked, optionally to another account (`to != @null`).
  - **`token.stake_many`:** (Active from `BATCH_TOKEN_OPS_ACTIVATION_BLOCK`.) Atomically stakes `1..=200` compact `[to, amount]` recipient entries (`amount > 0`, `to != @null`) from `sender`'s liquid balance when balance `>= total` and staking is enabled. Duplicate recipients are allowed and summed; updates O(1) staker reward debt and emits one summary `token.staked_many` event (`symbol`, `total_amount`, `count`, `recipients`, `memo`).
  - **`token.unstake`:** Owned stake enters a cooldown queue (max `10` pending unstakes/undelegates per `(account, symbol)`) and returns to liquid balance at `block_num + unstake_cooldown_blocks`.
  - **`token.cancel_unstake`:** Cancels a pending `unstake` (not an `undelegate`) before it matures and returns it to staked balance.
  - **`token.delegate`:** Lends stake weight to `to` (`to != sender`, `to != @null`) without transferring ownership.
  - **`token.undelegate`:** Removes delegated weight from `from` at once; the tokens return to the owner's stake after the cooldown.
  - **`token.distribute_stakers`:** Sender pays `amount` of liquid tokens pro-rata to all owned stake in O(1) (`acc_reward_per_share`).
  - **`token.claim_stake_rewards`:** Moves the sender's accrued staker rewards to liquid balance.
  - From block `112,649,500`, a claim (`token.claim_stake_rewards` or `token.claim_launch`) sets `reward_debt = max(reward_debt, floor(stake * acc / 10^18))`, so it never lowers the rounded-up debt recorded when the stake or delegation last changed. If the payout is capped by what the pool has left, the unpaid part stays in `pending_claimable`. Before that block a claim set `reward_debt` to the rounded-down value and cleared `pending_claimable`.
  - **Snapshot RPC:** `GET /v1/stakers/{symbol}` returns indexed effective stake (`staked + delegated_in`).

### 3.2 HP Delegation Fair Launches (`token.create` with `hp_launch`)
- Config: `delegatee` (must equal the creator from block `112,550,500`; never `@null`), `duration_blocks` (`28_800..=52_560_000`), `start_delay_blocks` (`0..=201_600`), `emission_curve` (`flat` | `decay` | `halving`), `stake_on_claim` (requires staking enabled).
- Requires `mintable = false`; `initial_supply` (creator allocation) `<= 20%` of `max_supply`; the rest (`launch_supply > 0`) is emitted to HP delegators. At most `3` active launches per delegatee.
- Every L1 `delegate_vesting_shares` to `delegatee` updates the delegator's share. Emission only advances while some HP is delegated, so the full `launch_supply` reaches delegators. A launch is finished once `duration_blocks` active blocks have elapsed.
- **`token.claim_launch`:** Mints the sender's accrued launch rewards (liquid, or staked if `stake_on_claim`).
- From block `112,553,450`, a finished launch is removed from the delegatee index the first time a delegation to that delegatee, a `token.claim_launch` for it, or a new launch by that delegatee touches it. Later delegation changes are ignored (they could not change rewards any more); rewards already earned stay claimable.

### 3.3 Native L1 HIVE Orderbook (Zero-Custody Claim-Lock)
- **`order.create`:** Seller locks `sell_amount > 0` of `token`, asking `want_hive >= 0.100 HIVE` (raw L1 units), `min_fill_hive` (`0.100 HIVE..=want_hive`, default `0.100`; all three were `1.000 HIVE` before block `112,554,200`), `expiry_block` `60..=864_000` blocks ahead. Max `25` open orders per `(account, token)` before block `112,810,000` (and `2_000` per account globally); from block `112,810,000` (`STAKED_ORDER_LIMITS_ACTIVATION_BLOCK`), the per-market cap scales with the seller's effective `SWAP` stake (`staked + delegated_in`, 8 decimals): `0 -> 25`, `100+ -> 50`, `1,000+ -> 100`, `10,000+ -> 200`, `50,000+ -> 300` open orders per market (global ceiling remains `2_000`). Unstaking or undelegating while above the base cap is allowed; existing orders stay valid, and new orders above the account's current tier are rejected.
- **`order.cancel`:** Seller returns the unclaimed `sell_available` and closes the order. Tokens under active claims stay reserved for those claims.
- **Claim lock (L1 `transfer` to `@hive-swap-fees`):** Memo `hivedex:claim:<order_id>:<hive_amount>[:<fee_to>[:<fee_bps>]]`, paying at least `max(0.001 HIVE, ceil(hive_amount * 10 / 10_000))` in HIVE (the floor was `0.010 HIVE` before block `112,554,200`). Requirements: order open, `order.expiry_block >= block_num + 30`, `from != seller`, `0 < hive_amount <= remaining HIVE value`, and `hive_amount >= min_fill_hive` unless it takes the whole remainder. Reserves `token_amount = floor(hive_amount * sell_total / want_hive)` (the full `sell_available` on a whole-remainder claim) for `from` until `expires_block = block_num + 60`.
  - `expected_hive`, the amount the fill must pay: before block `112,649,500` it is `hive_amount`. From block `112,649,500` it is `ceil(token_amount * want_hive / sell_total)` for a partial claim, which is the exact price of the reserved tokens and never more than `hive_amount`; a whole-remainder claim still expects `hive_amount`. The claim-lock fee and the `min_fill_hive` check keep using `hive_amount`. Read `expected_hive` from the claim (or the `order.claimed` event) before paying; paying `hive_amount` still settles, with the difference kept by the seller.
  - `fee_to` is an optional partner account. With no `fee_bps`, the partner fee is `25` bps; `fee_bps` may be `0..=75`. `fee_to` equal to the buyer, the seller, `@null` or `@hive-swap-fees`, or `fee_bps = 0`, means no partner fee.
- **Order fill (L1 `transfer` buyer -> seller):** Memo `hivedex:fill:<claim_id>`, paid in HIVE from `claim.buyer` to `claim.seller`.
  - Before block `112,553,450`: the amount must equal `expected_hive` exactly and `block_num < expires_block`.
  - From block `112,553,450`: the fill is accepted when `block_num <= expires_block` (inclusive) and `amount >= expected_hive`; any overpayment stays with the seller, and the token amounts are unchanged.
  - Settlement releases `token_amount` to the buyer minus fees (§3.5).
- **Late fill (from block `112,553,450`):** A `hivedex:fill:<claim_id>` payment from the buyer to the seller of at least `expected_hive` for a claim that has already expired settles if the order is still open, has not reached its `expiry_block`, and still has `sell_available >= token_amount`. The tokens come out of `sell_available` (where the expiry hook returned them) with the same fees as a normal fill. Otherwise nothing changes.
- **Unmatched fills:** Any `hivedex:fill:` or `hivedex:fill_intent:` transfer that settles nothing (wrong amount, asset, sender or recipient; unknown, filled or unsettleable claim or intent; non-canonical memo) is recorded as a `fill.unmatched` event with `tx_id`, `from`, `to`, `amount`, `asset`, `memo`, `reason` and the claim or intent id (max `64` per block). Events are not consensus state, so this does not affect `state_root`.

### 3.4 1-Click Sell Intents & Expiry Hooks
- **`intent.sell`:** Locks `sell_amount > 0` of `token` for a designated `solver` (`!= sender`, `!= @null`) to pay `>= min_hive` (`>= 0.100 HIVE`) to the seller by `expiry_block` (`5..=120` blocks ahead). Optional `fee_to` / `fee_bps` (`0..=75`; `fee_to` without `fee_bps` = `25` bps). Max `10` open intents per `(account, token)` and `200` per account.
- **Intent fill (L1 `transfer` solver -> seller):** Memo `hivedex:fill_intent:<intent_id>`, `amount >= min_hive`. Before block `112,553,450` it must arrive at `block_num < expiry_block`; from that block, at `block_num <= expiry_block`.
- **`intent.cancel`:** Seller reclaims an open intent only after its fill window has closed.
- **Expiry hooks** (start of every block, O(K) indexed, at most `500` per kind per block): expired claims return their tokens to the order if it is still open and before its `expiry_block`, otherwise to the seller; orders past `expiry_block` refund `sell_available` to the seller; expired intents refund the seller; matured unstakes/undelegates are released. Before block `112,553,450` a claim or intent is expired at the start of its expiry block; from that block, at the start of the block after it.

### 3.5 Fees
- **Trade fee:** every order fill and intent fill pays `ceil(token_amount * 25 / 10_000)` (`0.25%`) to `@hive-swap-fees`, capped at `token_amount - 1`.
- **Partner fee:** `ceil(token_amount * fee_bps / 10_000)` to `fee_to`, capped so the buyer or solver receives at least `1` raw unit. Total fees are at most `1.00%`.
- **Claim lock fee:** paid in L1 HIVE to `@hive-swap-fees` (§3.3); kept whether or not the claim is filled.
- **Symbol reservation:** `>= 50.000 HIVE` to `@hive-swap.com` (§3.1).

## 4. State Root, Pruning & Upgrades

- **Rolling `state_root`:** `blake3(prev_state_root || block_num_be || block_id || canonical_mutations_bytes)`. Historical roots are served via `GET /v1/state-root/{block}` for multi-node verification.
- **Full Checkpoint Root:** Every `1_000` blocks, a framed streaming Blake3 over all sorted consensus tables (tokens, reservations, balances, stakes, delegations, unstakes, HP delegators, staker reward accounts, orders, claims, intents). From block `112,553,450` it also covers the `next_order_id` / `next_claim_id` / `next_intent_id` / `next_unstake_id` counters and the index tables `account_open_orders`, `account_open_intents`, `account_pending_unstakes`, `hp_launches_by_delegatee`, `stakers_by_symbol`, `open_orders_by_expiry`, `active_claims_by_expiry`, `open_intents_by_expiry` and `pending_unstakes_by_unlock`.
- **Node Challenge (non-consensus):** At each checkpoint a node also hashes the same full-state traversal under the domain `hivedex:challenge-digest:v1` and keeps that private digest for the last 3 checkpoints. It is never served and never enters `state_root` or `checkpoint_root`. `GET /v1/challenge?operator&nonce&block` returns `blake3("hivedex:challenge:v1" || operator || nonce || block_be || digest)` (each field length-framed); the public listener answers only for the node's configured `HIVEDEX_OPERATOR_ACCOUNT`, the internal listener for any operator. Node rewards require a matching answer for the on-chain announcer account.
- **History Pruning, Archive Mode & OHLCV Candles:** Non-consensus `EVENTS`, `TX_RESULTS` and short-timeframe candles (`5m` > 7d, `15m` > 30d, `1h` > 180d; `4h` & `1d` kept forever) are pruned by default (`HIVEDEX_HISTORY_DAYS=7`) with daily `redb` compaction. `HIVEDEX_HISTORY_DAYS=0` enables **Full Archive Mode**, with no change to `state_root` or `checkpoint_root`.
- **Finished-record pruning (consensus, from block `112,760,000`, `STATE_PRUNE_ACTIVATION_BLOCK`):** Orders, claims, intents and unstakes that can no longer change are removed from the consensus tables, so `checkpoint_root` covers live records only. At the start of a block, after the expiry hooks, at most `1,000` due records are examined in `(due_block, table, id)` order (tables in the order orders, claims, intents, unstakes). A record is due `230,400` blocks (`TERMINAL_RECORD_RETENTION_BLOCKS`, ~8 days) after the block that last wrote it in a finished status; records that finished before the activation block are due `230,400` blocks after it. A due record is removed if it is: an order that is not `open` and has `sell_claimed = 0`; a `filled` claim; an `expired` claim whose order is not `open` or no longer exists; an intent that is not `open`; an unstake that is not `pending`. An `expired` claim whose order is still `open` can be paid late (§3.3), so it is examined again `230,400` blocks after that order's `expiry_block`. A record written in the same block is skipped and becomes due again `230,400` blocks later. Removed ids are part of the block's mutations and so of `state_root`; ids are never reused. An op or memo that names a removed record is rejected like one that names an unknown id. `GET /v1/orders`, `/v1/intents` and claim queries stop returning removed records; their events remain for as long as a node keeps history.
- **On-Chain Usage Leaderboard (non-consensus):** `GET /v1/leaderboard/usage?window_blocks=<N>&limit=<L>` deterministically aggregates fee-backed HIVE volume from `order.filled`, `intent.filled` (`SWAP`), and `l1.swap` events within the retention window (excluding self-trades and system accounts, capping single events at `250,000 HIVE`), producing identical rankings on every `hivedexd` node without external APIs or price oracles. At most the 20,000 newest scored events of the window are read; when the window holds more, the response carries `truncated: true` and the rows cover only those.
- **Upgrades:** Consensus changes activate at hardcoded Hive block heights; blocks below a height replay under the old rules unchanged. Planned consensus upgrades require a minimum **72-hour (~86,400-block)** lead time between the signed release tag and activation height (emergency security fixes excepted).

| Activation block | Constant | Change |
| --- | --- | --- |
| `112,550,500` | `HP_DELEGATEE_SELF_ENFORCE_BLOCK` | HP launch `delegatee` must be the token creator. |
| `112,553,450` | `SECURITY_V2_ACTIVATION_BLOCK` | Inclusive claim/intent fill expiry; overpaid and late order fills; canonical memo numbers; invisible/combining-only token names rejected; finished HP launches pruned from the delegatee index; checkpoint covers id counters and index tables. |
| `112,554,200` | `UNIFIED_MIN_TRADE_ACTIVATION_BLOCK` | Standing sell orders (`order.create` `want_hive` and default/min `min_fill_hive`) lowered from `1.000 HIVE` to `0.100 HIVE` (matching `intent.sell`); minimum claim-lock fee floor lowered from `0.010 HIVE` to `0.001 HIVE` (keeping `0.10%` unchanged for >= 10 HIVE claims). |
| `112,604,500` | `SECURITY_V3_ACTIVATION_BLOCK` | Finished HP-launch delegations short-circuit after index pruning; stale backlogged Active claims rejected on cancelled/expired orders; per-block expiry cap raised to `5,000`; metadata URLs and descriptions reject invisible Unicode format (`Cf`) characters. |
| `112,606,500` | `BATCH_TOKEN_OPS_ACTIVATION_BLOCK` | Atomic batch ops `token.transfer_many`, `token.issue_many`, and `token.stake_many` (`1..=200` compact `[to, amount]` recipients per `custom_json`, duplicate recipients summed, single expandable summary event). |
| `112,649,500` | `SECURITY_V4_ACTIVATION_BLOCK` | Reward claims (`token.claim_stake_rewards`, `token.claim_launch`) never lower `reward_debt` and keep a capped payout's remainder in `pending_claimable`; a partial `hivedex:claim` expects the exact price of the tokens it reserves (`ceil(token_amount * want_hive / sell_total)`). |
| `112,760,000` | `STATE_PRUNE_ACTIVATION_BLOCK` | Finished orders, claims, intents and unstakes are removed from consensus state `230,400` blocks after they were last written, at most `1,000` per block (§4). |
| `112,770,000` | `SECURITY_V5_ACTIVATION_BLOCK` | `token.distribute_stakers` and HP launch emission carry forward scaled division remainders (`acc_remainder`) so no reward dust is lost on high-stake/high-vest pools; order fills leaving unclaimable dust (`sell_available > 0`, `sell_claimed == 0`, `floor(rem_hive) == 0`) refund the dust to the seller and close the order; partial claims whose price is lowered by `SECURITY_V4` must still satisfy `order.min_fill_hive`. |
| `112,810,000` | `STAKED_ORDER_LIMITS_ACTIVATION_BLOCK` | Per-market open sell order limit (`order.create`) scales with the seller's effective `SWAP` stake (`staked + delegated_in`, 8 decimals): `0 -> 25`, `100+ -> 50`, `1,000+ -> 100`, `10,000+ -> 200`, `50,000+ -> 300` (global ceiling remains `2,000`). |
| `113,150,000` | `NFT_ACTIVATION_BLOCK` | NFT collections: `nft.*` ops and `hivedex:nft_*` memos (§5), with the changes to existing rules in §5.7; `token.enable_staking` turns staking on for an existing token (§3.1). |

## 5. NFT Collections

Active from block `113,150,000` (`NFT_ACTIVATION_BLOCK`), called `NFT_BLOCK` below. Before that height every `nft.*` op, `hivedex:nft_*` memo and `token.enable_staking` (§3.1) is ignored exactly as earlier releases ignore it, and nothing here changes any earlier `state_root`.

### 5.1 Records & Limits

- **Collection:** `symbol`, `issuer`, `metadata`, `capacity`, `royalty_bps`, `mutable_props`, `minters`, `editors`, `mint_closed`, `created_block`, `last_meta_block`, and the counters `used`, `last_id`, `last_type`. `symbol`, `royalty_bps` and `mutable_props` never change, and `capacity` can only grow (§5.2).
- **Type** (what an item is): `type` (numbered `1, 2, 3...` in the order added), `name`, `image`, `rarity`, `metadata_uri`, `max_supply` (optional edition size), `minted`, `in_pack` (it is in some pack's table), and an optional pack table. Nobody can edit or delete a type.
- **NFT** (one copy): `id`, `owner`, `type`, `props`, `minted_block`, and at most one each of `listing`, `lock` and `rental`. A listing keeps the block it was made in as `listed_block`, which no rule uses.
- **Capacity** is how many NFTs may exist **at the same time**, not how many can ever be minted. An NFT uses `1` unit. A pack uses as many units as it has `items`, from mint until it is opened, so opening can never fail for lack of room. Burning frees units. `used <= capacity` always holds.
- **Edition size** (`max_supply` of a type) is how many copies can **ever** be minted. Burning does not free it.
- **Ids** are integers, unique within a collection and strictly increasing, so a burned id never returns. A mint may choose an id up to `2^52`; otherwise the id is `last_id + 1`. Automatic ids may pass `2^52`, so no chosen id can block later mints or pack openings.
- **Expiry is evaluated when a record is used**, with no hooks or prune queues. A listing is open while `block_num < listing.expiry_block`, a lock is active while `block_num <= lock.expires_block`, and a rental is active while `block_num < rental.until_block`, or without end while that is `null` (§5.5). An expired one counts as absent, except for late payment (§5.4).
- **Text:** `name` is `1..=64` bytes, `rarity` `0..=32`, `props` `0..=512`, all under the same character rules as a token `name` (§2). `props` is free text to the protocol; §5.10 is an optional standard for stats.
- **Artwork addresses:** `image` (required) and `metadata_uri` (optional) are an IPFS or an `https://` address. Nodes never fetch it, so they do not know whether the file exists.
  - **IPFS**, at most `128` bytes: `ipfs://`, then a CID, then an optional path. The CID is `Qm` plus 44 base58btc characters, or `b` plus `58..=100` characters from `a-z2-7`. A path has non-empty segments of `A-Z a-z 0-9 . _ ~ -`, none of them `.` or `..`. The content of an IPFS address cannot change.
  - **`https://`**, at most `256` bytes: a host name with at least one `.` and no empty part (`A-Z a-z 0-9 . -`, and `:` for a port), then nothing, or `/`, `?` or `#` and any visible ASCII characters except `" < > \ ^ `` ` `` { | }`. No user name before the host. Whoever runs that server can change or remove the file at any time, so clients should say so next to the NFT.
  - Any other scheme, including `http://`, is rejected.

### 5.2 Operations

Every op needs exactly 1 Active authority, except that an editor may sign `nft.set_props` with 1 Posting authority instead. Ids, types and block counts are JSON integers; HIVE amounts are canonical strings (§2). **Every op is all-or-nothing**: one invalid entry rejects the whole op, and so does a field that is not listed here, so a misspelled `rent_blocks` never becomes a sale. Lists reject duplicate ids. The `8192`-byte payload limit (§1) also applies, so a list of very long entries may have to be split below its maximum count.

| Op | Sender | Fields and rules |
| --- | --- | --- |
| `nft.create_collection` | Reserver | `symbol`, `capacity`, `royalty_bps` (`0..=1_000`), `mutable_props`, `metadata`, optional `minters` and `editors`. Consumes the sender's active reservation, paid to `@hive-swap-fees`. `1 <= capacity <= min(1_000_000, 10_000 * floor(paid_hive / 50.000 HIVE))`. The symbol must not be a token or a collection. |
| `nft.add_types` | Issuer | `symbol`, `types`: `1..=20` of `{name, image, rarity?, metadata_uri?, max_supply?}`. At most `min(capacity, 10_000)` types per collection. `max_supply`, if set, is `>= 1`. Rejected once minting is closed. |
| `nft.set_pack` | Issuer | `symbol`, `type`, `items` (`1..=10`), `table`: `1..=300` of `[type, weight]` (§5.6). |
| `nft.mint` | Issuer or minter | `symbol`, `items`: `1..=100` of `{to, type, id?, props?}`, processed in order. `to != @null`. Must fit `capacity` and each type's `max_supply`. Rejected for a pack-only type (§5.6) or once minting is closed. |
| `nft.set_props` | Issuer, minter or editor | `symbol`, `items`: `1..=50` of `{id, props}`. A Posting authority counts only for an editor. Only if `mutable_props`. Rejected if any NFT has an active lock; allowed while listed, rented or lent out. |
| `nft.set_minters` | Issuer | `symbol`, `minters`: `0..=10` distinct accounts, not `@null`. Replaces the list. |
| `nft.set_editors` | Issuer | `symbol`, `editors`: `0..=10` distinct accounts, not `@null`. Replaces the list. Editors can use `nft.set_props` and nothing else. |
| `nft.set_meta` | Issuer | `symbol`, `metadata`. At most once per `100` blocks. |
| `nft.close_mint` | Issuer | `symbol`. Permanently ends `nft.mint`, `nft.add_types` and `nft.set_pack`. Packs can still be opened. |
| `nft.transfer_issuer` | Issuer | `symbol`, `new_issuer`. Clears `minters` and `editors`. `@null` also closes minting and freezes metadata, properties and royalties for good. |
| `nft.transfer` | Owner | `symbol`, `ids` (`1..=50`), `to` (not the sender, not `@null`), optional `memo`. |
| `nft.burn` | Owner | `symbol`, `ids` (`1..=50`), optional `memo`. |
| `nft.list` | Owner | `symbol`, `ids` (`1..=50`), `price_hive` (`0.100..=1_000_000_000.000 HIVE`, for each NFT), `expiry_block` (`60..=864_000` blocks ahead), optional `rent_blocks`. Replaces an existing listing. |
| `nft.unlist` | Owner | `symbol`, `ids` (`1..=50`), all currently holding a listing record. |
| `nft.delegate` | Owner | `symbol`, `ids` (`1..=50`), `to` (not the sender, not `@null`). Lends NFTs for free (§5.5). Not for packs. |
| `nft.undelegate` | Owner | `symbol`, `ids` (`1..=50`), all lent out and not asked back yet. They come back `28_800` blocks (1 day) later (§5.5). |
| `nft.open` | Owner | `symbol`, `ids`: `1..=10` packs of the same type, opened in the order given (§5.6). |

- **Paying for a collection:** both payments are L1 `transfer`s of HIVE to `@hive-swap-fees`, at `50.000 HIVE` for every `10_000` NFTs.
  - **To create it:** `hivedex:reserve:<SYMBOL>`, under the rules of §3.1 apart from the recipient. A symbol reserved this way cannot be used by `token.create`, and one paid to `@hive-swap.com` cannot be used by `nft.create_collection`.
  - **To add room later:** `hivedex:nft_expand:<SYMBOL>`, from the issuer, at any time until minting is closed. `capacity` grows by `10_000 * floor(paid_hive / 50.000 HIVE)`, but never past `1_000_000`. Anything paid beyond that, or for part of a block of `10_000`, is not refunded. Editions (`max_supply`) do not change.
- **Collection metadata** uses the token metadata rules (§2) with three changes: `name` is required, and `icon_url` and `metadata_uri` must be empty or an artwork address as in §5.1.
- **What blocks an owner's op:** `transfer`, `burn`, `open` and `delegate` are rejected while the NFT has an open listing, an active lock or an active rental. `list` and `unlist` are rejected during an active lock or rental. A lent NFT counts as rented. Any successful owner op also deletes that NFT's old lock.
- **Memos** follow the existing L2 memo rules (§2).

```json
{"op":"nft.create_collection","symbol":"KNIGHT","capacity":10000,"royalty_bps":500,"mutable_props":true,"metadata":{"name":"Knights"},"minters":["knight.game"]}
{"op":"nft.add_types","symbol":"KNIGHT","types":[{"name":"Iron Sword","image":"ipfs://bafk.../sword.png","rarity":"Common"},{"name":"Dragon Blade","image":"ipfs://bafk.../blade.png","rarity":"Legendary","max_supply":100}]}
{"op":"nft.mint","symbol":"KNIGHT","items":[{"to":"alice","type":1},{"to":"bob","type":1,"id":5001,"props":"{\"level\":3,\"class\":\"Mage\"}"}]}
{"op":"nft.list","symbol":"KNIGHT","ids":[5001],"price_hive":"10000","expiry_block":113000000}
```

### 5.3 Buying & Renting: the Lock

HIVE cannot be escrowed without custody, so a purchase is a lock followed by a payment, as for orders (§3.3).

- **Lock memos** (L1 `transfer` of HIVE to `@hive-swap-fees`):
  - Buy: `hivedex:nft_claim:<SYMBOL>:<id>:<price_raw>`
  - Rent: `hivedex:nft_rent:<SYMBOL>:<id>:<price_raw>:<rent_blocks>`
- **Lock fee:** at least `max(0.001 HIVE, ceil(price * 10 / 10_000))`, on top of the price. It is never refunded.
- **Requirements:** the listing is open with `expiry_block >= block_num + 30`; no active lock; the memo's price, kind and `rent_blocks` equal the listing's; the buyer is neither the owner nor `@hive-swap-fees`, and its name is one that ops accept (§2).
- **The lock** lasts until `expires_block = block_num + 60` and stores everything the payment needs, so later changes to the issuer cannot affect it:
  - `fee = ceil(price * 100 / 10_000)` (`1%`), to `@hive-swap-fees` or split with a partner (§5.4).
  - `royalty = floor(price * royalty_bps / 10_000)` to the issuer. It is `0` if the issuer is the buyer, the seller or `@null`.
  - `seller_amount = price - fee - royalty` to the seller.

### 5.4 Buying & Renting: the Payment

The buyer sends these in **one Hive transaction**, all in HIVE. Hive applies all of them or none.

| Memo | To | Amount |
| --- | --- | --- |
| `hivedex:nft_fill:<SYMBOL>:<id>` | seller | `>= seller_amount` |
| `hivedex:nft_royalty:<SYMBOL>:<id>` | royalty recipient | `>= royalty` (omit when `0`) |
| `hivedex:nft_fee:<SYMBOL>:<id>` | `@hive-swap-fees` | `>= fee`, or `>= fee - floor(fee / 2)` with a partner |
| `hivedex:nft_partner:<SYMBOL>:<id>` | partner (optional) | `>= floor(fee / 2)` |

- **Settlement** happens at the `nft_fill` transfer. It requires a lock held by the sender, and one single matching transfer from the same sender in the same transaction for the fee, the partner if there is one, and the royalty if due. Their order in the transaction does not matter. Amounts are never added together across transfers, and overpayment stays with the recipient. One transaction can settle the same NFT only once. An `nft_royalty`, `nft_fee` or `nft_partner` transfer does nothing alone.
- **Partner:** the site where the sale is made may take `floor(fee / 2)`; `@hive-swap-fees` always gets the rest. The total stays `1%`. The partner can be any account except the buyer. A partner transfer that is too small, or a `fee` too small to split (`floor(fee / 2) = 0`), counts as no partner, and the whole fee is due to `@hive-swap-fees`.
- **Sale:** the buyer becomes the owner, and the listing and lock are deleted.
- **Rental:** `rental = {renter: buyer, until_block: block_num + rent_blocks}`, and the listing and lock are deleted. The owner does not change.
- **Late payment:** after `expires_block`, the payment still settles if this buyer's lock is still on the NFT and the listing is still open. Another buyer's lock, or any owner op, will have replaced or deleted it.
- **A payment that does not settle cannot be reversed by the protocol**, because it already went to the seller on Hive. It is recorded as a local `fill.unmatched` event (§3.3). Clients must read the lock from a verified node before paying, stop well before `expires_block`, and never send the lock and the payment together: if another buyer's lock lands first, the payment is lost.
- **Example:** price `10.000`, royalty `5%`. Lock fee `0.010`; then `9.400` to the seller, `0.500` to the creator and `0.100` in fees (with a partner: `0.050` to the partner, `0.050` to `@hive-swap-fees`). The buyer pays `10.010 HIVE` in total.

### 5.5 Rentals & Lending

`rental` says who may use an NFT instead of its owner: `renter`, until `until_block`. It has two sources, and a game treats both the same.

- **Rented** through the marketplace (§5.3, §5.4), for a price and a fixed time.
  - `rent_blocks` is `28_800..=2_592_000` (1 to 90 days).
  - It ends by itself at `until_block`. Neither side can end it early.
- **Lent** by the owner with `nft.delegate`, for free, to an account of their choice: `rental = {renter: to, until_block: null}`.
  - It has no end until the owner sends `nft.undelegate`, which sets `until_block = block_num + 28_800` (1 day). Only the owner can, once, and never for a rental that was paid for.
  - That day gives the borrower notice, and keeps one copy from serving many accounts within a day.
- The renter or borrower cannot transfer, list, burn, open or lend the NFT, and the owner cannot either until it is over. Packs cannot be rented out or lent.
- The protocol only records who that is. Each game decides what a renter may do, by reading `rental` from a node.

### 5.6 Packs

- **`nft.set_pack`** turns a type into a pack, once, before any copy is minted. Every type in `table` must exist, appear once, and not be a pack; a type already in a table cannot become a pack. `weight` is `1..=1_000_000`. At least one type in the table must have no `max_supply`, so there is always something to draw.
- **Pack-only types:** a type with a `max_supply` that appears in a pack table can no longer be minted directly. This stops an issuer minting out the rare copies that pack buyers were promised a chance at.
- **`nft.open`** burns the pack and mints its contents to the owner in the same op. There is no second step. Several packs in one op are opened one after another, each seeing the copies used by those before it.
- **Contents:** for each item `i = 0..items`:
  1. Take the table entries, in table order, whose type still has copies left.
  2. `h = blake3("hivedex:nft-pack:v1" || block_id || symbol || pack_id || i)`, each field framed as its byte length (`u64` big-endian) followed by its bytes. `block_id` is the 20-byte id of the Hive block containing the op; integers are `u64` big-endian.
  3. `n = h mod (sum of those weights)`, reading `h` as a big-endian 256-bit integer.
  4. The entry whose cumulative weight range contains `n` is minted with an automatic id and empty `props`.
- **Verifiable:** the block id does not exist when the player signs, and it is public afterwards, so anyone can recompute the contents. An opened pack is gone, so there is no second try. Nodes apply only irreversible blocks, so a result shown by a node is final.

### 5.7 Changes to Existing Rules (from `NFT_BLOCK`)

- `hivedex:reserve:<SYMBOL>` and `token.create` are also rejected while a collection has that symbol.
- `checkpoint_root` also covers, after everything it covers today, the whole collection table and then a running total of every type and NFT, so a node never has to read them all:
  - Each stored record gives 2,048 bytes: the BLAKE3 extended output of `"hivedex:nft-record:v1" || table || symbol || id || record`, framed as in §5.6. `table` is `nft_types` or `nfts`, and `record` is the stored JSON.
  - Those bytes are read as 1,024 little-endian 16-bit numbers. The total is their sum over all records, number by number, modulo `2^16` (LtHash, 1,024 x 16 bits). It starts at zero; a changed record is subtracted and added again.
  - The checkpoint takes the label `nft_records` and then the 2,048 bytes of the total, both framed.
  - Because records are not read again, one damaged on a node's own disk is noticed when it next changes, not at the next checkpoint.
- `hivedex:claim:` (§3.3) is also rejected if the buyer's name is one that ops do not accept (§2), as that buyer could never use the tokens.
- Lookup indexes by owner, buyer and renter are local and not part of consensus.
- An `nft_expand`, `nft_claim`, `nft_rent` or `nft_fill` transfer that achieves nothing, for example paid in HBD, is recorded as a local `fill.unmatched` event under the existing limit of `64` per block. So is a `hivedex:reserve:` transfer of the full price that came too late for its symbol.
- NFT sales and rentals do not count towards `GET /v1/leaderboard/usage`.

### 5.8 Events

Events are hashed into `state_root`. Each has `symbol`, plus:

| Event | Actor | Details |
| --- | --- | --- |
| `nft.collection_created` | issuer | `capacity`, `royalty_bps`, `mutable_props` |
| `nft.capacity_added` | issuer | `added`, `capacity` (the new total) |
| `nft.types_added` | issuer | `first_type`, `count` |
| `nft.pack_set` | issuer | `type`, `items` |
| `nft.minted` | sender | `items` (`[to, type, id]`), `recipients` (`[to, count]`) |
| `nft.props_set` | sender | `ids` |
| `nft.minters_set`, `nft.editors_set`, `nft.meta_updated`, `nft.mint_closed` | issuer | `minters` for the first, `editors` for the second |
| `nft.issuer_transferred` | issuer | `new_issuer` |
| `nft.transferred` | owner | `to`, `ids`, `memo` |
| `nft.burned` | owner | `ids`, `memo` |
| `nft.listed` | owner | `ids`, `price_hive`, `expiry_block`, `rent_blocks` |
| `nft.unlisted` | owner | `ids` |
| `nft.locked` | buyer | `id`, `seller`, `price_hive`, `seller_amount`, `royalty`, `royalty_to`, `fee`, `rent_blocks`, `expires_block`. `royalty_to` is `null` when `royalty` is `0` |
| `nft.sold` | buyer | `id`, `seller`, `price_hive`, `royalty`, `royalty_to`, `fee` (all of it), `partner_fee`, `partner_fee_to` |
| `nft.rented` | buyer | as `nft.sold`, plus `until_block` |
| `nft.delegated` | owner | `to`, `ids` |
| `nft.undelegated` | owner | `ids`, `until_block` |
| `nft.pack_opened` | owner | `pack_id`, `pack_type`, `items` (`[type, id]`), one event per pack |

### 5.9 Known Limits

- **Free transfers avoid fees.** Two people can agree a sale off the market and use `nft.transfer`, or a rental and use `nft.delegate`. Neither protects the one who pays: a lender can ask for the NFT back at any time. Royalties apply to marketplace sales only.
- **Locks can be used to annoy.** Someone can pay the lock fee repeatedly to keep an NFT reserved, as with orders today. A player can also use a second account to lock their own listed NFT and delay a game's `nft.set_props`. Games that can lower an item's value should ignore listed items.
- **Combining and levelling rely on the game.** The player burns first, then the game's minter account mints or edits. The protocol does not force the second step.
- **Minters are trusted.** A minter account can mint up to capacity and, with `mutable_props`, change any NFT's `props`. It cannot move, sell or burn anyone's NFTs.
- **Editors are trusted with stats only.** An editor can change or erase any NFT's `props`, but cannot mint. A game server that only changes stats should use an editor account and its Posting key, so a stolen key cannot mint NFTs or spend funds. Use an account made for this: every app that holds its Posting authority can edit too.
- **Pack odds are weights, not stock.** An issuer can open its own packs and use up limited types. Another pack with the same limited types uses them up too, also one added later. Clients must show how many copies of each limited type are left.
- **The witness producing a block can influence packs opened in it.** By changing what its block contains or how it is signed, a witness running modified software can try many block ids and publish the one it prefers. This is hard to prove. Players and issuers cannot do it without that witness. Collections whose packs hold very valuable items should take this into account.
- **Artwork can disappear.** The chain stores an address, not the file, and an item's address can never be edited. A file on IPFS stays the same for as long as somebody keeps it; one at an `https://` address can also be swapped, also by whoever owns that domain later.

### 5.10 Stats (optional standard)

How to give an NFT stats that every node, site and game reads the same way. **It is optional.** An NFT without stats, or with any other text in `props`, is just as valid.

- **Changing stats go in `props`** as one flat JSON object of `name: value`:

```json
{"level":12,"hp":340,"attack":55,"crit_chance":2.5,"class":"Mage","shiny":true}
```

- **Name:** `1..=32` bytes, used once. Prefer lowercase with `_` between words; sites show `crit_chance` as "Crit chance". Suggested common names: `level`, `xp`, `hp`, `attack`, `defense`, `speed`, `class`.
- **Value:** text, a number between `-(2^53 - 1)` and `2^53 - 1`, or `true`/`false`. No `null`, lists or nested objects. Names and text follow the character rules of §5.1, also when written as JSON escapes.
- **All or nothing:** if any part breaks these rules, readers treat the whole `props` as plain text and show no stats. The op itself still succeeds, so clients should check before signing.
- **Fixed traits go in the type's `metadata_uri`**, a JSON file using the common NFT layout: `{"description": "...", "attributes": [{"trait_type": "class", "value": "Mage"}]}`. These are the same for every copy, and never change if the file is on IPFS. If an NFT has a stat with exactly the same name, the NFT's own value is shown instead.
- **For other apps**, a stat converts to that layout as `{"trait_type": name, "value": value}`, in the order written.
- **Who can change stats:** the issuer, a minter or an editor, only if the collection was created with `mutable_props`. Never the owner, and never while a buyer's lock is active.
- **To change one stat**, send the whole object again: `nft.set_props` replaces `props`. About a dozen full-size `props` fit in one op.
- This section is not a consensus rule, so it can be extended without a network upgrade.
- **What nodes count as a trait** (§5.11): texts of up to `64` bytes, in the first `200` different stat names of a collection by NFT number, or the first `16,000,000 / NFTs` names above 80,000 NFTs.

### 5.11 API

Read-only and not part of consensus. Every answer has `ok`; lists also have `next_cursor` (`null` on the last page), which goes back in as `cursor`. Nodes with the same state give the same bytes, so answers can be compared between nodes; the current block is in `GET /v1/status`. A filtered page can be shorter than `limit`, or empty, and still have more after it.

| Endpoint | Returns |
| --- | --- |
| `GET /v1/nft/collections` | `collections` by symbol, with `floor_hive` (cheapest open sale, or `null`). `limit <= 50` |
| `GET /v1/nft/collections/{symbol}` | One `collection` |
| `GET /v1/nft/collections/{symbol}/types` | `types`, with `minted`, `max_supply`, `pack_only` and any `pack` table (the odds). `limit <= 200` |
| `GET /v1/nft/collections/{symbol}/items` | `items` by id. Filters: `type`, `rarity`, `listed=sale` or `listed=rent` (cheapest first). `limit <= 200`. Or `ids=1,2,3` (up to 50) for just those; any that do not exist are left out |
| `GET /v1/nft/collections/{symbol}/search` | `items` with their `rank`, and the `total` of matches, for marketplace pages (below). `limit <= 200` |
| `GET /v1/nft/collections/{symbol}/traits` | What can be filtered: `rarities` and `traits` with counts, and `total`, `owners`, `for_sale`, `for_rent`. At most `200` rarities, and `50` traits with `2,000` values together, the most common first |
| `GET /v1/nft/collections/{symbol}/items/{id}` | One `item` |
| `GET /v1/nft/accounts/{account}` | `items` for `role=owner` (default), `renter` (rented or borrowed) or `buyer` (locks still to be paid). Optional `symbol`. `limit <= 200` |

- An item includes its type's `name`, `image`, `rarity` and `metadata_uri`, its `props`, and `attributes`: its stats (§5.10) as `[{"trait_type", "value"}]`, or `null` if `props` is plain text.
- **`search` filters**, all optional and combined: `listed`, `type`, `rarities` (JSON list of up to 50), `q` (part of the type's name, or an NFT's number), `min_price` and `max_price` (raw HIVE), and `traits`, a JSON list such as `[{"name":"class","any":["Mage","Rogue"]},{"name":"level","min":10}]`.
- **`search` sorting:** `sort` is `price` (default), `price_desc`, `rarest`, `recent` (latest `listing.listed_block`), `newest` (latest minted), `id`, `stat:<name>` or `stat_desc:<name>` (only NFTs with that number).
- **`rank`** is the place in the collection by the [OpenRarity](https://openrarity.gitbook.io/developers/fundamentals/methodology) method, `1` being the rarest; NFTs that are alike share a place. It counts the type and every text or yes/no stat with up to 200 different values, and changes when stats change or NFTs are minted or burned.
- `search` and `traits` are for browsing. For a collection that takes a node longer than 0.1 s to read (about 100,000 NFTs), filters and ranks can be ten times as old as that reading takes: seconds, or a minute or two for 1,000,000 NFTs. Read NFTs again with `items?ids=` before paying.
- A busy node answers `503` (`BUSY`) after 2 seconds; try again.
- `listing`, `lock` and `rental` appear only while they would still count in the next block. A `lock` holds every amount the buyer must send (§5.4); the seller is `owner`.
- `GET /v1/events?to=<account>` also finds `nft.locked`, `nft.sold` and `nft.rented` events where the account was the seller. `GET /v1/status` reports `nft_activation_block`.
