//! NFT rules (SPEC.md §5) and `token.enable_staking` (§3.1), which starts at the same block. Written
//! before the implementation: every test is a way the feature could fail. Blocks of raw Hive operations go in, and only public results come out, so nothing
//! here depends on how the rules are implemented.
//!
//! "Refused" is checked exactly: a block whose ops are all refused must have the `state_root` of an
//! empty block, so a partial change or a stray event fails the test.

use hivedex_engine::*;
use hivedex_protocol::*;
use redb::ReadableTable;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tempfile::{tempdir, TempDir};

const NFT_BLOCK: u64 = NFT_ACTIVATION_BLOCK;
const MAX_CHOSEN_ID: u64 = 1 << 52;
const IMG: &str = "ipfs://bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";
const FEES: &str = CLAIM_FEE_ACCOUNT;

fn op(sender: &str, body: Value) -> HiveOperation {
    HiveOperation::CustomJson(CustomJsonOp {
        id: PROTOCOL_ID.into(),
        required_auths: vec![sender.into()],
        required_posting_auths: vec![],
        json: body.to_string(),
    })
}

/// The same op signed with the Posting key.
fn posting(sender: &str, body: Value) -> HiveOperation {
    HiveOperation::CustomJson(CustomJsonOp {
        id: PROTOCOL_ID.into(),
        required_auths: vec![],
        required_posting_auths: vec![sender.into()],
        json: body.to_string(),
    })
}

fn pay_in(asset: L1Asset, from: &str, to: &str, raw: u128, memo: &str) -> HiveOperation {
    HiveOperation::Transfer(L1TransferOp {
        from: from.into(),
        to: to.into(),
        amount_raw: raw,
        asset,
        memo: memo.into(),
    })
}

fn pay(from: &str, to: &str, raw: u128, memo: &str) -> HiveOperation {
    pay_in(L1Asset::Hive, from, to, raw, memo)
}

/// One node fed one Hive transaction per block.
struct Sim {
    _dir: TempDir,
    e: Engine,
    next: u64,
    root: Option<String>,
    checkpoint: Option<String>,
}

impl Sim {
    fn at(first_block: u64) -> Self {
        let dir = tempdir().unwrap();
        let e = Engine::open_with_config(dir.path().join("n.redb"), first_block, EngineConfig { history_days: 0 }).unwrap();
        Sim { _dir: dir, e, next: first_block, root: None, checkpoint: None }
    }

    /// Collection `KNIGHT` by `maker` (minter `game`): capacity 100, 5% royalty, editable props.
    /// Type 1 is unlimited, type 2 has an edition of 2.
    fn new() -> Self {
        let mut s = Sim::at(NFT_BLOCK);
        s.create("maker", "KNIGHT", json!({"capacity": 100, "royalty_bps": 500, "mutable_props": true, "minters": ["game"]}));
        s.ok("maker", add_types(json!([
            {"name": "Iron Sword", "image": IMG, "rarity": "Common"},
            {"name": "Dragon Blade", "image": IMG, "rarity": "Legendary", "max_supply": 2}
        ])));
        s
    }

    /// `new()` with NFTs 1..=n of type 1 owned by `alice`.
    fn with_nfts(n: u64) -> Self {
        let mut s = Sim::new();
        s.mint("alice", 1, n);
        s
    }

    fn block_id(num: u64) -> String {
        format!("{num:08x}{}", &blake3::hash(&num.to_be_bytes()).to_hex()[..32])
    }

    /// Apply one block holding one transaction. Returns whether each op succeeded.
    fn send(&mut self, ops: Vec<HiveOperation>) -> Vec<bool> {
        let (b, n) = (self.next, ops.len());
        let tx_id = format!("tx{b}");
        let transactions = if ops.is_empty() {
            vec![]
        } else {
            vec![HiveTransaction { tx_id: tx_id.clone(), operations: ops }]
        };
        let summary = self
            .e
            .apply_block(&HiveBlock {
                block_num: b,
                block_id: Self::block_id(b),
                previous: Self::block_id(b - 1),
                timestamp: "2026-12-15T06:00:00".into(),
                witness: "w1".into(),
                transactions,
            })
            .unwrap();
        self.root = Some(summary.state_root);
        self.checkpoint = summary.checkpoint_root.or(self.checkpoint.take());
        self.next += 1;
        let mut done = vec![false; n];
        for r in self.e.get_tx_results(&tx_id).unwrap().unwrap_or_default() {
            done[r.op_index as usize] = r.ok;
        }
        done
    }

    /// The root the next block gets if nothing in it changes state.
    fn unchanged_root(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(&hex::decode(self.root.as_ref().expect("a block before this one")).unwrap());
        h.update(&self.next.to_be_bytes());
        h.update(Self::block_id(self.next).as_bytes());
        h.finalize().to_hex().to_string()
    }

    #[track_caller]
    fn ok_tx(&mut self, ops: Vec<HiveOperation>) {
        let shown = format!("{ops:?}");
        let done = self.send(ops);
        assert!(done.iter().all(|d| *d), "should be accepted, got {done:?}: {shown}");
    }

    #[track_caller]
    fn no_tx(&mut self, ops: Vec<HiveOperation>) {
        let (shown, want) = (format!("{ops:?}"), self.unchanged_root());
        let done = self.send(ops);
        assert!(done.iter().all(|d| !*d), "should be refused, got {done:?}: {shown}");
        assert_eq!(self.root.as_deref(), Some(want.as_str()), "refused but state changed: {shown}");
    }

    #[track_caller]
    fn ok(&mut self, sender: &str, body: Value) {
        self.ok_tx(vec![op(sender, body)]);
    }

    #[track_caller]
    fn no(&mut self, sender: &str, body: Value) {
        self.no_tx(vec![op(sender, body)]);
    }

    fn skip(&mut self, blocks: u64) {
        for _ in 0..blocks {
            self.send(vec![]);
        }
    }

    #[track_caller]
    fn reserve(&mut self, who: &str, symbol: &str, raw: u128) {
        self.ok_tx(vec![pay(who, FEES, raw, &format!("hivedex:reserve:{symbol}"))]);
    }

    /// Tokens keep paying the token fee account.
    #[track_caller]
    fn reserve_token(&mut self, who: &str, symbol: &str) {
        self.ok_tx(vec![pay(who, TOKEN_CREATE_FEE_ACCOUNT, 50_000, &format!("hivedex:reserve:{symbol}"))]);
    }

    #[track_caller]
    fn create(&mut self, who: &str, symbol: &str, over: Value) {
        self.reserve(who, symbol, 50_000);
        self.ok(who, collection(symbol, over));
    }

    /// Mint `n` NFTs of `ty` to `to`; returns the ids from the event.
    #[track_caller]
    fn mint(&mut self, to: &str, ty: u64, n: u64) -> Vec<u64> {
        let mut ids = vec![];
        let mut left = n;
        while left > 0 {
            let k = left.min(100);
            self.ok("maker", mint(vec![json!({"to": to, "type": ty}); k as usize]));
            ids.extend(self.last("nft.minted")["items"].as_array().unwrap().iter().map(|i| i[2].as_u64().unwrap()));
            left -= k;
        }
        ids
    }

    #[track_caller]
    fn last(&self, kind: &str) -> Value {
        self.e.list_events_filtered(None, None, Some(kind), None, 1).unwrap().first().unwrap_or_else(|| panic!("no {kind} event")).details.clone()
    }

    /// Ownership seen from outside: only the owner of a free NFT can transfer it. Moves it back.
    #[track_caller]
    fn assert_owner(&mut self, who: &str, id: u64) {
        self.ok(who, transfer(&[id], "probe"));
        self.ok("probe", transfer(&[id], who));
    }

    #[track_caller]
    fn list(&mut self, who: &str, id: u64, price: u128) {
        let e = self.next + 1_000;
        self.ok(who, list(&[id], price, e));
    }

    #[track_caller]
    fn lock(&mut self, buyer: &str, id: u64, price: u128) {
        self.ok_tx(vec![claim(buyer, id, price)]);
    }
}

/// `base` with the fields of `over` replaced.
fn with(mut base: Value, over: Value) -> Value {
    for (k, v) in over.as_object().unwrap() {
        base[k.as_str()] = v.clone();
    }
    base
}

fn collection(symbol: &str, over: Value) -> Value {
    with(json!({"op": "nft.create_collection", "symbol": symbol, "capacity": 100, "royalty_bps": 0,
        "mutable_props": false, "metadata": {"name": "Knights"}}), over)
}
fn add_types(types: Value) -> Value {
    json!({"op": "nft.add_types", "symbol": "KNIGHT", "types": types})
}
fn mint(items: Vec<Value>) -> Value {
    json!({"op": "nft.mint", "symbol": "KNIGHT", "items": items})
}
fn mint1(to: &str, ty: u64) -> Value {
    mint(vec![json!({"to": to, "type": ty})])
}
fn props(id: u64, p: &str) -> Value {
    json!({"op": "nft.set_props", "symbol": "KNIGHT", "items": [{"id": id, "props": p}]})
}
fn transfer(ids: &[u64], to: &str) -> Value {
    json!({"op": "nft.transfer", "symbol": "KNIGHT", "ids": ids, "to": to})
}
fn burn(ids: &[u64]) -> Value {
    json!({"op": "nft.burn", "symbol": "KNIGHT", "ids": ids})
}
fn list(ids: &[u64], price: u128, expiry: u64) -> Value {
    json!({"op": "nft.list", "symbol": "KNIGHT", "ids": ids, "price_hive": price.to_string(), "expiry_block": expiry})
}
fn rent_out(ids: &[u64], price: u128, expiry: u64, blocks: u64) -> Value {
    with(list(ids, price, expiry), json!({"rent_blocks": blocks}))
}
fn lend(ids: &[u64], to: &str) -> Value {
    json!({"op": "nft.delegate", "symbol": "KNIGHT", "ids": ids, "to": to})
}
fn take_back(ids: &[u64]) -> Value {
    json!({"op": "nft.undelegate", "symbol": "KNIGHT", "ids": ids})
}
fn unlist(ids: &[u64]) -> Value {
    json!({"op": "nft.unlist", "symbol": "KNIGHT", "ids": ids})
}
fn open(ids: &[u64]) -> Value {
    json!({"op": "nft.open", "symbol": "KNIGHT", "ids": ids})
}
fn set_pack(ty: u64, items: u64, table: Value) -> Value {
    json!({"op": "nft.set_pack", "symbol": "KNIGHT", "type": ty, "items": items, "table": table})
}
fn issuer(to: &str) -> Value {
    json!({"op": "nft.transfer_issuer", "symbol": "KNIGHT", "new_issuer": to})
}
fn close() -> Value {
    json!({"op": "nft.close_mint", "symbol": "KNIGHT"})
}
fn minters(m: Value) -> Value {
    json!({"op": "nft.set_minters", "symbol": "KNIGHT", "minters": m})
}
fn editors(e: Value) -> Value {
    json!({"op": "nft.set_editors", "symbol": "KNIGHT", "editors": e})
}

/// Pay for more room in `KNIGHT`.
fn room(from: &str, raw: u128) -> HiveOperation {
    pay(from, FEES, raw, "hivedex:nft_expand:KNIGHT")
}

