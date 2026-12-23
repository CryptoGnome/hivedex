//! NFT endpoints, written before the code: what a site, wallet or game would see over HTTP.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use hivedex_api::{build_router, AppState};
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
        n.send(vec![pay("maker", TOKEN_CREATE_FEE_ACCOUNT, 50_000, &format!("hivedex:reserve:{symbol}"))]);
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

/// The site compares answers from several nodes as text before it signs (`verified-client.ts`), and honest
/// nodes are often a block apart.
#[tokio::test]
async fn nodes_a_block_apart_give_identical_answers() {
    let mut n = node();
    n.list("alice", &[1], 10_000, 1_000, None);
    n.send(vec![pay("bob", CLAIM_FEE_ACCOUNT, 10, "hivedex:nft_claim:KNIGHT:1:10000")]);
    let paths = [
        "/v1/nft/collections", "/v1/nft/collections/KNIGHT", "/v1/nft/collections/KNIGHT/types", ITEMS,
        "/v1/nft/collections/KNIGHT/items/1", "/v1/nft/accounts/bob?role=buyer",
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
    for path in ["/v1/nft/collections/NOPE", "/v1/nft/collections/NOPE/types", "/v1/nft/collections/NOPE/items", "/v1/nft/collections/KNIGHT/items/999"] {
        let (status, v) = n.raw(path).await;
        assert_eq!((status, &v["error"]["code"]), (StatusCode::NOT_FOUND, &json!("NOT_FOUND")), "{path}");
    }
    for path in ["items?cursor=x", "items?cursor=1:2", "items?listed=sale&cursor=5", "items?listed=maybe", "types?cursor=-1"] {
        assert_eq!(n.raw(&format!("/v1/nft/collections/KNIGHT/{path}")).await.0, StatusCode::BAD_REQUEST, "{path}");
    }
    for path in ["alice?role=thief", "alice?cursor=5", "Not-Valid!"] {
        assert_eq!(n.raw(&format!("/v1/nft/accounts/{path}")).await.0, StatusCode::BAD_REQUEST, "{path}");
    }
}
