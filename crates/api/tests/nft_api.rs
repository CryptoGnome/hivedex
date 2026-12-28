//! NFT endpoints, written before the code: what a site, wallet or game would see over HTTP.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use hivedex_api::{build_router, AppState, PublicLimitsConfig};
use hivedex_engine::Engine;
use hivedex_protocol::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const IMG: &str = "ipfs://bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";

struct Node {
    _dir: tempfile::TempDir,
    e: Arc<Engine>,
    app: Router,
    next: u64,
}

impl Node {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let e = Arc::new(Engine::open(dir.path().join("n.redb"), NFT_ACTIVATION_BLOCK).unwrap());
        let (ws, _) = tokio::sync::broadcast::channel(8);
        let app = build_router(AppState::new(e.clone(), Arc::new(AtomicU64::new(0)), ws));
        Node { _dir: dir, e, app, next: NFT_ACTIVATION_BLOCK }
    }

    /// One block with one transaction; every op must succeed.
    fn send(&mut self, operations: Vec<HiveOperation>) {
        let n = operations.len() as u64;
        self.apply(operations, n);
    }

    /// The transfers that pay for a locked NFT. Only the seller's counts as an applied op.
    fn pay_in_one(&mut self, operations: Vec<HiveOperation>) {
        self.apply(operations, 1);
    }

    fn apply(&mut self, operations: Vec<HiveOperation>, applied: u64) {
        let b = self.next;
        let transactions = if operations.is_empty() { vec![] } else { vec![HiveTransaction { tx_id: format!("t{b}"), operations }] };
        let s = self.e.apply_block(&HiveBlock {
            block_num: b,
            block_id: format!("{b:040x}"),
            previous: format!("{:040x}", b - 1),
            timestamp: "2026-12-15T06:00:00".into(),
            witness: "w1".into(),
            transactions,
        }).unwrap();
        assert_eq!(s.ops_applied, applied, "block {b}");
        self.next += 1;
    }

    fn op(&mut self, who: &str, mut body: Value) {
        if body["symbol"].is_null() {
            body["symbol"] = json!("KNIGHT");
        }
        self.send(vec![HiveOperation::CustomJson(CustomJsonOp {
            id: PROTOCOL_ID.into(),
            required_auths: vec![who.into()],
            required_posting_auths: vec![],
            json: body.to_string(),
        })]);
    }

    fn list(&mut self, who: &str, ids: &[u64], price: u64, blocks: u64, rent: Option<u64>) {
        let expiry = self.next + blocks;
        self.op(who, json!({"op": "nft.list", "ids": ids, "price_hive": price.to_string(), "expiry_block": expiry, "rent_blocks": rent}));
    }

    async fn raw(&self, path: &str) -> (StatusCode, Value) {
        let r = self.app.clone().oneshot(Request::builder().uri(path).body(Body::empty()).unwrap()).await.unwrap();
        let status = r.status();
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> Value {
        let (status, v) = self.raw(path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {v}");
        assert_eq!(v["ok"], json!(true));
        v
    }

    async fn ids(&self, path: &str) -> Vec<u64> {
        ids(&self.get(path).await)
    }

    /// Every id across all pages, following `next_cursor`.
    async fn all(&self, path: &str) -> Vec<u64> {
        let (mut out, mut cursor) = (vec![], String::new());
        for _ in 0..1_000 {
            let v = self.get(&format!("{path}{cursor}")).await;
            out.extend(ids(&v));
            match v["next_cursor"].as_str() {
                Some(c) => cursor = format!("&cursor={c}"),
                None => return out,
            }
        }
        panic!("pages never end: {path}");
    }
}

fn ids(v: &Value) -> Vec<u64> {
    v["items"].as_array().unwrap().iter().map(|i| i["id"].as_u64().unwrap()).collect()
}

fn pay(from: &str, to: &str, raw: u128, memo: &str) -> HiveOperation {
    HiveOperation::Transfer(L1TransferOp {
        from: from.into(),
        to: to.into(),
        amount_raw: raw,
        asset: L1Asset::Hive,
        memo: memo.into(),
    })
}

/// `KNIGHT` by `maker`: swords (1), 2 blades (2), packs (3); ids 1..=10 are alice's swords.
fn node() -> Node {
    let mut n = Node::new();
    for symbol in ["AXE", "KNIGHT"] {
        n.send(vec![pay("maker", CLAIM_FEE_ACCOUNT, 50_000, &format!("hivedex:reserve:{symbol}"))]);
        n.op("maker", json!({"op": "nft.create_collection", "symbol": symbol, "capacity": 10_000, "royalty_bps": 500,
            "mutable_props": true, "metadata": {"name": "Knights"}}));
    }
    n.op("maker", json!({"op": "nft.add_types", "types": [
        {"name": "Sword", "image": IMG, "rarity": "Common"},
        {"name": "Blade", "image": IMG, "rarity": "Legendary", "max_supply": 2},
        {"name": "Pack", "image": IMG}]}));
    n.op("maker", json!({"op": "nft.set_pack", "type": 3, "items": 2, "table": [[1, 9], [2, 1]]}));
    n.op("maker", json!({"op": "nft.mint", "items": vec![json!({"to": "alice", "type": 1}); 10]}));
    n
}

const ITEMS: &str = "/v1/nft/collections/KNIGHT/items";

#[tokio::test]
async fn collections_types_and_odds() {
    let mut n = node();
    assert_eq!(n.get("/v1/status").await["nft_activation_block"], json!(NFT_ACTIVATION_BLOCK));
    let v = n.get("/v1/nft/collections").await;
    let symbols: Vec<_> = v["collections"].as_array().unwrap().iter().map(|c| c["symbol"].clone()).collect();
    assert_eq!(symbols, ["AXE", "KNIGHT"]);
    let page = n.get("/v1/nft/collections?limit=1").await;
    assert_eq!(page["next_cursor"], json!("AXE"));
    assert_eq!(n.get("/v1/nft/collections?limit=1&cursor=AXE").await["collections"][0]["symbol"], json!("KNIGHT"));

    let c = n.get("/v1/nft/collections/knight").await["collection"].clone();
    assert_eq!((&c["issuer"], &c["used"], &c["royalty_bps"]), (&json!("maker"), &json!(10), &json!(500)));
    assert_eq!(c["floor_hive"], Value::Null);
    n.list("alice", &[3], 1_000, 100, Some(28_800)); // a rental is not a floor price
    assert_eq!(n.get("/v1/nft/collections/KNIGHT").await["collection"]["floor_hive"], Value::Null);
    n.list("alice", &[1], 9_000, 100, None);
    n.list("alice", &[2], 5_000, 60, None);
    assert_eq!(n.get("/v1/nft/collections/KNIGHT").await["collection"]["floor_hive"], json!("5000"));
    for _ in 0..60 {
        n.send(vec![]);
    }
    assert_eq!(n.get("/v1/nft/collections/KNIGHT").await["collection"]["floor_hive"], json!("9000"));

    let t = n.get("/v1/nft/collections/KNIGHT/types").await["types"].clone();
    assert_eq!((&t[0]["type"], &t[0]["name"], &t[0]["minted"]), (&json!(1), &json!("Sword"), &json!(10)));
    assert_eq!((&t[1]["pack_only"], &t[0]["pack_only"]), (&json!(true), &json!(false)));
    assert_eq!(t[2]["pack"], json!({"items": 2, "table": [[1, 9], [2, 1]]}));
    let page = n.get("/v1/nft/collections/KNIGHT/types?limit=2").await;
    assert_eq!(page["next_cursor"], json!("2"));
}

#[tokio::test]
async fn one_nft_shows_its_type_and_stats() {
    let mut n = node();
    let props = r#"{"level":12,"class":"Mage"}"#;
    n.op("maker", json!({"op": "nft.set_props", "items": [{"id": 1, "props": props}, {"id": 2, "props": "just a note"}]}));
    let v = n.get(&format!("{ITEMS}/1")).await;
    let i = &v["item"];
    assert_eq!((&i["id"], &i["owner"], &i["type"], &i["name"]), (&json!(1), &json!("alice"), &json!(1), &json!("Sword")));
    assert_eq!((&i["image"], &i["rarity"], &i["is_pack"]), (&json!(IMG), &json!("Common"), &json!(false)));
    assert_eq!(i["props"], json!(props));
    assert_eq!(i["attributes"], json!([{"trait_type": "level", "value": 12}, {"trait_type": "class", "value": "Mage"}]));
    assert_eq!(n.get(&format!("{ITEMS}/2")).await["item"]["attributes"], Value::Null);
}

#[tokio::test]
async fn pages_never_skip_or_repeat_and_filters_combine() {
    let mut n = node();
    n.op("maker", json!({"op": "nft.mint", "items": vec![json!({"to": "bob", "type": 3}); 5]}));
    n.op("maker", json!({"op": "nft.mint", "items": [{"to": "bob", "type": 1, "id": 5_000}]}));
    n.op("alice", json!({"op": "nft.burn", "ids": [4]}));
    let every: Vec<u64> = (1..=15).filter(|i| *i != 4).chain([5_000]).collect();
    assert_eq!(n.all("/v1/nft/accounts/alice?limit=3").await, (1..=10).filter(|i| *i != 4).collect::<Vec<_>>());
    for limit in [1, 3, 7, 100] {
        assert_eq!(n.all(&format!("{ITEMS}?limit={limit}")).await, every);
    }
    assert_eq!(n.all(&format!("{ITEMS}?limit=2&type=3")).await, (11..=15).collect::<Vec<_>>());
    assert_eq!(n.all(&format!("{ITEMS}?limit=2&rarity=Common&type=1")).await.len(), 10);
    assert_eq!(n.all(&format!("{ITEMS}?limit=2&rarity=Legendary")).await.len(), 0);
    assert!(n.ids("/v1/nft/collections/AXE/items").await.is_empty(), "collections must not mix");
}

#[tokio::test]
async fn the_market_shows_only_open_listings_cheapest_first() {
    let mut n = node();
    n.list("alice", &[1, 2], 9_000, 100, None);
    n.list("alice", &[3], 100, 100, None);
    n.list("alice", &[4], 200, 60, None);
    n.list("alice", &[5], 50_000, 100, None);
    n.list("alice", &[6, 7], 300, 100, Some(28_800));
    let sale = format!("{ITEMS}?listed=sale&limit=2");
    assert_eq!(n.all(&sale).await, [3, 4, 1, 2, 5]);
    assert_eq!(n.ids(&format!("{ITEMS}?listed=rent")).await, [6, 7]);
    n.list("alice", &[5], 150, 1_000, None); // repriced
    n.op("alice", json!({"op": "nft.unlist", "ids": [1]}));
    assert_eq!(n.all(&sale).await, [3, 5, 4, 2]);
    for _ in 0..60 {
        n.send(vec![]);
    }
    assert_eq!(n.all(&sale).await, [3, 5, 2], "an expired listing is not for sale");
    assert_eq!(n.get(&format!("{ITEMS}/4")).await["item"]["listing"], Value::Null);
}

#[tokio::test]
async fn a_purchase_moves_the_nft_between_accounts_and_shows_what_to_pay() {
    let mut n = node();
    n.list("alice", &[1], 10_000, 100, None);
    n.send(vec![pay("bob", CLAIM_FEE_ACCOUNT, 10, "hivedex:nft_claim:KNIGHT:1:10000")]);
    let i = n.get(&format!("{ITEMS}/1")).await["item"].clone();
    assert_eq!(i["lock"], json!({"buyer": "bob", "expires_block": n.next - 1 + CLAIM_WINDOW_BLOCKS, "seller_amount": "9400",
        "royalty": "500", "royalty_to": "maker", "fee": "100"}));
    assert_eq!(n.ids("/v1/nft/accounts/bob?role=buyer").await, [1]);
    n.send(vec![]);
    n.pay_in_one(vec![pay("bob", "alice", 9_400, "hivedex:nft_fill:KNIGHT:1"), pay("bob", "maker", 500, "hivedex:nft_royalty:KNIGHT:1"),
        pay("bob", CLAIM_FEE_ACCOUNT, 100, "hivedex:nft_fee:KNIGHT:1")]);
    assert_eq!(n.ids("/v1/nft/accounts/bob").await, [1]);
    assert_eq!(n.ids("/v1/nft/accounts/alice").await, (2..=10).collect::<Vec<_>>());
    assert!(n.ids("/v1/nft/accounts/bob?role=buyer").await.is_empty());
    assert!(n.ids(&format!("{ITEMS}?listed=sale")).await.is_empty());
    let sold = n.get("/v1/events?to=alice&kind=nft.sold").await;
    assert_eq!(sold["events"].as_array().unwrap().len(), 1, "the seller must find the sale in their history");
}

#[tokio::test]
async fn renters_and_expired_locks() {
    let mut n = node();
    n.list("alice", &[1], 10_000, 1_000, Some(28_800));
    n.list("alice", &[2], 10_000, 1_000, None);
    n.send(vec![pay("bob", CLAIM_FEE_ACCOUNT, 10, "hivedex:nft_rent:KNIGHT:1:10000:28800")]);
    n.send(vec![pay("bob", CLAIM_FEE_ACCOUNT, 10, "hivedex:nft_claim:KNIGHT:2:10000")]);
    assert_eq!(n.ids("/v1/nft/accounts/bob?role=buyer").await, [1, 2]);
    for _ in 0..CLAIM_WINDOW_BLOCKS {
        n.send(vec![]);
    }
    assert!(n.ids("/v1/nft/accounts/bob?role=buyer").await.is_empty(), "an expired lock must not invite a payment");
    assert_eq!(n.get(&format!("{ITEMS}/2")).await["item"]["lock"], Value::Null);

    n.list("alice", &[3], 10_000, 1_000, Some(28_800));
    n.send(vec![pay("bob", CLAIM_FEE_ACCOUNT, 10, "hivedex:nft_rent:KNIGHT:3:10000:28800")]);
    let start = n.next;
    n.pay_in_one(vec![pay("bob", "alice", 9_400, "hivedex:nft_fill:KNIGHT:3"), pay("bob", "maker", 500, "hivedex:nft_royalty:KNIGHT:3"),
        pay("bob", CLAIM_FEE_ACCOUNT, 100, "hivedex:nft_fee:KNIGHT:3")]);
    let v = n.get("/v1/nft/accounts/bob?role=renter").await;
    assert_eq!((ids(&v), &v["items"][0]["rental"]), (vec![3], &json!({"renter": "bob", "until_block": start + 28_800})));
    assert!(n.ids("/v1/nft/accounts/bob").await.is_empty(), "a renter is not the owner");
    assert_eq!(n.ids("/v1/nft/accounts/alice").await.len(), 10);
    while n.next < start + 28_800 {
        n.send(vec![]);
    }
    assert!(n.ids("/v1/nft/accounts/bob?role=renter").await.is_empty(), "a rental ends on its own");
    assert_eq!(n.get(&format!("{ITEMS}/3")).await["item"]["rental"], Value::Null);
}

#[tokio::test]
async fn a_rare_item_at_the_end_of_a_long_list_is_still_found() {
    let mut n = node();
    for _ in 0..60 {
        n.op("maker", json!({"op": "nft.mint", "items": vec![json!({"to": "alice", "type": 1}); 100]}));
    }
    n.op("maker", json!({"op": "nft.mint", "items": [{"to": "alice", "type": 3}]}));
    assert_eq!(n.all(&format!("{ITEMS}?type=3")).await, [6_011]);
}

#[tokio::test]
async fn account_pages_cover_every_collection_and_one_at_a_time() {
    let mut n = node();
    n.op("maker", json!({"op": "nft.add_types", "symbol": "AXE", "types": [{"name": "Axe", "image": IMG}]}));
    n.op("maker", json!({"op": "nft.mint", "symbol": "AXE", "items": vec![json!({"to": "alice", "type": 1}); 3]}));
    let mut expect: Vec<u64> = (1..=3).collect();
    expect.extend(1..=10);
    assert_eq!(n.all("/v1/nft/accounts/alice?limit=4").await, expect);
    let v = n.get("/v1/nft/accounts/alice?symbol=AXE").await;
    assert_eq!((ids(&v), &v["items"][0]["symbol"]), (vec![1, 2, 3], &json!("AXE")));
    assert!(n.ids("/v1/nft/accounts/ali").await.is_empty(), "accounts sharing a prefix must not mix");
}

const SEARCH: &str = "/v1/nft/collections/KNIGHT/search";

/// Written with the ways a marketplace page could mislead a buyer: common NFTs ranked as rare, equal ones ranked
/// apart, players' own names making everything unique, a filter that lets others through, prices of rentals or ended
/// offers in the order, pages that skip or repeat equal prices, and answers from before the last change.
#[tokio::test]
async fn search_ranks_filters_and_sorts() {
    let mut n = node();
    // 1..=10 are swords without stats; 11 and 12 are packs; 13..=16 are swords with stats.
    n.op("maker", json!({"op": "nft.mint", "items": [{"to": "bob", "type": 3}, {"to": "bob", "type": 3},
        {"to": "bob", "type": 1, "props": r#"{"class":"Mage","level":5,"shiny":true}"#},
        {"to": "bob", "type": 1, "props": r#"{"class":"Mage","level":60}"#},
        {"to": "carol", "type": 1, "props": r#"{"class":"Rogue","level":7.5}"#},
        {"to": "carol", "type": 1, "props": "class: Mage"}]}));
    let v = n.get(&format!("{SEARCH}?sort=rarest")).await;
    assert_eq!(v["total"], json!(16));
    let ranks: Vec<_> = v["items"].as_array().unwrap().iter().map(|i| (i["id"].as_u64().unwrap(), i["rank"].as_u64().unwrap())).collect();
    // Sum of -log2(share) over type, class and shiny, where having none counts too: the only shiny one 7.19, the
    // only Rogue 4.29, the two packs 3 + 0.30 + 0.09, the other Mage 0.19 + 3 + 0.09, then plain swords alike.
    assert_eq!(ranks[..5], [(13, 1), (15, 2), (11, 3), (12, 3), (14, 5)]);
    assert!(ranks[5..].iter().all(|(_, r)| *r == 6), "NFTs that are alike share a rank: {ranks:?}");

    let search = |q: &str| format!("{SEARCH}?limit=2&{q}");
    let traits = |t: Value| search(&format!("traits={}", t.to_string().replace('"', "%22").replace('{', "%7B").replace('}', "%7D")));
    assert_eq!(n.all(&traits(json!([{"name": "class", "any": ["Mage"]}]))).await, [13, 14]);
    assert_eq!(n.all(&traits(json!([{"name": "class", "any": ["Mage", "Rogue"]}, {"name": "level", "min": 6, "max": 59}]))).await, [15]);
    assert_eq!(n.all(&traits(json!([{"name": "shiny", "any": ["true"]}]))).await, [13]);
    assert_eq!(n.all(&traits(json!([{"name": "level", "any": ["Mage"]}]))).await, [] as [u64; 0]);
    assert_eq!(n.all(&search("type=3")).await, [11, 12]);
    assert_eq!(n.all(&search("q=PAC")).await, [11, 12]);
    assert_eq!(n.all(&search("rarities=%5B%22Common%22,%22Epic%22%5D&sort=newest")).await[..4], [16, 15, 14, 13]);
    assert_eq!(n.all(&search("sort=stat_desc:level")).await, [14, 15, 13], "only NFTs that have the stat");
    assert_eq!(n.all(&search("sort=stat:level")).await, [13, 15, 14]);
    assert_eq!(n.all(&search("q=14")).await, [14], "a number finds that NFT");
    assert_eq!(n.all("/v1/nft/collections/AXE/search?limit=2").await, [] as [u64; 0], "collections must not mix");
}

#[tokio::test]
async fn one_of_a_kind_comes_before_several_shared_traits() {
    let mut n = node();
    let crown = json!({"to": "bob", "type": 1, "props": r#"{"crown":true}"#});
    let fancy = json!({"to": "bob", "type": 1, "props": r#"{"cape":true,"ring":true,"horn":true}"#});
    n.op("maker", json!({"op": "nft.mint", "items": [fancy, fancy, crown]}));
    let v = n.get(&format!("{SEARCH}?sort=rarest&limit=3")).await;
    assert_eq!(ids(&v), [13, 11, 12]);
}

#[tokio::test]
async fn search_sees_the_market_as_it_is_now() {
    let mut n = node();
    n.list("alice", &[5, 1, 2], 9_000, 1_000, None);
    n.list("alice", &[3], 100, 1_000, None);
    n.list("alice", &[4], 200, 60, None);
    n.list("alice", &[6], 100, 1_000, Some(28_800));
    let sale = |q: &str| format!("{SEARCH}?listed=sale&limit=2&{q}");
    assert_eq!(n.all(&sale("sort=price")).await, [3, 4, 1, 2, 5]);
    assert_eq!(n.all(&sale("sort=price_desc")).await, [1, 2, 5, 4, 3]);
    assert_eq!(n.all(&sale("sort=recent")).await, [4, 3, 1, 2, 5]);
    assert_eq!(n.all(&sale("sort=price&min_price=150&max_price=9000")).await, [4, 1, 2, 5]);
    assert_eq!(n.get(&sale("max_price=200")).await["total"], json!(2), "the total is for all pages");
    assert_eq!(n.all(&format!("{SEARCH}?listed=rent&limit=2")).await, [6]);
    assert_eq!(n.all(&format!("{SEARCH}?limit=3&sort=price")).await[..6], [3, 4, 1, 2, 5, 6], "offers for sale first, then the rest");

    let props = r#"{"level":2}"#;
    n.op("maker", json!({"op": "nft.set_props", "items": [{"id": 1, "props": props}]}));
    assert_eq!(n.all(&sale("sort=recent")).await, [4, 3, 1, 2, 5], "a stat change is not a new offer");
    assert_eq!(n.all(&sale("sort=stat_desc:level")).await, [1], "a change shows at once");
    n.list("alice", &[5], 8_000, 1_000, None);
    n.op("alice", json!({"op": "nft.unlist", "ids": [3]}));
    assert_eq!(n.all(&sale("sort=recent")).await, [5, 4, 1, 2]);
    n.send(vec![pay("bob", CLAIM_FEE_ACCOUNT, 9, "hivedex:nft_claim:KNIGHT:2:9000")]);
    let v = n.get(&sale("sort=price_desc")).await;
    assert_eq!((ids(&v), &v["items"][1]["lock"]["buyer"]), (vec![1, 2], &json!("bob")));
    for _ in 0..60 {
        n.send(vec![]);
    }
    assert_eq!(n.all(&sale("sort=price")).await, [5, 1, 2], "an ended offer is not for sale");
    assert_eq!(n.get(&sale("sort=price")).await["total"], json!(3), "nor counted");
    assert_eq!(n.get("/v1/nft/collections/KNIGHT/traits").await["for_sale"], json!(3));
    assert_eq!(n.get(&sale("sort=price_desc")).await["items"][1]["lock"], Value::Null);
}

#[tokio::test]
async fn traits_summary_counts_what_exists_and_what_is_for_sale() {
    let mut n = node();
    let props = [r#"{"class":"Mage","level":5,"shiny":true}"#, r#"{"class":"Mage","level":60}"#, r#"{"class":"Rogue"}"#, "note"];
    let items: Vec<_> = props.iter().map(|p| json!({"to": "bob", "type": 1, "props": p})).collect();
    n.op("maker", json!({"op": "nft.mint", "items": items}));
    n.list("bob", &[11, 13], 5_000, 1_000, None);
    n.list("bob", &[12], 5_000, 1_000, Some(28_800));
    let v = n.get("/v1/nft/collections/KNIGHT/traits").await;
    assert_eq!((&v["total"], &v["owners"], &v["for_sale"], &v["for_rent"]), (&json!(14), &json!(2), &json!(2), &json!(1)));
    assert_eq!(v["traits"], json!([
        {"name": "class", "count": 3, "values": [{"value": "Mage", "count": 2, "for_sale": 1}, {"value": "Rogue", "count": 1, "for_sale": 1}]},
        {"name": "level", "count": 2, "values": [], "min": 5.0, "max": 60.0},
        {"name": "shiny", "count": 1, "values": [{"value": "true", "count": 1, "for_sale": 1}]},
    ]));
    assert_eq!(v["rarities"], json!([{"value": "Common", "count": 14, "for_sale": 2}]));
}

#[tokio::test]
async fn names_players_choose_do_not_count_as_rare() {
    let mut n = node();
    let named = |i: u64| json!({"to": "alice", "type": 1, "props": format!(r#"{{"nick":"n{i}","side":"{}"}}"#, if i == 7 { "dark" } else { "light" })});
    for chunk in (0..300).collect::<Vec<u64>>().chunks(50) {
        n.op("maker", json!({"op": "nft.mint", "items": chunk.iter().map(|i| named(*i)).collect::<Vec<_>>()}));
    }
    let v = n.get(&format!("{SEARCH}?sort=rarest&limit=3&type=1")).await;
    assert_eq!(v["items"][0]["id"], json!(18), "the only dark one");
    let v = n.get("/v1/nft/collections/KNIGHT/traits").await;
    let names: Vec<_> = v["traits"].as_array().unwrap().iter().map(|t| t["name"].clone()).collect();
    assert_eq!(names, ["side"], "300 different nicknames are not a filter");

    // Shop shelves of equal prices: every page continues where the last one stopped.
    for from in [211, 11, 111, 161, 61, 261] {
        n.list("alice", &(from..from + 50).collect::<Vec<_>>(), 5_000, 1_000, None);
    }
    for sort in ["price", "price_desc", "rarest"] {
        let ids = n.all(&format!("{SEARCH}?listed=sale&limit=7&sort={sort}")).await;
        let expect: Vec<u64> = if sort == "rarest" { [18].into_iter().chain((11..=310).filter(|i| *i != 18)).collect() } else { (11..=310).collect() };
        assert_eq!(ids, expect, "{sort}");
    }
}

/// A creator can put anything in stats and rarities. Ways that could hurt a node or mislead a buyer: an answer of
/// megabytes, long texts that make an NFT look rare, thousands of names to remember.
#[tokio::test]
async fn countless_stats_and_rarities_give_a_short_answer() {
    let mut n = node();
    for from in (0..300).step_by(20) {
        let types: Vec<_> = (from..from + 20).map(|i| json!({"name": "T", "image": IMG, "rarity": format!("rarity {i:0>25}")})).collect();
        n.op("maker", json!({"op": "nft.add_types", "types": types}));
    }
    let stats = |i: u64| (0..30).map(|k| format!(r#""{}":"v{i}""#, if i < 150 { k } else { 1_000 + i * 30 + k })).collect::<Vec<_>>().join(",");
    let items: Vec<_> = (0..300).map(|i| json!({"to": "bob", "type": 4 + i, "props": format!("{{{}}}", stats(i))})).collect();
    for ten in items.chunks(10) {
        n.op("maker", json!({"op": "nft.mint", "items": ten}));
    }
    let long = "x".repeat(65);
    n.op("maker", json!({"op": "nft.mint", "items": [{"to": "bob", "type": 1, "props": format!(r#"{{"0":"{long}"}}"#)}]}));

    let v = n.get("/v1/nft/collections/KNIGHT/traits").await;
    assert!(v.to_string().len() < 300_000, "{} bytes", v.to_string().len());
    assert_eq!(v["total"], json!(311), "the counts are still for everything");
    assert_eq!(v["rarities"].as_array().unwrap().len(), 200);
    let traits = v["traits"].as_array().unwrap();
    let values: usize = traits.iter().map(|t| t["values"].as_array().unwrap().len()).sum();
    assert!((1_000..=2_000).contains(&values), "{values} values");
    assert!(!v.to_string().contains(&long), "a long text is not a trait");
    let (plain, wordy) = (n.get(&format!("{SEARCH}?sort=id&limit=1")).await, n.get(&format!("{SEARCH}?sort=newest&limit=1")).await);
    assert_eq!((ids(&wordy), &wordy["items"][0]["rank"]), (vec![311], &plain["items"][0]["rank"]), "nor does it make an NFT rare");
}

#[tokio::test]
async fn a_search_past_the_end_or_with_endless_filters_costs_nothing() {
    let n = node();
    let v = n.get(&format!("{SEARCH}?cursor=99999999")).await;
    assert_eq!((ids(&v).len(), &v["total"], &v["next_cursor"]), (0, &json!(10), &Value::Null));
    let list = |n: usize| format!("{SEARCH}?rarities=%5B{}%5D", vec!["%22a%22"; n].join(","));
    assert_eq!(n.get(&list(50)).await["total"], json!(0));
    assert_eq!(n.raw(&list(51)).await.0, StatusCode::BAD_REQUEST);
}

/// Someone could offer many NFTs cheaply for a few minutes only to hide the real floor price.
#[tokio::test]
async fn ended_offers_never_hide_the_floor_price() {
    let mut n = node();
    for _ in 0..6 {
        n.op("maker", json!({"op": "nft.mint", "items": vec![json!({"to": "alice", "type": 1}); 100]}));
    }
    for from in (11..611).step_by(50) {
        n.list("alice", &(from..from + 50).collect::<Vec<_>>(), 100, 60, None);
    }
    n.list("alice", &[1], 5_000, 1_000, None);
    for _ in 0..61 {
        n.send(vec![]);
    }
    assert_eq!(n.get("/v1/nft/collections/KNIGHT").await["collection"]["floor_hive"], json!("5000"));
}

/// Answers nobody reads stay in the node's memory: one visitor could ask for thousands, or be locked out for good
/// after a bad connection.
#[tokio::test(flavor = "multi_thread")]
async fn answers_nobody_reads_are_limited_and_forgotten_once_the_visitor_is_gone() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut n = node();
    let props = format!("{{{}}}", (0..50).map(|k| format!(r#""n{k:02}":"""#)).collect::<Vec<_>>().join(","));
    for _ in 0..20 {
        n.op("maker", json!({"op": "nft.mint", "items": vec![json!({"to": "alice", "type": 1, "props": props}); 9]}));
    }
    let (ws, _) = tokio::sync::broadcast::channel(8);
    let app = build_router(AppState::new(n.e.clone(), Arc::new(AtomicU64::new(0)), ws).with_public_limits(PublicLimitsConfig {
        rate_limit_rps: 0, rate_limit_burst: 0, ws_max_per_ip: 0, trust_proxy: false }));
    // Small network buffers, so that unread answers stay in the node as they do on a real connection.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_send_buffer_size(16 << 10).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(64).unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    let ask = async || {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4 << 10).unwrap();
        let mut c = socket.connect(at).await.unwrap();
        c.write_all(b"GET /v1/nft/collections/KNIGHT/items?limit=200 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut status = [0; 12];
        c.read_exact(&mut status).await.unwrap();
        (String::from_utf8_lossy(&status[9..]).into_owned(), c)
    };
    let (status, mut reader) = ask().await;
    let size = reader.read_to_end(&mut vec![]).await.unwrap();
    assert!(status == "200" && size > 300_000, "{status}, {size} bytes");

    let (mut held, mut refused) = (vec![], None);
    for i in 0..40 {
        match ask().await {
            (status, c) if status == "200" => held.push(c),
            (status, _) => {
                refused = Some((i, status));
                break;
            }
        }
    }
    let (i, status) = refused.expect("40 unread answers were all kept");
    assert!(status == "429" && i * size < 5 << 20, "{status} after {i} answers of {size} bytes");
    drop(held);
    let mut waited = 0;
    while ask().await.0 != "200" {
        waited += 1;
        assert!(waited < 100, "still refused after hanging up");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// A buyer reads everything they are about to pay for in one verified request.
#[tokio::test]
async fn several_nfts_are_read_and_bought_together() {
    let mut n = node();
    n.list("alice", &[1, 2, 3, 4], 10_000, 1_000, None);
    n.send(vec![pay("carol", CLAIM_FEE_ACCOUNT, 10, "hivedex:nft_claim:KNIGHT:2:10000")]);
    // One of the three is taken: the other two are still reserved.
    n.apply([1, 2, 3].map(|id| pay("bob", CLAIM_FEE_ACCOUNT, 10, &format!("hivedex:nft_claim:KNIGHT:{id}:10000"))).to_vec(), 2);
    let v = n.get(&format!("{ITEMS}?ids=3,1,2,77")).await;
    let buyers: Vec<_> = v["items"].as_array().unwrap().iter().map(|i| (i["id"].clone(), i["lock"]["buyer"].clone())).collect();
    assert_eq!(buyers, [(json!(1), json!("bob")), (json!(2), json!("carol")), (json!(3), json!("bob"))]);
    let payment = [1, 3].iter().flat_map(|id| [
        pay("bob", "alice", 9_400, &format!("hivedex:nft_fill:KNIGHT:{id}")),
        pay("bob", "maker", 500, &format!("hivedex:nft_royalty:KNIGHT:{id}")),
        pay("bob", CLAIM_FEE_ACCOUNT, 100, &format!("hivedex:nft_fee:KNIGHT:{id}")),
    ]).collect();
    n.apply(payment, 2);
    assert_eq!(n.ids("/v1/nft/accounts/bob").await, [1, 3]);
    let many = (1..=51).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    for ids in [many.as_str(), "1,x", "0", ""] {
        assert_eq!(n.raw(&format!("{ITEMS}?ids={ids}")).await.0, StatusCode::BAD_REQUEST, "{ids}");
    }
}

/// The site compares answers from several nodes as text before it signs (`verified-client.ts`), and honest
/// nodes are often a block apart.
#[tokio::test]
async fn nodes_a_block_apart_give_identical_answers() {
    let mut n = node();
    n.list("alice", &[1], 10_000, 1_000, None);
    n.send(vec![pay("bob", CLAIM_FEE_ACCOUNT, 10, "hivedex:nft_claim:KNIGHT:1:10000")]);
    let paths = [
        "/v1/nft/collections", "/v1/nft/collections/KNIGHT", "/v1/nft/collections/KNIGHT/types", ITEMS,
        "/v1/nft/collections/KNIGHT/items/1", "/v1/nft/collections/KNIGHT/items?ids=1,2", "/v1/nft/accounts/bob?role=buyer",
    ];
    let mut before = vec![];
    for path in paths {
        before.push(n.get(path).await);
    }
    n.send(vec![]);
    for (path, old) in paths.iter().zip(before) {
        assert_eq!(n.get(path).await, old, "{path}");
    }
}

#[tokio::test]
async fn bad_requests_get_a_clear_answer() {
    let n = node();
    for path in ["/v1/nft/collections/NOPE", "/v1/nft/collections/NOPE/types", "/v1/nft/collections/NOPE/items", "/v1/nft/collections/KNIGHT/items/999",
        "/v1/nft/collections/NOPE/search", "/v1/nft/collections/NOPE/traits"] {
        let (status, v) = n.raw(path).await;
        assert_eq!((status, &v["error"]["code"]), (StatusCode::NOT_FOUND, &json!("NOT_FOUND")), "{path}");
    }
    for path in ["items?cursor=x", "items?cursor=1:2", "items?listed=sale&cursor=5", "items?listed=maybe", "types?cursor=-1",
        "search?sort=best", "search?sort=stat:", "search?traits=%5B1%5D", "search?rarities=Common", "search?cursor=x", "search?min_price=-1"] {
        assert_eq!(n.raw(&format!("/v1/nft/collections/KNIGHT/{path}")).await.0, StatusCode::BAD_REQUEST, "{path}");
    }
    for path in ["alice?role=thief", "alice?cursor=5", "Not-Valid!"] {
        assert_eq!(n.raw(&format!("/v1/nft/accounts/{path}")).await.0, StatusCode::BAD_REQUEST, "{path}");
    }
}