fn lock_fee(price: u128) -> u128 {
    (price * 10).div_ceil(10_000).max(1)
}
fn claim(buyer: &str, id: u64, price: u128) -> HiveOperation {
    pay(buyer, FEES, lock_fee(price), &format!("hivedex:nft_claim:KNIGHT:{id}:{price}"))
}
fn rent(buyer: &str, id: u64, price: u128, blocks: u64) -> HiveOperation {
    pay(buyer, FEES, lock_fee(price), &format!("hivedex:nft_rent:KNIGHT:{id}:{price}:{blocks}"))
}
fn fill(from: &str, seller: &str, raw: u128, id: u64) -> HiveOperation {
    pay(from, seller, raw, &format!("hivedex:nft_fill:KNIGHT:{id}"))
}
fn royalty(from: &str, to: &str, raw: u128, id: u64) -> HiveOperation {
    pay(from, to, raw, &format!("hivedex:nft_royalty:KNIGHT:{id}"))
}
fn fee(from: &str, raw: u128, id: u64) -> HiveOperation {
    pay(from, FEES, raw, &format!("hivedex:nft_fee:KNIGHT:{id}"))
}
/// The part of the fee that goes to the site where the sale is made.
fn partner(from: &str, to: &str, raw: u128, id: u64) -> HiveOperation {
    pay(from, to, raw, &format!("hivedex:nft_partner:KNIGHT:{id}"))
}
/// The full, correct payment for a 10.000 HIVE sale by `alice` with 5% to `maker`.
fn full(buyer: &str, id: u64) -> Vec<HiveOperation> {
    vec![fill(buyer, "alice", 9_400, id), royalty(buyer, "maker", 500, id), fee(buyer, 100, id)]
}
/// The same payment made on a site that takes its half of the fee.
fn on_site(buyer: &str, id: u64) -> Vec<HiveOperation> {
    vec![fill(buyer, "alice", 9_400, id), royalty(buyer, "maker", 500, id), fee(buyer, 50, id), partner(buyer, "site", 50, id)]
}
/// Pay when settlement is expected to fail: the plain Hive transfers still happen, state must not change.
fn without(mut ops: Vec<HiveOperation>, i: usize) -> Vec<HiveOperation> {
    ops.remove(i);
    ops
}

// ---- Activation -------------------------------------------------------------------------------

#[test]
fn nothing_nft_has_any_effect_before_activation() {
    let mut s = Sim::at(112_900_000);
    s.skip(1);
    s.no_tx(vec![pay("maker", FEES, 50_000, "hivedex:reserve:KNIGHT")]);
    s.reserve_token("maker", "KNIGHT");
    for body in [
        collection("KNIGHT", json!({})), add_types(json!([{"name": "A", "image": IMG}])), mint1("alice", 1),
        props(1, "x"), transfer(&[1], "bob"), burn(&[1]), list(&[1], 1_000, 112_901_000), unlist(&[1]), open(&[1]),
        set_pack(1, 1, json!([[2, 1]])), issuer("bob"), close(), minters(json!([])),
        editors(json!([])), lend(&[1], "bob"), take_back(&[1]),
    ] {
        s.no_tx(vec![posting("maker", body.clone())]);
        s.no("maker", body);
    }
    let mut memos = full("bob", 1);
    memos.extend([claim("bob", 1, 10_000), rent("bob", 1, 10_000, 28_800), room("maker", 50_000), partner("bob", "site", 50, 1)]);
    s.no_tx(memos);
    assert!(s.e.get_tx_results(&format!("tx{}", s.next - 1)).unwrap().unwrap_or_default().is_empty(), "must be ignored, not refused");
    assert!(s.e.list_events_filtered(None, None, Some("fill.unmatched"), None, 5).unwrap().is_empty());
}

#[test]
fn activation_starts_exactly_at_its_block() {
    let both = |s: &mut Sim| s.send(vec![pay("maker", FEES, 50_000, "hivedex:reserve:KNIGHT"), op("maker", collection("KNIGHT", json!({})))]);
    let mut s = Sim::at(NFT_BLOCK - 1);
    assert_eq!(both(&mut s), vec![false, false]);
    assert_eq!(both(&mut s), vec![true, true]);
}

#[test]
fn every_op_except_an_editors_needs_active_authority() {
    let mut s = Sim::with_nfts(1);
    let exp = s.next + 500;
    for (who, body) in [
        ("maker", mint1("alice", 1)), ("maker", close()), ("maker", issuer("bob")), ("maker", minters(json!([]))),
        ("game", props(1, "x")), ("alice", transfer(&[1], "bob")), ("alice", burn(&[1])), ("alice", list(&[1], 1_000, exp)),
    ] {
        s.no_tx(vec![posting(who, body)]);
    }
}

// ---- Collections ------------------------------------------------------------------------------

#[test]
fn capacity_never_exceeds_what_was_paid() {
    let mut s = Sim::at(NFT_BLOCK);
    for (sym, paid, over, max) in [
        ("AA", 50_000u128, 10_001u64, 10_000u64), ("BB", 99_999, 10_001, 10_000), ("CC", 100_000, 20_001, 20_000),
        ("DD", 5_000_000, 1_000_001, 1_000_000), ("EE", 50_000_000, 1_000_001, 1_000_000),
    ] {
        s.reserve("maker", sym, paid);
        s.no("maker", collection(sym, json!({"capacity": over})));
        s.no("maker", collection(sym, json!({"capacity": 0})));
        s.ok("maker", collection(sym, json!({"capacity": max})));
    }
}

#[test]
fn a_collection_and_a_token_each_pay_their_own_account() {
    let token = |sym: &str| json!({"op": "token.create", "symbol": sym, "precision": 3, "max_supply": "1000",
        "initial_supply": "1000", "mintable": false});
    let mut s = Sim::at(NFT_BLOCK);
    s.reserve_token("maker", "AA");
    s.no("maker", collection("AA", json!({})));
    s.ok("maker", token("AA"));
    s.reserve("maker", "BB", 50_000);
    s.no("maker", token("BB"));
    s.ok("maker", collection("BB", json!({})));
    s.no_tx(vec![pay("maker", "mallory", 50_000, "hivedex:reserve:CC")]);
}

#[test]
fn more_room_costs_the_same_as_at_the_start() {
    let mut s = Sim::new();
    let mut capacity = 100;
    for (paid, added) in [(50_000u128, 10_000u64), (99_999, 10_000), (150_000, 30_000)] {
        s.ok_tx(vec![room("maker", paid)]);
        capacity += added;
        assert_eq!(s.last("nft.capacity_added"), json!({"symbol": "KNIGHT", "added": added, "capacity": capacity}));
        assert_eq!(s.e.get_nft_collection("KNIGHT").unwrap().unwrap().collection.capacity, capacity);
    }
    // Two transfers in one transaction are two purchases, not one counted twice.
    s.ok_tx(vec![room("maker", 50_000), room("maker", 50_000)]);
    assert_eq!(s.e.get_nft_collection("KNIGHT").unwrap().unwrap().collection.capacity, capacity + 20_000);
}

#[test]
fn room_that_would_add_nothing_is_refused_and_recorded_for_support() {
    let mut s = Sim::new();
    s.coin("COIN", json!({}));
    let memo = "hivedex:nft_expand:KNIGHT";
    for bad in [
        room("maker", 49_999), room("game", 50_000), room("mallory", 50_000), pay("maker", "mallory", 50_000, memo),
        pay("maker", TOKEN_CREATE_FEE_ACCOUNT, 50_000, memo), pay_in(L1Asset::Hbd, "maker", FEES, 50_000, memo),
        pay("maker", FEES, 50_000, "hivedex:nft_expand:NOPE"), pay("maker", FEES, 50_000, "hivedex:nft_expand:COIN"),
    ] {
        let HiveOperation::Transfer(t) = bad.clone() else { unreachable!() };
        s.no_tx(vec![bad]);
        let e = s.last("fill.unmatched");
        assert_eq!((&e["from"], &e["to"], &e["amount"], &e["memo"]), (&json!(t.from), &json!(t.to), &json!(t.amount_raw.to_string()), &json!(t.memo)));
        assert_eq!(e["symbol"], json!(t.memo.rsplit(':').next()));
    }
}

#[test]
fn room_never_passes_the_maximum_and_a_payment_buys_what_still_fits() {
    let mut s = Sim::at(NFT_BLOCK);
    s.reserve("maker", "KNIGHT", 4_900_000);
    s.ok("maker", collection("KNIGHT", json!({"capacity": 975_000})));
    s.ok_tx(vec![room("maker", 500_000)]);
    assert_eq!(s.last("nft.capacity_added"), json!({"symbol": "KNIGHT", "added": 25_000, "capacity": 1_000_000}));
    s.no_tx(vec![room("maker", 50_000)]);
    // More HIVE than exists must not wrap around to a small number.
    let mut s = Sim::new();
    s.ok_tx(vec![room("maker", u128::MAX)]);
    assert_eq!(s.last("nft.capacity_added")["capacity"], json!(1_000_000));
}

#[test]
fn a_full_collection_can_mint_again_once_it_has_more_room() {
    let mut s = Sim::with_nfts(98);
    s.mint("alice", 2, 2);
    s.no("maker", mint1("bob", 1));
    // Bought and used in one Hive transaction.
    s.ok_tx(vec![room("maker", 50_000), op("maker", mint1("bob", 1))]);
    assert_eq!(s.last("nft.minted")["items"], json!([["bob", 1, 101]]));
    // Limited editions stay limited, and nothing else moved.
    s.no("maker", mint1("bob", 2));
    s.assert_owner("alice", 1);
}

#[test]
fn a_finished_collection_cannot_grow() {
    let mut s = Sim::new();
    s.ok("maker", close());
    s.no_tx(vec![room("maker", 50_000)]);
    let mut s = Sim::new();
    s.ok("maker", issuer("null"));
    for who in ["maker", "null"] {
        s.no_tx(vec![room(who, 50_000)]);
    }
    let mut s = Sim::new();
    s.ok("maker", issuer("studio"));
    s.no_tx(vec![room("maker", 50_000)]);
    s.ok_tx(vec![room("studio", 50_000)]);
}

#[test]
fn a_collection_needs_the_senders_own_live_unused_reservation() {
    let mut s = Sim::at(NFT_BLOCK);
    s.skip(1);
    s.no("maker", collection("KNIGHT", json!({})));
    s.reserve("maker", "KNIGHT", 50_000);
    s.no("mallory", collection("KNIGHT", json!({})));
    s.skip(RESERVATION_TTL_BLOCKS);
    s.no("maker", collection("KNIGHT", json!({})));
    s.create("maker", "KNIGHT", json!({}));
    s.no("maker", collection("KNIGHT", json!({})));
}

#[test]
fn a_token_and_a_collection_never_share_a_symbol() {
    let token = |sym: &str| json!({"op": "token.create", "symbol": sym, "precision": 3, "max_supply": "1000",
        "initial_supply": "1000", "mintable": false});
    let mut s = Sim::new();
    for to in [TOKEN_CREATE_FEE_ACCOUNT, FEES] {
        s.no_tx(vec![pay("bob", to, 50_000, "hivedex:reserve:KNIGHT")]);
    }
    s.no("maker", token("KNIGHT"));
    s.reserve_token("bob", "COIN");
    s.ok("bob", token("COIN"));
    for to in [TOKEN_CREATE_FEE_ACCOUNT, FEES] {
        s.no_tx(vec![pay("maker", to, 50_000, "hivedex:reserve:COIN")]);
    }
    s.no("bob", collection("COIN", json!({})));
}

#[test]
fn a_reservation_that_comes_too_late_is_recorded_for_support() {
    let mut s = Sim::at(NFT_BLOCK);
    let done = s.send(vec![
        pay("mallory", FEES, 50_000, "hivedex:reserve:DRAGON"),
        pay("maker", FEES, 5_000_000, "hivedex:reserve:DRAGON"),
        op("maker", collection("DRAGON", json!({"capacity": 1_000_000}))),
    ]);
    assert_eq!(done, [true, false, false]);
    let e = s.last("fill.unmatched");
    assert_eq!((&e["from"], &e["amount"], &e["symbol"]), (&json!("maker"), &json!("5000000"), &json!("DRAGON")));
}

