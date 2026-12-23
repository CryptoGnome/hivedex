//! Load measurement, not a pass/fail rule: ten full 100,000-NFT collections.
//! `cargo test --release -p hivedex-engine --test nft_load -- --ignored --nocapture`
//! Set `NFT_LOAD_DIR` to keep the database on disk rather than in a RAM-backed /tmp.

use hivedex_engine::*;
use hivedex_protocol::*;
use serde_json::{json, Value};
use std::time::Instant;

fn op(body: Value) -> HiveOperation {
    HiveOperation::CustomJson(CustomJsonOp {
        id: PROTOCOL_ID.into(),
        required_auths: vec!["maker".into()],
        required_posting_auths: vec![],
        json: body.to_string(),
    })
}

fn status_kb(key: &str) -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()).unwrap_or(0)
}

#[test]
#[ignore = "takes about a minute; run by hand"]
fn ten_full_collections() {
    let dir = match std::env::var("NFT_LOAD_DIR") {
        Ok(d) => tempfile::tempdir_in(d).unwrap(),
        Err(_) => tempfile::tempdir().unwrap(),
    };
    let path = dir.path().join("n.redb");
    let e = Engine::open(&path, NFT_ACTIVATION_BLOCK).unwrap();
    let mut b = NFT_ACTIVATION_BLOCK;
    let mut apply = |ops: Vec<HiveOperation>| {
        let transactions = ops.into_iter().enumerate()
            .map(|(i, o)| HiveTransaction { tx_id: format!("t{b}-{i}"), operations: vec![o] }).collect();
        let t = Instant::now();
        let s = e.apply_block(&HiveBlock {
            block_num: b, block_id: format!("{b:040x}"), previous: format!("{:040x}", b - 1),
            timestamp: "2026-12-15T06:00:00".into(), witness: "w1".into(), transactions,
        }).unwrap();
        b += 1;
        (t.elapsed(), s)
    };

    let img = format!("ipfs://bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy/{}", "a".repeat(60));
    let props = "x".repeat(MAX_NFT_PROPS_BYTES);
    let mut mint_ms = vec![];
    for c in 0..10 {
        let sym = format!("LOAD{c}");
        apply(vec![HiveOperation::Transfer(L1TransferOp {
            from: "maker".into(), to: TOKEN_CREATE_FEE_ACCOUNT.into(), amount_raw: 500_000, asset: L1Asset::Hive,
            memo: format!("hivedex:reserve:{sym}"),
        })]);
        apply(vec![op(json!({"op": "nft.create_collection", "symbol": sym, "capacity": 100_000, "royalty_bps": 500,
            "mutable_props": true, "metadata": {"name": "Load"}}))]);
        apply((0..500).map(|_| op(json!({"op": "nft.add_types", "symbol": sym,
            "types": vec![json!({"name": "Load test item", "image": img, "rarity": "Common"}); 20]}))).collect());
        // 100 blocks of 10 ops x 100 mints. Long props are set afterwards: 100 of them exceed one op's 8 KB.
        for k in 0..100u64 {
            let (t, s) = apply((0..10).map(|i| op(json!({"op": "nft.mint", "symbol": sym,
                "items": vec![json!({"to": format!("player{:010}", k * 10 + i), "type": 1}); 100]}))).collect());
            assert_eq!(s.ops_applied, 10);
            mint_ms.push(t.as_millis());
        }
        for k in 0..80u64 {
            let (_, s) = apply((0..25).map(|i| op(json!({"op": "nft.set_props", "symbol": sym,
                "items": (1..=50).map(|j| json!({"id": (k * 25 + i) * 50 + j, "props": props})).collect::<Vec<_>>()}))).collect());
            assert_eq!(s.ops_applied, 25);
        }
    }
    let (mut plain, mut checks) = (vec![], vec![]);
    while checks.len() < 3 {
        let (t, s) = apply(vec![]);
        if s.checkpoint_root.is_some() { checks.push(t.as_millis()) } else { plain.push(t.as_micros()) }
    }
    mint_ms.sort();
    plain.sort();
    println!("1,000,000 NFTs with full props, 100,000 types");
    println!("checkpoint block: {checks:?} ms; empty block median {} us", plain[plain.len() / 2]);
    println!("block with 1,000 mints: median {} ms, slowest {} ms", mint_ms[mint_ms.len() / 2], mint_ms[mint_ms.len() - 1]);
    println!("database {} MB; memory now {} MB, peak {} MB", std::fs::metadata(&path).unwrap().len() >> 20,
        status_kb("VmRSS") >> 10, status_kb("VmHWM") >> 10);
}