#[test]
fn bad_collection_settings_are_refused() {
    let mut s = Sim::at(NFT_BLOCK);
    s.reserve("maker", "KNIGHT", 50_000);
    let eleven: Vec<String> = (0..11).map(|i| format!("game{i}")).collect();
    for bad in [
        json!({"royalty_bps": 1_001}), json!({"metadata": {}}), json!({"metadata": {"name": ""}}),
        json!({"metadata": {"name": "K", "icon_url": "http://example.com/a.png"}}),
        json!({"metadata": {"name": "K", "metadata_uri": "https://example.com@evil.com/a.json"}}),
        json!({"minters": eleven}), json!({"minters": ["game", "game"]}), json!({"minters": ["null"]}),
        json!({"editors": eleven}), json!({"editors": ["bot", "bot"]}), json!({"editors": ["null"]}),
    ] {
        s.no("maker", collection("KNIGHT", bad));
    }
    s.ok("maker", collection("KNIGHT", json!({"royalty_bps": 1_000, "metadata": {"name": "K", "icon_url": IMG}})));
}

#[test]
fn only_the_issuer_controls_a_collection() {
    let mut s = Sim::with_nfts(1);
    let meta = json!({"op": "nft.set_meta", "symbol": "KNIGHT", "metadata": {"name": "New"}});
    for who in ["game", "alice", "mallory"] {
        for body in [add_types(json!([{"name": "A", "image": IMG}])), set_pack(1, 1, json!([[2, 1]])), close(),
            minters(json!([who])), editors(json!([who])), issuer(who), meta.clone()] {
            s.no(who, body);
        }
    }
    s.skip(SET_META_COOLDOWN_BLOCKS);
    s.ok("maker", meta.clone());
    s.no("maker", meta);
}

/// A misspelled option must not turn an op into another one, such as a rental into a sale.
#[test]
fn an_op_with_an_unknown_field_is_refused() {
    let mut s = Sim::with_nfts(1);
    let e = s.next + 1_000;
    s.no("alice", with(list(&[1], 10_000, e), json!({"rentBlocks": 28_800})));
    s.no("maker", add_types(json!([{"name": "Relic", "image": IMG, "maxSupply": 5}])));
    s.no("maker", mint(vec![mint1("alice", 1)["items"][0].clone(), json!({"to": "alice", "type": 1, "Props": "{}"})]));
    s.no("maker", json!({"op": "nft.set_props", "symbol": "KNIGHT", "items": [{"id": 1, "props": "", "level": 2}]}));
    s.reserve("maker", "OTHER", 50_000);
    s.no("maker", collection("OTHER", json!({"royaltyBps": 500})));
    s.no("maker", collection("OTHER", json!({"metadata": {"name": "Other", "iconUrl": IMG}})));
    s.ok("maker", collection("OTHER", json!({"minters": [], "metadata": {"name": "Other", "icon_url": "https://example.com/logo.png", "metadata_uri": "https://example.com/other.json"}})));
    // Token ops keep the rule they always had, or old blocks would replay differently.
    s.coin("COIN", json!({}));
    s.ok("maker", token("transfer", "COIN", 1, json!({"to": "alice", "note": "ignored"})));
}

#[test]
fn a_new_issuer_takes_over_and_old_helpers_lose_access() {
    let mut s = Sim::with_nfts(1);
    s.ok("maker", issuer("studio"));
    s.no("maker", mint1("bob", 1));
    s.no("game", mint1("bob", 1));
    s.no("game", props(1, "x"));
    s.ok("studio", mint1("bob", 1));
}

#[test]
fn giving_the_issuer_role_to_null_freezes_the_collection() {
    let mut s = Sim::with_nfts(1);
    s.ok("maker", issuer("null"));
    for who in ["maker", "game", "null"] {
        s.no(who, mint1("bob", 1));
        s.no(who, props(1, "x"));
        s.no(who, add_types(json!([{"name": "A", "image": IMG}])));
    }
    s.skip(SET_META_COOLDOWN_BLOCKS);
    for who in ["maker", "game", "null"] {
        s.no(who, json!({"op": "nft.set_meta", "symbol": "KNIGHT", "metadata": {"name": "New"}}));
        s.no(who, minters(json!(["game"])));
        s.no(who, issuer("maker"));
    }
    s.assert_owner("alice", 1);
}

#[test]
fn a_checkpoint_covers_every_nft_table() {
    let run = |bps: u64, rarity: &str, p: &str| {
        let mut s = Sim::at(NFT_BLOCK);
        s.create("maker", "KNIGHT", json!({"royalty_bps": bps}));
        s.ok("maker", add_types(json!([{"name": "A", "image": IMG, "rarity": rarity}])));
        s.ok("maker", mint(vec![json!({"to": "alice", "type": 1, "props": p})]));
        s.skip(1_001 - (s.next - NFT_BLOCK));
        s.checkpoint.unwrap()
    };
    let base = run(1, "Common", "a");
    assert_eq!(base, run(1, "Common", "a"));
    for (table, other) in [("collections", run(2, "Common", "a")), ("types", run(1, "Rare", "a")), ("nfts", run(1, "Common", "b"))] {
        assert_ne!(base, other, "checkpoint_root ignores {table}");
    }
}

#[test]
fn a_checkpoint_sees_a_change_made_after_an_earlier_one() {
    let run = |change: Option<(&str, Value)>| {
        let mut s = Sim::with_nfts(70);
        s.skip(1_001 - (s.next - NFT_BLOCK));
        match change {
            Some((who, body)) => s.ok(who, body),
            None => s.skip(1),
        }
        s.skip(1_000);
        s.checkpoint.unwrap()
    };
    let base = run(None);
    assert_eq!(base, run(None));
    for (who, body) in [
        ("game", props(1, "x")), ("game", props(70, "x")), ("alice", transfer(&[64], "bob")), ("alice", burn(&[63])),
        ("alice", list(&[5], 1_000, NFT_BLOCK + 9_000)), ("maker", mint1("alice", 1)),
        ("maker", add_types(json!([{"name": "New", "image": IMG}]))),
    ] {
        assert_ne!(base, run(Some((who, body.clone()))), "missed: {body}");
    }
}

/// The running total equals one worked out from the stored records alone, as SPEC.md §5.7 describes it.
#[test]
fn the_running_total_always_matches_the_stored_records() {
    let mut s = Sim::at(NFT_BLOCK);
    for symbol in ["KNIGHT", "KNIGHTS"] {
        s.create("maker", symbol, json!({"capacity": 10_000, "mutable_props": true}));
        for _ in 0..4 {
            s.ok("maker", with(add_types(json!(vec![json!({"name": "A", "image": IMG}); 20])), json!({"symbol": symbol})));
        }
        s.ok("maker", with(mint(vec![json!({"to": "alice", "type": 1}); 100]), json!({"symbol": symbol})));
    }
    s.ok("maker", set_pack(80, 10, json!([[1, 1], [70, 1]])));
    let packs = s.mint("alice", 80, 5); // ids 101..=105
    s.ok("maker", mint(vec![json!({"to": "alice", "type": 2, "id": 6_400}), json!({"to": "alice", "type": 2, "id": MAX_CHOSEN_ID})]));
    s.skip(1_001 - (s.next - NFT_BLOCK));
    // After a first checkpoint: edit, burn, open, lend, sell.
    s.ok("maker", props(6_400, "new"));
    s.ok("alice", burn(&(64..=100).collect::<Vec<_>>()));
    s.ok("alice", open(&packs));
    s.ok("alice", lend(&[2, 3], "bob"));
    s.ok("alice", take_back(&[3]));
    s.list("alice", 1, 10_000);
    s.lock("bob", 1, 10_000);
    assert!(s.send(vec![fill("bob", "alice", 9_900, 1), fee("bob", 100, 1)])[0]);
    s.skip(2_001 - (s.next - NFT_BLOCK));

    let Sim { _dir, e, .. } = s;
    drop(e);
    let db = redb::Database::open(_dir.path().join("n.redb")).unwrap();
    let r = db.begin_read().unwrap();
    let mut want = vec![0u16; 1_024];
    let mut records = 0;
    for (label, table) in [("nft_types", store::NFT_TYPES), ("nfts", store::NFTS)] {
        for row in r.open_table(table).unwrap().iter().unwrap() {
            let (k, v) = row.unwrap();
            let (symbol, id) = k.value();
            let mut h = blake3::Hasher::new();
            for f in [&b"hivedex:nft-record:v1"[..], label.as_bytes(), symbol.as_bytes(), &id.to_be_bytes(), v.value()] {
                h.update(&(f.len() as u64).to_be_bytes());
                h.update(f);
            }
            let mut out = [0u8; 2_048];
            h.finalize_xof().fill(&mut out);
            for (n, pair) in out.chunks(2).enumerate() {
                want[n] = want[n].wrapping_add(u16::from(pair[0]) + 256 * u16::from(pair[1]));
            }
            records += 1;
        }
    }
    // 2 x 80 types; 2 x 100 swords, 2 with chosen ids and 50 from packs, less 37 burned.
    assert_eq!(records, 160 + 200 + 2 + 50 - 37);
    let want: Vec<u8> = want.iter().flat_map(|n| [(n % 256) as u8, (n / 256) as u8]).collect();
    let meta = r.open_table(store::META).unwrap();
    assert!(meta.get("nft_record_sum").unwrap().unwrap().value() == want, "running total differs from the stored records");
}

// ---- Types and artwork ------------------------------------------------------------------------

// Links are stored for good, so ways this can go wrong: a creator's own server is refused, a link no browser
// can open is stored, a link breaks out of the page that shows it (quotes, brackets), one names another server
// than it opens (`user@host`, look-alike letters), or the rules for ipfs:// get looser by accident.
#[test]
fn artwork_must_be_an_ipfs_or_https_address() {
    let mut s = Sim::new();
    let cid = &IMG[7..];
    for bad in [
        "", "http://example.com/a.png", "https://", "https:/example.com/a.png", "HTTPS://example.com/a.png", "//example.com/a.png",
        "https:///a.png", "https://localhost/a.png", "https://.com/a.png", "https://example./a.png", "https://a..com/a.png", "https://?a.b/c.png",
        "https://example.com@evil.com/a.png", "https://user:pw@example.com/a.png", "https://ex\u{430}mple.com/a.png",
        "https://example.com/caf\u{e9}.png", "https://example.com/a b.png", "https://example.com/a.png ", "https://example.com/a\n.png",
        "https://example.com/\"onerror=\"x", "https://example.com/<b>", "https://example.com/a\\b", "https://example.com/`a`", "https://example.com/{id}",
        "https://example.com/a\u{200b}.png", &format!("https://example.com/{}", "a".repeat(237)), "ipfs://", "ipfs:/x", "IPFS://QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWWCcU",
        "ipfs://notacid", "ipfs://QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWWCc0", "javascript:alert(1)", "data:image/png;base64,AA",
        &format!("ipfs://{cid}/"), &format!("ipfs://{cid}/../a.png"), &format!("ipfs://{cid}/./a.png"),
        &format!("ipfs://{cid}//a.png"), &format!("ipfs://{cid}/a b.png"), &format!("ipfs://{cid}/a?x=1"),
        &format!("ipfs://{cid}/%2e%2e"), &format!("ipfs://{cid}/{}", "a".repeat(62)), &format!(" {IMG}"),
    ] {
        s.no("maker", add_types(json!([{"name": "A", "image": bad}])));
        if !bad.is_empty() {
            s.no("maker", add_types(json!([{"name": "A", "image": IMG, "metadata_uri": bad}])));
        }
    }
    for good in [
        IMG.to_string(), "ipfs://QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWWCcUj".into(),
        format!("ipfs://{cid}/set-1/a_b~c.png"), format!("ipfs://{cid}/{}", "a".repeat(61)),
        "https://example.com/a.png".into(), "https://example.com".into(), "https://api.my-game.example.com:8443/v1/art/7?size=big&v=2#top".into(),
        "https://example.com/caf%C3%A9%20(1),a;b=c!$'*+[2]~_.png".into(), format!("https://ipfs.io/ipfs/{cid}"),
        format!("https://example.com/{}", "a".repeat(236)),
    ] {
        s.ok("maker", add_types(json!([{"name": "A", "image": good, "metadata_uri": good}])));
    }
}

#[test]
fn bad_types_are_refused_and_one_bad_entry_refuses_the_whole_op() {
    let mut s = Sim::new();
    let good = json!({"name": "A", "image": IMG});
    for bad in [
        json!({"name": ""}), json!({"name": "a".repeat(65)}), json!({"name": "A\u{200B}B"}),
        json!({"rarity": "r".repeat(33)}), json!({"max_supply": 0}),
    ] {
        s.no("maker", add_types(json!([good, with(good.clone(), bad), good])));
    }
    s.no("maker", add_types(json!([])));
    s.no("maker", add_types(json!(vec![good.clone(); 21])));
    s.ok("maker", add_types(json!(vec![good.clone(); 20])));
    // Types 1..=22 exist now. Capacity is 100, so 78 more fit.
    for _ in 0..3 {
        s.ok("maker", add_types(json!(vec![good.clone(); 20])));
    }
    s.no("maker", add_types(json!(vec![good.clone(); 19])));
    s.ok("maker", add_types(json!(vec![good.clone(); 18])));
    s.no("maker", add_types(json!([good])));
}

// ---- Minting ----------------------------------------------------------------------------------

#[test]
fn a_collection_never_holds_more_than_its_capacity() {
    let mut s = Sim::with_nfts(99);
    s.no("maker", mint(vec![json!({"to": "bob", "type": 1}); 2]));
    s.ok("maker", mint1("bob", 1));
    s.no("maker", mint1("bob", 1));
    // Burning frees space, but an id never comes back.
    s.ok("alice", burn(&[5, 6]));
    s.no("maker", mint(vec![json!({"to": "bob", "type": 1, "id": 5})]));
    assert_eq!(s.mint("bob", 1, 2), vec![101, 102]);
    s.no("maker", mint1("bob", 1));
}

#[test]
fn an_edition_never_exceeds_its_size_even_after_burning() {
    let mut s = Sim::new();
    s.no("maker", mint(vec![json!({"to": "alice", "type": 2}); 3]));
    let ids = s.mint("alice", 2, 2);
    s.no("maker", mint1("alice", 2));
    s.ok("alice", burn(&ids));
    s.no("maker", mint1("alice", 2));
}

#[test]
fn ids_only_go_up_and_no_chosen_id_can_block_later_mints() {
    let mut s = Sim::new();
    let with_id = |id: u64| mint(vec![json!({"to": "alice", "type": 1, "id": id})]);
    s.no("maker", with_id(0));
    s.ok("maker", with_id(500));
    s.no("maker", with_id(500));
    s.no("maker", with_id(499));
    s.no("maker", mint(vec![json!({"to": "alice", "type": 1, "id": 502}), json!({"to": "alice", "type": 1, "id": 501})]));
    assert_eq!(s.mint("alice", 1, 1), vec![501]);
    s.no("maker", with_id(MAX_CHOSEN_ID + 1));
    s.no("maker", with_id(u64::MAX));
    s.ok("maker", with_id(MAX_CHOSEN_ID));
    assert_eq!(s.mint("alice", 1, 2), vec![MAX_CHOSEN_ID + 1, MAX_CHOSEN_ID + 2]);
}

#[test]
fn only_current_minters_can_mint() {
    let mut s = Sim::new();
    s.no("mallory", mint1("mallory", 1));
    s.ok("game", mint1("alice", 1));
    s.ok("maker", minters(json!(["game2"])));
    s.no("game", mint1("alice", 1));
    s.ok("game2", mint1("alice", 1));
    s.no("maker", minters(json!(["a11", "a12", "a13", "a14", "a15", "a16", "a17", "a18", "a19", "a20", "a21"])));
    s.no("maker", minters(json!(["null"])));
    s.no("maker", minters(json!(["game", "game"])));
}

#[test]
fn closing_the_mint_is_final() {
    let mut s = Sim::new();
    s.ok("maker", close());
    for who in ["maker", "game"] {
        s.no(who, mint1("alice", 1));
    }
    s.no("maker", add_types(json!([{"name": "A", "image": IMG}])));
    s.no("maker", set_pack(1, 1, json!([[2, 1]])));
    s.no("maker", close());
}

#[test]
fn one_bad_entry_refuses_the_whole_mint() {
    let mut s = Sim::new();
    let good = json!({"to": "alice", "type": 1});
    for bad in [
        json!({"to": "null", "type": 1}), json!({"to": "alice", "type": 0}), json!({"to": "alice", "type": 3}),
        json!({"to": "Not Valid", "type": 1}), json!({"to": "alice", "type": 1, "props": "x".repeat(513)}),
        json!({"to": "alice", "type": 1, "props": "a\u{200B}b"}),
    ] {
        s.no("maker", mint(vec![good.clone(), bad, good.clone()]));
    }
    s.no("maker", mint(vec![]));
    s.no("maker", mint(vec![good.clone(); 101]));
    s.ok("maker", mint(vec![good; 100]));
}

// ---- Properties, transfers, burning -----------------------------------------------------------

#[test]
fn props_change_only_when_the_collection_allows_it() {
    let mut s = Sim::with_nfts(2);
    s.ok("game", props(1, "lvl=2"));
    s.ok("maker", props(1, &"x".repeat(512)));
    // Stats are optional: a good card, a broken one and plain text are all stored.
    for p in [r#"{"level":12,"class":"Mage"}"#, r#"{"level":12"#, "just a note", ""] {
        s.ok("game", props(1, p));
    }
    s.no("alice", props(1, "lvl=99"));
    s.no("game", props(1, &"x".repeat(513)));
    s.no("game", props(3, "x"));
    let set = |items: Value| json!({"op": "nft.set_props", "symbol": "KNIGHT", "items": items});
    s.no("game", set(json!([{"id": 1, "props": "a"}, {"id": 3, "props": "a"}])));
    s.no("game", set(json!([{"id": 1, "props": "a"}, {"id": 1, "props": "b"}])));
    s.no("game", set(json!([])));

    s.create("maker", "FIXED", json!({"mutable_props": false}));
    s.ok("maker", with(add_types(json!([{"name": "A", "image": IMG}])), json!({"symbol": "FIXED"})));
    s.ok("maker", with(mint1("alice", 1), json!({"symbol": "FIXED"})));
    s.no("maker", with(props(1, "x"), json!({"symbol": "FIXED"})));
}

/// `with_nfts(2)` where `bot` is an editor.
fn with_bot() -> Sim {
    let mut s = Sim::with_nfts(2);
    s.ok("maker", editors(json!(["bot"])));
    s
}

#[test]
fn an_editor_changes_stats_with_either_key() {
    let mut s = with_bot();
    s.ok_tx(vec![posting("bot", props(1, "lvl=2"))]);
    assert_eq!(s.last("nft.props_set"), json!({"symbol": "KNIGHT", "ids": [1]}));
    s.ok("bot", props(1, "lvl=3"));
    s.create("maker", "SHIELD", json!({"mutable_props": true, "editors": ["bot"]}));
    for body in [add_types(json!([{"name": "A", "image": IMG}])), mint1("alice", 1)] {
        s.ok("maker", with(body, json!({"symbol": "SHIELD"})));
    }
    s.ok_tx(vec![posting("bot", with(props(1, "x"), json!({"symbol": "SHIELD"})))]);
}

/// Many apps hold people's Posting authority, so it must count for nobody who was not made an editor.
#[test]
fn a_posting_key_counts_only_for_editors() {
    let mut s = with_bot();
    for who in ["maker", "game", "alice", "mallory", "null"] {
        s.no_tx(vec![posting(who, props(1, "x"))]);
    }
    // One key, one account: no second signer can lend an editor's rights.
    let signed = |active: &[&str], posting: &[&str]| {
        let names = |l: &[&str]| l.iter().map(|a| a.to_string()).collect();
        vec![HiveOperation::CustomJson(CustomJsonOp {
            id: PROTOCOL_ID.into(),
            required_auths: names(active),
            required_posting_auths: names(posting),
            json: props(1, "x").to_string(),
        })]
    };
    s.no_tx(signed(&["mallory"], &["bot"]));
    s.no_tx(signed(&["bot"], &["bot"]));
    s.no_tx(signed(&[], &["bot", "mallory"]));
    s.no_tx(signed(&[], &["mallory", "bot"]));
    s.no_tx(signed(&[], &[]));
    s.ok_tx(signed(&[], &["bot"]));
}

#[test]
fn an_editor_can_do_nothing_but_change_stats() {
    let mut s = with_bot();
    let (bot, exp) = (s.mint("bot", 1, 1)[0], s.next + 500);
    let meta = json!({"op": "nft.set_meta", "symbol": "KNIGHT", "metadata": {"name": "New"}});
    s.skip(SET_META_COOLDOWN_BLOCKS);
    for body in [mint1("bot", 1), add_types(json!([{"name": "A", "image": IMG}])), set_pack(1, 1, json!([[2, 1]])), close(),
        minters(json!(["bot"])), editors(json!(["bot", "bot2"])), issuer("bot"), meta, transfer(&[1], "bot"), burn(&[1]),
        list(&[1], 1_000, exp)] {
        s.no("bot", body.clone());
        s.no_tx(vec![posting("bot", body)]);
    }
    // Its own NFTs still need its Active key.
    for body in [transfer(&[bot], "bob"), burn(&[bot]), list(&[bot], 1_000, exp), lend(&[bot], "bob")] {
        s.no_tx(vec![posting("bot", body)]);
    }
    // Being a minter as well does not let the Posting key mint.
    s.ok("maker", minters(json!(["bot"])));
    s.no_tx(vec![posting("bot", mint1("bot", 1))]);
    s.ok_tx(vec![posting("bot", props(1, "x"))]);
}

#[test]
fn an_editor_loses_access_when_replaced_or_when_the_issuer_changes() {
    let mut s = with_bot();
    let edit = |who: &str| vec![posting(who, props(1, "x"))];
    s.ok("maker", editors(json!(["bot2"])));
    s.no_tx(edit("bot"));
    s.ok_tx(edit("bot2"));
    s.ok("maker", editors(json!([])));
    s.no_tx(edit("bot2"));
    for bad in [json!(["a11", "a12", "a13", "a14", "a15", "a16", "a17", "a18", "a19", "a20", "a21"]), json!(["null"]), json!(["bot", "bot"])] {
        s.no("maker", editors(bad));
    }
    // Replacing one list leaves the other alone.
    s.ok("maker", editors(json!(["bot"])));
    s.ok("maker", minters(json!([])));
    s.ok_tx(edit("bot"));
    s.ok("maker", minters(json!(["game"])));
    s.ok("maker", editors(json!([])));
    s.ok("game", props(1, "y"));

    for heir in ["studio", "null"] {
        let mut s = with_bot();
        s.ok("maker", issuer(heir));
        s.no("bot", props(1, "x"));
        s.no_tx(edit("bot"));
        s.no("maker", editors(json!(["bot"])));
    }
}

#[test]
fn an_editor_is_held_to_the_same_limits_as_a_minter() {
    let mut s = with_bot();
    let edit = |id: u64, p: &str| vec![posting("bot", props(id, p))];
    s.no_tx(edit(1, &"x".repeat(513)));
    s.no_tx(edit(3, "x"));
    s.list("alice", 1, 10_000);
    s.ok_tx(edit(1, "listed is fine"));
    s.lock("bob", 1, 10_000);
    s.no_tx(edit(1, "x"));
    s.ok_tx(edit(2, "x"));

    s.create("maker", "FIXED", json!({"mutable_props": false, "editors": ["bot"]}));
    for body in [add_types(json!([{"name": "A", "image": IMG}])), mint1("alice", 1)] {
        s.ok("maker", with(body, json!({"symbol": "FIXED"})));
    }
    s.no_tx(vec![posting("bot", with(props(1, "x"), json!({"symbol": "FIXED"})))]);
    // An editor of one collection is nobody in another.
    s.create("maker", "OTHER", json!({"mutable_props": true}));
    for body in [add_types(json!([{"name": "A", "image": IMG}])), mint1("alice", 1)] {
        s.ok("maker", with(body, json!({"symbol": "OTHER"})));
    }
    s.no_tx(vec![posting("bot", with(props(1, "x"), json!({"symbol": "OTHER"})))]);
}

#[test]
fn only_the_owner_can_move_or_burn_and_batches_are_all_or_nothing() {
    let mut s = Sim::with_nfts(60);
    let bobs = s.mint("bob", 1, 1)[0];
    for who in ["mallory", "maker", "game"] {
        s.no(who, transfer(&[1], "mallory"));
        s.no(who, burn(&[1]));
    }
    for ids in [&[1, bobs][..], &[1, 999], &[1, 1], &[], &(1..=51).collect::<Vec<_>>()] {
        s.no("alice", transfer(ids, "carol"));
        s.no("alice", burn(ids));
    }
    s.no("alice", transfer(&[1], "alice"));
    s.no("alice", transfer(&[1], "null"));
    s.ok("alice", with(transfer(&[1, 2], "carol"), json!({"memo": "gift"})));
    s.no("alice", transfer(&[1], "bob"));
    s.ok("carol", burn(&[1]));
    s.no("carol", transfer(&[1], "bob"));
    s.no("carol", burn(&[1]));
    s.ok("alice", transfer(&(3..=52).collect::<Vec<_>>(), "carol")); // exactly 50
    s.no("game", props(1, "x"));
}

// ---- Listing ----------------------------------------------------------------------------------

#[test]
fn a_listed_nft_cannot_leave_until_unlisted_or_expired() {
    let mut s = Sim::with_nfts(2);
    let exp = s.next + 60;
    s.ok("alice", list(&[1, 2], 10_000, exp));
    s.no("alice", transfer(&[1], "bob"));
    s.no("alice", burn(&[1]));
    s.no("mallory", unlist(&[1]));
    s.ok("alice", unlist(&[1]));
    s.no("alice", unlist(&[1]));
    s.ok("alice", transfer(&[1], "bob"));
    s.skip(exp - s.next - 1);
    s.no("alice", transfer(&[2], "bob"));
    s.ok("alice", transfer(&[2], "bob")); // block_num == expiry_block
}

#[test]
fn bad_listings_are_refused() {
    let mut s = Sim::with_nfts(2);
    let bobs = s.mint("bob", 1, 1)[0];
    let b = s.next;
    s.no("alice", list(&[1], 99, b + 500));
    s.no("alice", list(&[1], 1_000_000_000_001, b + 500));
    s.no("alice", list(&[1], 10_000, b));
    s.no("alice", list(&[1], 10_000, b + 60)); // sent 3 blocks later, so under 60 ahead
    s.no("alice", list(&[1], 10_000, b + 870_000));
    s.no("alice", list(&[1, bobs], 10_000, b + 500));
    s.no("alice", list(&[1, 1], 10_000, b + 500));
    s.no("alice", with(list(&[1], 10_000, b + 500), json!({"price_hive": "010000"})));
    s.no("alice", rent_out(&[1], 10_000, b + 500, 28_799));
    s.no("alice", rent_out(&[1], 10_000, b + 500, 2_592_001));
    s.ok("alice", list(&[1], 100, b + 500));
}

// ---- Buying -----------------------------------------------------------------------------------

#[test]
fn a_sale_moves_the_nft_once_and_reports_the_exact_split() {
    let mut s = Sim::with_nfts(1);
    s.list("alice", 1, 10_000);
    s.lock("bob", 1, 10_000);
    let l = s.last("nft.locked");
    assert_eq!((&l["seller_amount"], &l["royalty"], &l["fee"]), (&json!("9400"), &json!("500"), &json!("100")));
    assert_eq!((&l["seller"], &l["royalty_to"]), (&json!("alice"), &json!("maker")));
    assert!(s.send(full("bob", 1))[0]);
    assert_eq!(s.last("nft.sold")["price_hive"], json!("10000"));
    s.no("alice", transfer(&[1], "alice2"));
    s.assert_owner("bob", 1);
    s.no_tx(full("bob", 1));
    assert!(s.e.usage_leaderboard(HISTORY_RETENTION_BLOCKS, 10).unwrap().2.is_empty(), "NFT sales must not earn SWAP rewards");
}

#[test]
fn payment_order_and_overpayment_do_not_matter() {
    for ops in [
        vec![fee("bob", 100, 1), royalty("bob", "maker", 500, 1), fill("bob", "alice", 9_400, 1)],
        vec![royalty("bob", "maker", 501, 1), fill("bob", "alice", 20_000, 1), fee("bob", 101, 1)],
    ] {
        let mut s = Sim::with_nfts(1);
        s.list("alice", 1, 10_000);
        s.lock("bob", 1, 10_000);
        s.send(ops);
        s.assert_owner("bob", 1);
    }
}

#[test]
fn nothing_is_delivered_without_the_full_payment_in_one_transaction() {
    let mut s = Sim::with_nfts(1);
    s.list("alice", 1, 10_000);
    s.lock("bob", 1, 10_000);
    let hbd = |i: usize| {
        let mut ops = full("bob", 1);
        if let HiveOperation::Transfer(t) = &mut ops[i] {
            t.asset = L1Asset::Hbd;
        }
        ops
    };
    let bad: Vec<Vec<HiveOperation>> = vec![
        // One part missing; sent as separate transactions this is "split over two transactions".
        without(full("bob", 1), 0), without(full("bob", 1), 1), without(full("bob", 1), 2),
        // One unit short.
        vec![fill("bob", "alice", 9_399, 1), royalty("bob", "maker", 500, 1), fee("bob", 100, 1)],
        vec![fill("bob", "alice", 9_400, 1), royalty("bob", "maker", 499, 1), fee("bob", 100, 1)],
        vec![fill("bob", "alice", 9_400, 1), royalty("bob", "maker", 500, 1), fee("bob", 99, 1)],
        // Two partial transfers never add up.
        vec![fill("bob", "alice", 4_700, 1), fill("bob", "alice", 4_700, 1), royalty("bob", "maker", 500, 1), fee("bob", 100, 1)],
        vec![fill("bob", "alice", 9_400, 1), royalty("bob", "maker", 250, 1), royalty("bob", "maker", 250, 1), fee("bob", 100, 1)],
        // Wrong recipient, payer or NFT.
        vec![fill("bob", "carol", 9_400, 1), royalty("bob", "maker", 500, 1), fee("bob", 100, 1)],
        vec![fill("bob", "alice", 9_400, 1), royalty("bob", "carol", 500, 1), fee("bob", 100, 1)],
        vec![fill("bob", "alice", 9_400, 1), royalty("bob", "maker", 500, 1), fee("carol", 100, 1)],
        vec![fill("bob", "alice", 9_400, 1), royalty("bob", "maker", 500, 1), fee("bob", 100, 2)],
        full("mallory", 1),
        // HBD is not HIVE.
        hbd(0), hbd(1), hbd(2),
    ];
    for ops in bad {
        s.no_tx(ops);
    }
    assert!(s.send(full("bob", 1))[0], "the lock must survive every bad attempt");
}

#[test]
fn a_site_can_take_half_of_the_fee() {
    let mut turned = on_site("bob", 1);
    turned.reverse();
    let half = (json!("50"), json!("site"));
    let none = (json!("0"), Value::Null);
    let mut whole_and_site = full("bob", 1);
    whole_and_site.push(partner("bob", "site", 50, 1));
    let mut too_little_for_the_site = full("bob", 1);
    too_little_for_the_site.push(partner("bob", "site", 49, 1));
    for (ops, reported) in [
        (on_site("bob", 1), &half), (turned, &half), (whole_and_site, &half),
        (full("bob", 1), &none), (too_little_for_the_site, &none),
    ] {
        let mut s = Sim::with_nfts(1);
        s.list("alice", 1, 10_000);
        s.lock("bob", 1, 10_000);
        s.send(ops);
        let e = s.last("nft.sold");
        assert_eq!((&e["fee"], &e["partner_fee"], &e["partner_fee_to"]), (&json!("100"), &reported.0, &reported.1));
        s.assert_owner("bob", 1);
    }

    let mut s = Sim::with_nfts(1);
    let exp = s.next + 1_000;
    s.ok("alice", rent_out(&[1], 10_000, exp, DAY));
    s.ok_tx(vec![rent("bob", 1, 10_000, DAY)]);
    assert!(s.send(on_site("bob", 1))[0], "a rental splits the same way");
    assert_eq!(s.last("nft.rented")["partner_fee_to"], json!("site"));
}

#[test]
fn a_site_never_gets_more_than_half_and_the_whole_fee_is_always_paid() {
    let mut s = Sim::with_nfts(2);
    s.list("alice", 1, 10_000);
    s.lock("bob", 1, 10_000);
    let paid = |parts: Vec<HiveOperation>| {
        let mut ops = vec![fill("bob", "alice", 9_400, 1), royalty("bob", "maker", 500, 1)];
        ops.extend(parts);
        ops
    };
    for parts in [
        // The protocol's half is missing, short, or paid to somebody else.
        vec![partner("bob", "site", 50, 1)], vec![partner("bob", "site", 100, 1)], vec![partner("bob", FEES, 100, 1)],
        vec![fee("bob", 49, 1), partner("bob", "site", 51, 1)], vec![fee("bob", 1, 1), partner("bob", "site", 99, 1)],
        vec![pay("bob", "site", 50, "hivedex:nft_fee:KNIGHT:1"), partner("bob", "site", 50, 1)],
        // The site's half is missing, short, or in two parts.
        vec![fee("bob", 50, 1)], vec![fee("bob", 50, 1), partner("bob", "site", 49, 1)],
        vec![fee("bob", 50, 1), partner("bob", "site", 25, 1), partner("bob", "site", 25, 1)],
        // Two halves to the protocol are not one payment, and buyers cannot keep a half themselves.
        vec![fee("bob", 50, 1), fee("bob", 50, 1)], vec![fee("bob", 50, 1), partner("bob", "bob", 50, 1)],
        // Another payer, another NFT, another collection, another currency, a sloppy id.
        vec![fee("bob", 50, 1), partner("carol", "site", 50, 1)], vec![fee("bob", 50, 1), partner("bob", "site", 50, 2)],
        vec![fee("bob", 50, 1), pay("bob", "site", 50, "hivedex:nft_partner:OTHER:1")],
        vec![fee("bob", 50, 1), pay_in(L1Asset::Hbd, "bob", "site", 50, "hivedex:nft_partner:KNIGHT:1")],
        vec![fee("bob", 50, 1), pay("bob", "site", 50, "hivedex:nft_partner:KNIGHT:01")],
    ] {
        s.no_tx(paid(parts));
    }
    s.no_tx(vec![partner("bob", "site", 50, 1)]); // nothing alone
    assert!(s.send(on_site("bob", 1))[0], "the lock must survive every bad attempt");

    // One site payment never counts for two NFTs.
    for id in [1, 2] {
        let mut s = Sim::with_nfts(2);
        for id in [1, 2] {
            s.list("alice", id, 10_000);
            s.lock("bob", id, 10_000);
        }
        let mut ops = on_site("bob", id);
        ops.extend(without(on_site("bob", 3 - id), 3));
        s.send(ops);
        s.assert_owner("bob", id);
        s.no("bob", transfer(&[3 - id], "carol"));
    }
}

#[test]
fn one_fee_never_covers_two_nfts() {
    let mut s = Sim::with_nfts(2);
    for id in [1, 2] {
        s.list("alice", id, 10_000);
        s.lock("bob", id, 10_000);
    }
    let mut ops = full("bob", 1);
    ops.push(fill("bob", "alice", 9_400, 2));
    s.send(ops);
    s.assert_owner("bob", 1);
    s.no("bob", transfer(&[2], "carol"));
    let mut both = full("bob", 2);
    both.extend(full("bob", 2));
    let done = s.send(both);
    assert!(done[0] && !done[3], "the same NFT must not settle twice");
}

#[test]
fn one_payment_never_settles_two_sales_of_the_same_nft() {
    let mut s = Sim::with_nfts(1);
    s.list("alice", 1, 10_000);
    let e = s.next + 1_000;
    let mut ops = vec![claim("bob", 1, 10_000)];
    ops.extend(full("bob", 1));
    ops.extend([op("bob", transfer(&[1], "alice")), op("alice", list(&[1], 10_000, e)), claim("bob", 1, 10_000), fill("bob", "alice", 9_400, 1)]);
    let done = s.send(ops);
    assert_eq!(done.last(), Some(&false), "{done:?}");
    assert_eq!(s.e.list_events_filtered(None, None, Some("nft.sold"), None, 50).unwrap().len(), 1);
}

#[test]
fn a_payment_that_misses_is_recorded_for_support() {
    let mut s = Sim::with_nfts(1);
    s.no_tx(full("bob", 1));
    let e = s.last("fill.unmatched");
    assert_eq!((&e["from"], &e["to"], &e["amount"]), (&json!("bob"), &json!("alice"), &json!("9400")));
    s.no_tx(vec![pay_in(L1Asset::Hbd, "bob", FEES, 10, "hivedex:nft_claim:KNIGHT:1:10000")]);
    assert_eq!(s.last("fill.unmatched")["asset"], json!("HBD"));
}

#[test]
fn two_buyers_never_hold_the_same_nft() {
    let mut s = Sim::with_nfts(1);
    s.list("alice", 1, 10_000);
    let done = s.send(vec![claim("bob", 1, 10_000), claim("carol", 1, 10_000)]);
    assert_eq!(done, vec![true, false]);
    s.no_tx(full("carol", 1));
    s.no_tx(vec![claim("bob", 1, 10_000)]);
    assert!(s.send(full("bob", 1))[0]);
}

#[test]
fn bad_locks_are_refused() {
    let mut s = Sim::with_nfts(3);
    s.no_tx(vec![claim("bob", 1, 10_000)]); // not listed
    s.list("alice", 1, 10_000);
    s.no_tx(vec![claim("bob", 1, 9_999)]);
    s.no_tx(vec![claim("bob", 1, 10_001)]);
    s.no_tx(vec![claim("alice", 1, 10_000)]);
    s.no_tx(vec![claim(FEES, 1, 10_000)]);
    s.no_tx(vec![claim("bob", 99, 10_000)]);
    s.no_tx(vec![rent("bob", 1, 10_000, 28_800)]);
    let memo = "hivedex:nft_claim:KNIGHT:1:10000";
    s.no_tx(vec![pay("bob", FEES, 9, memo)]);
    s.no_tx(vec![pay("bob", "carol", 10, memo)]);
    s.no_tx(vec![pay_in(L1Asset::Hbd, "bob", FEES, 10, memo)]);
    for odd in ["hivedex:nft_claim:KNIGHT:01:10000", "hivedex:nft_claim:KNIGHT:+1:10000", "hivedex:nft_claim:KNIGHT:1:010000",
        "hivedex:nft_claim:KNIGHT:1", "hivedex:nft_claim:KNIGHT:1:10000:5"] {
        s.no_tx(vec![pay("bob", FEES, 10, odd)]);
    }
    // A price raised in the same block, just before the lock.
    let exp = s.next + 1_000;
    let done = s.send(vec![op("alice", list(&[1], 50_000, exp)), claim("bob", 1, 10_000)]);
    assert_eq!(done, vec![true, false]);
    // Fewer than 30 blocks left.
    let exp = s.next + 60;
    s.ok("alice", list(&[2, 3], 10_000, exp));
    s.skip(exp - 30 - s.next);
    s.lock("bob", 2, 10_000);
    s.no_tx(vec![claim("bob", 3, 10_000)]);
}

/// Hive has a few accounts with two hyphens in a row. Their ops do not count, so they could never use what they buy.
#[test]
fn an_account_that_could_not_use_what_it_buys_cannot_reserve_it() {
    let mut s = Sim::with_nfts(1);
    s.list("alice", 1, 10_000);
    s.no_tx(vec![claim("b--b", 1, 10_000)]);
    s.lock("bob", 1, 10_000);

    // The same for tokens, but only from activation: earlier blocks must replay as they did.
    for (first_block, allowed) in [(NFT_BLOCK - 10, true), (NFT_BLOCK, false)] {
        let mut s = Sim::at(first_block);
        s.coin("COIN", json!({}));
        let e = s.next + 1_000;
        s.ok("maker", json!({"op": "order.create", "token": "COIN", "sell_amount": "100", "want_hive": "10000", "min_fill_hive": "100", "expiry_block": e}));
        let order = s.last("order.created")["order_id"].clone();
        assert_eq!(s.send(vec![pay("b--b", FEES, 10, &format!("hivedex:claim:{order}:10000"))]), [allowed]);
    }
}

#[test]
fn nothing_about_an_nft_changes_while_a_buyer_holds_it() {
    let mut s = Sim::with_nfts(2);
    s.list("alice", 1, 10_000);
    s.lock("bob", 1, 10_000);
    let exp = s.next + 500;
    for body in [transfer(&[1], "carol"), burn(&[1]), unlist(&[1]), list(&[1], 20_000, exp), transfer(&[2, 1], "carol"),
        lend(&[1], "carol"), take_back(&[1])] {
        s.no("alice", body);
    }
    s.no("game", props(1, "ruined"));
    s.no("maker", props(1, "ruined"));
    assert!(s.send(full("bob", 1))[0]);
    s.ok("game", props(1, "fine now"));
}

#[test]
fn a_change_of_issuer_never_breaks_a_payment_in_progress() {
    let mut s = Sim::with_nfts(1);
    s.list("alice", 1, 10_000);
    s.lock("bob", 1, 10_000);
    s.ok("maker", issuer("studio"));
    s.no_tx(vec![fill("bob", "alice", 9_400, 1), royalty("bob", "studio", 500, 1), fee("bob", 100, 1)]);
    assert!(s.send(full("bob", 1))[0]);
    // The next sale pays the new issuer.
    s.list("bob", 1, 10_000);
    s.lock("carol", 1, 10_000);
    assert_eq!(s.last("nft.locked")["royalty_to"], json!("studio"));
}

#[test]
fn no_royalty_is_owed_when_the_creator_trades_or_is_gone() {
    let two = |buyer: &str, seller: &str| vec![fill(buyer, seller, 9_900, 1), fee(buyer, 100, 1)];
    // Creator sells, then creator buys back.
    let mut s = Sim::new();
    s.mint("maker", 1, 1);
    s.list("maker", 1, 10_000);
    s.lock("bob", 1, 10_000);
    assert_eq!(s.last("nft.locked")["royalty"], json!("0"));
    assert!(s.send(two("bob", "maker"))[0]);
    s.list("bob", 1, 10_000);
    s.lock("maker", 1, 10_000);
    assert!(s.send(two("maker", "bob"))[0]);
    // Issuer is @null.
    s.ok("maker", issuer("null"));
    s.list("maker", 1, 10_000);
    s.lock("bob", 1, 10_000);
    assert!(s.send(two("bob", "maker"))[0]);
}

#[test]
fn small_prices_round_without_losing_or_creating_hive() {
    for price in [100u128, 101, 119, 199, 333, 1_999, 10_001] {
        let mut s = Sim::with_nfts(1);
        s.list("alice", 1, price);
        s.lock("bob", 1, price);
        let l = s.last("nft.locked");
        let n = |k: &str| l[k].as_str().unwrap().parse::<u128>().unwrap();
        assert_eq!(n("fee"), price.div_ceil(100));
        assert_eq!(n("royalty"), price * 5 / 100);
        assert_eq!(n("seller_amount") + n("royalty") + n("fee"), price);
        let (site, base) = (n("fee") / 2, vec![fill("bob", "alice", n("seller_amount"), 1), royalty("bob", "maker", n("royalty"), 1)]);
        let split = |protocol: u128, site: u128| [base.clone(), vec![fee("bob", protocol, 1), partner("bob", "site", site, 1)]].concat();
        s.no_tx(split(n("fee") - site - 1, site + 1)); // an odd unit belongs to the protocol
        if site == 0 {
            s.no_tx([base.clone(), vec![partner("bob", "site", 1, 1)]].concat()); // too small to split
            assert!(s.send([base, vec![fee("bob", n("fee"), 1)]].concat())[0]);
        } else {
            assert!(s.send(split(n("fee") - site, site))[0]);
        }
    }
}

#[test]
fn a_late_payment_settles_only_if_nothing_changed_since() {
    let expired = || {
        let mut s = Sim::with_nfts(1);
        s.list("alice", 1, 10_000);
        s.lock("bob", 1, 10_000);
        s.skip(CLAIM_WINDOW_BLOCKS);
        s
    };
    // Still listed and nobody else locked it.
    let mut s = expired();
    s.skip(5);
    assert!(s.send(full("bob", 1))[0]);
    // Another buyer locked it.
    let mut s = expired();
    s.lock("carol", 1, 10_000);
    s.no_tx(full("bob", 1));
    assert!(s.send(full("carol", 1))[0]);
    // The owner did something else with it.
    for body in [unlist(&[1]), list(&[1], 10_000, NFT_BLOCK + 5_000)] {
        let mut s = expired();
        s.ok("alice", body);
        s.no_tx(full("bob", 1));
    }
    // The listing itself ran out.
    let mut s = Sim::with_nfts(1);
    let exp = s.next + 60;
    s.ok("alice", list(&[1], 10_000, exp));
    s.skip(exp - 30 - s.next);
    s.lock("bob", 1, 10_000);
    s.skip(CLAIM_WINDOW_BLOCKS);
    s.no_tx(full("bob", 1));
}

#[test]
fn a_lock_is_honoured_through_its_last_block_even_if_the_listing_ends() {
    let mut s = Sim::with_nfts(1);
    let exp = s.next + 60;
    s.ok("alice", list(&[1], 10_000, exp));
    s.skip(exp - 30 - s.next);
    s.lock("bob", 1, 10_000);
    s.skip(CLAIM_WINDOW_BLOCKS - 1);
    s.no_tx(vec![claim("carol", 1, 10_000)]);
    let _ = s;
    let mut s = Sim::with_nfts(1);
    let exp = s.next + 60;
    s.ok("alice", list(&[1], 10_000, exp));
    s.skip(exp - 30 - s.next);
    s.lock("bob", 1, 10_000);
    s.skip(CLAIM_WINDOW_BLOCKS - 1);
    assert!(s.send(full("bob", 1))[0], "block_num == expires_block");
}

// ---- Renting ----------------------------------------------------------------------------------

const DAY: u64 = 28_800;

#[test]
fn a_rental_never_moves_ownership_and_ends_by_itself() {
    let mut s = Sim::with_nfts(1);
    let exp = s.next + 1_000;
    s.ok("alice", rent_out(&[1], 10_000, exp, DAY));
    s.no_tx(vec![claim("bob", 1, 10_000)]); // a buyer can't be handed a rental
    s.no_tx(vec![rent("bob", 1, 10_000, DAY + 1)]);
    s.ok_tx(vec![rent("bob", 1, 10_000, DAY)]);
    let start = s.next;
    assert!(s.send(full("bob", 1))[0]);
    assert_eq!(s.last("nft.rented")["until_block"], json!(start + DAY));
    let exp = s.next + 1_000;
    for who in ["alice", "bob"] {
        for body in [transfer(&[1], "carol"), burn(&[1]), list(&[1], 10_000, exp), rent_out(&[1], 10_000, exp, DAY), unlist(&[1])] {
            s.no(who, body);
        }
    }
    s.ok("game", props(1, "xp=10"));
    s.skip(start + DAY - s.next - 2);
    s.no("bob", transfer(&[1], "carol"));
    s.no("alice", transfer(&[1], "carol"));
    s.ok("alice", transfer(&[1], "carol")); // block_num == until_block
}

#[test]
fn a_sale_listing_never_settles_as_a_rental() {
    let mut s = Sim::with_nfts(1);
    s.list("alice", 1, 10_000);
    s.no_tx(vec![rent("bob", 1, 10_000, DAY)]);
    // Sale swapped for a rental at the same price, just before the lock.
    let exp = s.next + 1_000;
    let done = s.send(vec![op("alice", rent_out(&[1], 10_000, exp, DAY)), claim("bob", 1, 10_000)]);
    assert_eq!(done, vec![true, false]);
}

// ---- Lending ----------------------------------------------------------------------------------
//
// Ways it could go wrong, written down before the code:
//  - two people can use one NFT: the owner moves, sells, burns or lends it again while it is lent out
//  - one card serves many accounts on the same day, because taking it back works at once
//  - the borrower sells, moves, burns, lends on or keeps it, or a stranger takes it back
//  - the owner of a rented NFT ends the rental that somebody paid for
//  - a buyer pays for an NFT that turns out to be lent out
//  - it never comes back, comes back a block early or late, or asking again moves the day it comes back
//  - one bad entry leaves half of the list lent

#[test]
fn a_lent_nft_has_one_user_and_comes_back_a_day_after_the_owner_asks() {
    let mut s = Sim::with_nfts(2);
    s.ok("alice", lend(&[1, 2], "bob"));
    assert_eq!(s.last("nft.delegated"), json!({"symbol": "KNIGHT", "to": "bob", "ids": [1, 2]}));
    s.skip(200);
    let nobody_can_touch = |s: &mut Sim, ids: &[u64]| {
        let exp = s.next + 1_000;
        for who in ["alice", "bob", "mallory", "maker"] {
            for body in [transfer(ids, "carol"), burn(ids), list(ids, 10_000, exp), rent_out(ids, 10_000, exp, DAY), unlist(ids),
                lend(ids, "carol"), lend(ids, "bob"), open(ids)] {
                s.no(who, body);
            }
        }
    };
    nobody_can_touch(&mut s, &[1]);
    for who in ["bob", "mallory", "maker", "game"] {
        s.no(who, take_back(&[1]));
    }
    s.ok("game", props(1, "xp=10"));

    let asked = s.next;
    s.ok("alice", take_back(&[1]));
    assert_eq!(s.last("nft.undelegated"), json!({"symbol": "KNIGHT", "ids": [1], "until_block": asked + DAY}));
    s.no("alice", take_back(&[1]));
    nobody_can_touch(&mut s, &[1]);
    s.skip(asked + DAY - s.next - 1);
    s.no("alice", transfer(&[1], "carol")); // the last block of the day
    s.ok("alice", lend(&[1], "carol")); // block_num == until_block
    nobody_can_touch(&mut s, &[1]);
    nobody_can_touch(&mut s, &[2]); // nobody asked for this one, so it is still lent out
    s.ok("alice", take_back(&[2]));
}

#[test]
fn a_paid_rental_cannot_be_taken_back() {
    let mut s = Sim::with_nfts(2);
    s.no("alice", take_back(&[1])); // not lent out at all
    let exp = s.next + 1_000;
    s.ok("alice", rent_out(&[1], 10_000, exp, 2 * DAY));
    s.ok_tx(vec![rent("bob", 1, 10_000, 2 * DAY)]);
    assert!(s.send(full("bob", 1))[0]);
    s.ok("alice", lend(&[2], "bob"));
    for who in ["alice", "bob"] {
        s.no(who, take_back(&[1]));
        s.no(who, take_back(&[2, 1]));
    }
    s.no("alice", lend(&[1], "carol"));
}

#[test]
fn what_cannot_be_lent_is_refused_and_one_bad_entry_refuses_all() {
    let mut s = pack_sim(5);
    let ids = s.mint("alice", 1, 51);
    let (pack, bobs) = (s.mint("alice", 3, 1)[0], s.mint("bob", 1, 1)[0]);
    let (free, listed, for_rent, reserved) = (ids[0], ids[1], ids[2], ids[3]);
    let exp = s.next + 1_000;
    s.ok("alice", list(&[listed, reserved], 10_000, exp));
    s.ok("alice", rent_out(&[for_rent], 10_000, exp, DAY));
    s.lock("carol", reserved, 10_000);
    for bad in [listed, for_rent, reserved, pack, bobs, 9_999] {
        s.no("alice", lend(&[bad], "carol"));
        s.no("alice", lend(&[free, bad], "carol"));
        s.no("alice", take_back(&[bad]));
    }
    for to in ["alice", "null", "Not An Account", ""] {
        s.no("alice", lend(&[free], to));
    }
    s.no("alice", lend(&[], "bob"));
    s.no("alice", lend(&[free, free], "bob"));
    s.no("alice", lend(&ids, "bob")); // 51
    s.no("alice", with(lend(&[free], "bob"), json!({"until_block": exp}))); // no such option, so never silently ignored
    s.no_tx(vec![posting("alice", lend(&[free], "bob"))]);
    s.ok("alice", unlist(&[listed, for_rent]));
    s.skip(CLAIM_WINDOW_BLOCKS + 1);
    s.ok("alice", unlist(&[reserved]));
    s.ok("alice", lend(&ids[..50], "bob"));
    s.no("alice", take_back(&[free, ids[50]])); // the second one was never lent
    s.no("alice", take_back(&[]));
    s.no("alice", take_back(&[free, free]));
    s.no_tx(vec![posting("alice", take_back(&[free]))]);
    s.ok("alice", take_back(&ids[..50]));
}

/// A buyer whose reservation ran out can still pay while the offer stands. Lending ends that chance.
#[test]
fn an_old_payment_never_takes_a_lent_nft() {
    let mut s = Sim::with_nfts(1);
    let exp = s.next + 100;
    s.ok("alice", list(&[1], 10_000, exp));
    s.lock("bob", 1, 10_000);
    s.skip(100);
    s.ok("alice", lend(&[1], "carol"));
    let done = s.send(full("bob", 1));
    assert!(done.iter().all(|d| !*d), "{done:?}");
    s.ok("alice", take_back(&[1]));
}

// ---- Packs ------------------------------------------------------------------------------------

/// `new()` plus type 3: a pack of `items` drawn from type 1 (weight 3) and the limited type 2 (weight 1).
fn pack_sim(items: u64) -> Sim {
    let mut s = Sim::new();
    s.ok("maker", add_types(json!([{"name": "Pack", "image": IMG}])));
    s.ok("maker", set_pack(3, items, json!([[1, 3], [2, 1]])));
    s
}

/// The draw exactly as SPEC.md §5.6 describes it, written independently of the engine.
fn expected_draw(block: u64, pack_id: u64, items: u64, table: &[(u64, u64)], left: &mut BTreeMap<u64, u64>) -> Vec<u64> {
    let id = hex::decode(Sim::block_id(block)).unwrap();
    (0..items)
        .map(|i| {
            let live: Vec<_> = table.iter().filter(|(t, _)| left.get(t).is_none_or(|n| *n > 0)).collect();
            let mut h = blake3::Hasher::new();
            for f in [&b"hivedex:nft-pack:v1"[..], &id, b"KNIGHT", &pack_id.to_be_bytes(), &i.to_be_bytes()] {
                h.update(&(f.len() as u64).to_be_bytes());
                h.update(f);
            }
            let total: u64 = live.iter().map(|(_, w)| w).sum();
            // 256-bit big-endian value mod total, one byte at a time.
            let mut n = h.finalize().as_bytes().iter().fold(0u64, |r, b| (r * 256 + u64::from(*b)) % total);
            let t = live.iter().find(|(_, w)| if n < *w { true } else { n -= w; false }).unwrap().0;
            if let Some(n) = left.get_mut(&t) {
                *n -= 1;
            }
            t
        })
        .collect()
}

fn opened(s: &Sim, block: u64) -> Vec<(u64, Vec<u64>)> {
    let mut v: Vec<_> = s.e.list_events_filtered(None, Some(block), Some("nft.pack_opened"), None, 200).unwrap().iter()
        .map(|e| (e.details["pack_id"].as_u64().unwrap(),
            e.details["items"].as_array().unwrap().iter().map(|i| i[0].as_u64().unwrap()).collect()))
        .collect();
    v.sort();
    v
}

#[test]
fn pack_contents_match_the_published_formula() {
    let mut s = pack_sim(5);
    let packs = s.mint("alice", 3, 6);
    let mut left = BTreeMap::from([(2, 2)]);
    for group in packs.chunks(3) {
        let b = s.next;
        let varied = left[&2] > 0; // once both limited copies are gone, every draw is type 1
        s.ok("alice", open(group));
        let want: Vec<_> = group.iter().map(|p| (*p, expected_draw(b, *p, 5, &[(1, 3), (2, 1)], &mut left))).collect();
        assert_eq!(opened(&s, b), want);
        assert!(!varied || want[0].1 != want[1].1, "packs in one op must not share a result (pick other ids if this is chance)");
    }
    assert_eq!(left[&2], 0, "30 draws should have used both limited copies");
}

#[test]
fn two_nodes_open_the_same_packs() {
    let run = || {
        let mut s = pack_sim(5);
        let packs = s.mint("alice", 3, 10);
        s.ok("alice", open(&packs));
        s.root
    };
    assert_eq!(run(), run());
}

#[test]
fn a_pack_can_always_be_opened() {
    let mut s = pack_sim(10);
    // Capacity 100: ten packs of ten fill it, even though only ten NFTs exist.
    s.no("maker", mint(vec![json!({"to": "alice", "type": 3}); 11]));
    let packs = s.mint("alice", 3, 10);
    s.no("maker", mint1("alice", 1));
    s.ok("maker", close());
    s.ok("maker", issuer("null"));
    let opened_in = s.next;
    s.ok("alice", open(&packs));
    // The contents exist, belong to the opener and follow the packs' ids.
    s.ok("alice", transfer(&(11..=60).collect::<Vec<_>>(), "bob"));
    s.ok("alice", transfer(&(61..=110).collect::<Vec<_>>(), "bob"));
    s.no("alice", transfer(&[111], "bob"));
    let total: usize = opened(&s, opened_in).iter().map(|(_, i)| i.len()).sum();
    assert_eq!(total, 100);
}

#[test]
fn burning_a_pack_frees_the_space_kept_for_its_contents() {
    let mut s = pack_sim(10);
    let packs = s.mint("alice", 3, 10);
    s.ok("alice", burn(&packs[..1]));
    s.no("maker", mint(vec![json!({"to": "alice", "type": 1}); 11]));
    s.ok("maker", mint(vec![json!({"to": "alice", "type": 1}); 10]));
}

#[test]
fn limited_items_in_a_pack_come_only_from_packs() {
    let mut s = pack_sim(5);
    s.no("maker", mint1("maker", 2));
    s.no("game", mint1("maker", 2));
    s.ok("maker", mint1("alice", 1));
}

#[test]
fn only_the_owner_opens_a_free_pack_once() {
    let mut s = pack_sim(2);
    let p = s.mint("alice", 3, 12);
    let sword = s.mint("alice", 1, 1)[0];
    s.no("mallory", open(&p[..1]));
    s.no("alice", open(&[sword]));
    s.no("alice", open(&[p[0], p[0]]));
    s.no("alice", open(&[p[0], sword]));
    s.no("alice", open(&p[..11]));
    s.no("alice", open(&[]));
    let exp = s.next + 500;
    s.ok("alice", list(&p[..1], 10_000, exp));
    s.no("alice", open(&p[..1]));
    s.lock("bob", p[0], 10_000);
    s.no("alice", open(&p[..1]));
    s.no("alice", rent_out(&p[1..2], 10_000, exp, DAY));
    s.ok("alice", open(&p[1..2]));
    s.no("alice", open(&p[1..2]));
    s.no("alice", transfer(&p[1..2], "bob"));
}

/// Every kind of pack has its own table of up to 300 types to read, so one op opens one kind only.
#[test]
fn packs_opened_together_are_all_of_one_kind() {
    let mut s = pack_sim(5);
    s.ok("maker", add_types(json!([{"name": "Other pack", "image": IMG}])));
    s.ok("maker", set_pack(4, 1, json!([[1, 1]])));
    let (a, b) = (s.mint("alice", 3, 2), s.mint("alice", 4, 2));
    let sword = s.mint("alice", 1, 1);
    s.no("alice", open(&[a[0], b[0]]));
    s.no("alice", open(&[a[0], sword[0]]));
    s.ok("alice", open(&a));
    s.ok("alice", open(&b));
}

#[test]
fn bad_pack_tables_are_refused() {
    let mut s = Sim::new();
    s.ok("maker", add_types(json!([{"name": "Pack", "image": IMG}, {"name": "Pack 2", "image": IMG}, {"name": "Used", "image": IMG}])));
    s.mint("alice", 5, 1);
    for (items, table) in [
        (0, json!([[1, 1]])), (11, json!([[1, 1]])), (1, json!([])), (1, json!([[1, 0]])), (1, json!([[1, 1_000_001]])),
        (1, json!([[1, 1], [1, 1]])), (1, json!([[1, 1], [99, 1]])), (1, json!([[1, 1], [3, 1]])), (1, json!([[2, 1]])),
    ] {
        s.no("maker", set_pack(3, items, table));
    }
    s.no("maker", set_pack(5, 1, json!([[1, 1]]))); // copies already exist
    for who in ["game", "alice"] {
        s.no(who, set_pack(3, 1, json!([[1, 1]])));
    }
    s.ok("maker", set_pack(3, 1, json!([[1, 1], [5, 1]])));
    s.no("maker", set_pack(3, 2, json!([[1, 1]]))); // odds are fixed
    s.no("maker", set_pack(4, 1, json!([[1, 1], [3, 1]]))); // no packs in packs
    s.no("maker", set_pack(1, 1, json!([[5, 1]]))); // already inside a pack
    s.ok("maker", close());
    s.no("maker", set_pack(4, 1, json!([[1, 1]])));
}

#[test]
fn real_openings_follow_the_published_odds() {
    let mut s = Sim::at(NFT_BLOCK);
    s.create("maker", "KNIGHT", json!({"capacity": 10_000}));
    s.ok("maker", add_types(json!([{"name": "A", "image": IMG}, {"name": "B", "image": IMG}, {"name": "C", "image": IMG}, {"name": "Pack", "image": IMG}])));
    s.ok("maker", set_pack(4, 10, json!([[1, 70], [2, 25], [3, 5]])));
    let mut got = BTreeMap::<u64, f64>::new();
    for group in s.mint("alice", 4, 1_000).chunks(10) {
        s.ok("alice", open(group));
        for (_, items) in opened(&s, s.next - 1) {
            items.iter().for_each(|t| *got.entry(*t).or_default() += 1.0);
        }
    }
    // 10,000 draws. Chi-squared with 2 degrees of freedom stays under 13.8 in 99.9% of fair runs.
    let chi: f64 = [(1, 7_000.0), (2, 2_500.0), (3, 500.0)].iter().map(|(t, e)| (got[t] - e) * (got[t] - e) / e).sum();
    assert!(chi < 13.8, "chi-squared {chi:.1}, got {got:?}");
}

// ---- Turning staking on for an existing token ---------------------------------------------------

const MIN_CD: u64 = MIN_UNSTAKE_COOLDOWN_BLOCKS;

fn enable(symbol: &str, cooldown: impl Into<Value>) -> Value {
    json!({"op": "token.enable_staking", "symbol": symbol, "unstake_cooldown_blocks": cooldown.into()})
}
fn token(kind: &str, symbol: &str, amount: u64, over: Value) -> Value {
    with(json!({"op": format!("token.{kind}"), "symbol": symbol, "amount": amount.to_string()}), over)
}

impl Sim {
    /// Token `symbol` by `maker`, who holds all 1,000 of it. Staking is off unless `over` says otherwise.
    #[track_caller]
    fn coin(&mut self, symbol: &str, over: Value) {
        self.reserve_token("maker", symbol);
        self.ok("maker", with(json!({"op": "token.create", "symbol": symbol, "precision": 0, "max_supply": "10000",
            "initial_supply": "1000", "mintable": false}), over));
    }

    fn record(&self, symbol: &str) -> TokenRecord {
        self.e.get_token(symbol).unwrap().unwrap()
    }
}

#[test]
fn staking_cannot_be_enabled_before_activation() {
    let mut s = Sim::at(NFT_BLOCK - 5);
    s.coin("COIN", json!({}));
    s.no("maker", enable("COIN", MIN_CD));
    let results = s.e.get_tx_results(&format!("tx{}", s.next - 1)).unwrap().unwrap_or_default();
    assert!(results.is_empty(), "must be ignored, not refused");
    s.skip(1);
    s.no("maker", enable("COIN", MIN_CD));
    assert_eq!(s.next, NFT_BLOCK);
    s.ok("maker", enable("COIN", MIN_CD));
}

#[test]
fn only_the_current_issuer_enables_staking_with_an_active_key() {
    let mut s = Sim::at(NFT_BLOCK);
    s.coin("COIN", json!({}));
    s.ok("maker", token("transfer", "COIN", 900, json!({"to": "whale"})));
    for who in ["whale", "mallory"] {
        s.no(who, enable("COIN", MIN_CD));
    }
    s.no_tx(vec![posting("maker", enable("COIN", MIN_CD))]);
    let hand_over = |symbol: &str, to: &str| json!({"op": "token.transfer_issuer", "symbol": symbol, "new_issuer": to});
    s.ok("maker", hand_over("COIN", "studio"));
    s.no("maker", enable("COIN", MIN_CD));
    s.ok("studio", enable("COIN", MIN_CD));
    // A token given to @null is frozen for good.
    s.coin("GONE", json!({}));
    s.ok("maker", hand_over("GONE", "null"));
    s.no("maker", enable("GONE", MIN_CD));
}

#[test]
fn the_cooldown_is_chosen_once_and_never_changes() {
    let mut s = Sim::at(NFT_BLOCK);
    s.coin("COIN", json!({}));
    s.ok("maker", enable("COIN", 5_000));
    s.coin("BORN", json!({"unstake_cooldown_blocks": 5_000}));
    for symbol in ["COIN", "BORN"] {
        for cooldown in [0, MIN_CD, 5_000, 5_001, MAX_UNSTAKE_COOLDOWN_BLOCKS] {
            s.no("maker", enable(symbol, cooldown));
        }
        assert_eq!(s.record(symbol).unstake_cooldown_blocks, 5_000);
    }
}

#[test]
fn bad_cooldowns_and_unknown_tokens_are_refused() {
    let mut s = Sim::new(); // has the NFT collection KNIGHT
    s.coin("COIN", json!({}));
    for bad in [json!(0), json!(MIN_CD - 1), json!(MAX_UNSTAKE_COOLDOWN_BLOCKS + 1), json!(u64::MAX), json!(-1), json!(1_200.5),
        json!("5000"), Value::Null] {
        s.no("maker", enable("COIN", bad));
    }
    s.no("maker", json!({"op": "token.enable_staking", "symbol": "COIN"}));
    s.no("maker", enable("NOPE", MIN_CD));
    s.no("maker", enable("KNIGHT", MIN_CD));
    s.ok("maker", enable("COIN", MAX_UNSTAKE_COOLDOWN_BLOCKS));
    s.coin("LEAST", json!({}));
    s.ok("maker", enable("LEAST", MIN_CD));
}

#[test]
fn enabling_staking_changes_nothing_else() {
    let mut s = Sim::at(NFT_BLOCK);
    s.coin("COIN", json!({"metadata": {"name": "Coin"}}));
    s.coin("MINT", json!({"mintable": true}));
    // A fair launch keeps paying its claims out as liquid tokens, as holders were told.
    s.coin("FAIR", json!({"hp_launch": {"delegatee": "maker", "duration_blocks": 28_800, "start_delay_blocks": 0,
        "emission_curve": "flat", "stake_on_claim": false}}));
    for symbol in ["COIN", "MINT", "FAIR"] {
        let before = s.record(symbol);
        s.ok("maker", enable(symbol, 7_000));
        assert_eq!(s.last("token.staking_enabled"), json!({"symbol": symbol, "unstake_cooldown_blocks": 7_000}));
        assert_eq!(s.record(symbol), TokenRecord { unstake_cooldown_blocks: 7_000, ..before });
        assert_eq!(s.e.get_balance("maker", symbol).unwrap(), 1_000);
    }
}

#[test]
fn staking_works_in_full_once_enabled() {
    let mut s = Sim::at(NFT_BLOCK);
    s.coin("COIN", json!({}));
    s.ok("maker", token("transfer", "COIN", 300, json!({"to": "alice"})));
    let all = |s: &mut Sim, allowed: bool| {
        for (who, body) in [
            ("alice", token("stake", "COIN", 200, json!({}))),
            ("maker", json!({"op": "token.stake_many", "symbol": "COIN", "recipients": [["bob", "200"]]})),
            ("alice", token("delegate", "COIN", 50, json!({"to": "carol"}))),
            ("maker", token("distribute_stakers", "COIN", 100, json!({}))),
            ("alice", json!({"op": "token.claim_stake_rewards", "symbol": "COIN"})),
            ("alice", token("unstake", "COIN", 150, json!({}))),
        ] {
            if allowed { s.ok(who, body) } else { s.no(who, body) }
        }
    };
    all(&mut s, false);
    s.ok("maker", enable("COIN", MIN_CD));
    all(&mut s, true);
    // 300 - 200 staked + half of the 100 paid to stakers; the unstaked 150 return after exactly the cooldown.
    let liquid = |s: &Sim| s.e.get_balance("alice", "COIN").unwrap();
    assert_eq!(liquid(&s), 150);
    s.skip(MIN_CD - 1);
    assert_eq!(liquid(&s), 150);
    s.skip(1);
    assert_eq!(liquid(&s), 300);
}
