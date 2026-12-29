//! Load measurement, not a pass/fail rule: 1,000,000 NFTs in one full collection, or spread over
//! `NFT_LOAD_COLLECTIONS` of them.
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
fn a_million_nfts() {
    let collections: u64 = std::env::var("NFT_LOAD_COLLECTIONS").map_or(1, |n| n.parse().unwrap());
    let size = 1_000_000 / collections;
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
    // Twelve traits, a level and text up to the limit. The quotes are escaped inside an op and count twice there.
    let props = |id: u64| {
        let traits: String = (0..12).map(|t| format!(r#""trait_{t}":"value {}","#, id * (t + 7) % (4 + t))).collect();
        let stats = format!(r#"{{{traits}"level":{},"note":"#, id % 100);
        let left = MAX_NFT_PROPS_BYTES - stats.len() - stats.matches('"').count() - 5;
        format!(r#"{stats}"{}"}}"#, "x".repeat(left))
    };
    let mut mint_ms = vec![];
    for c in 0..collections {
        let sym = format!("LOAD{c}");
        apply(vec![HiveOperation::Transfer(L1TransferOp {
            from: "maker".into(), to: CLAIM_FEE_ACCOUNT.into(), amount_raw: 5_000_000, asset: L1Asset::Hive,
            memo: format!("hivedex:reserve:{sym}"),
        })]);
        apply(vec![op(json!({"op": "nft.create_collection", "symbol": sym, "capacity": size, "royalty_bps": 500,
            "mutable_props": true, "metadata": {"name": "Load"}}))]);
        apply((0..500).map(|_| op(json!({"op": "nft.add_types", "symbol": sym,
            "types": vec![json!({"name": "Load test item", "image": img, "rarity": "Common"}); 20]}))).collect());
        // The first 100,000 NFTs measure full mint blocks: 10 ops x 100 mints, without props to fit 8 KB.
        // The others are minted with full props, 14 per op.
        let mut next = 1;
        while next <= size {
            let bare = c == 0 && next <= 100_000;
            let per_op = if bare { 100 } else { 14 };
            let ids: Vec<u64> = (next..=size).take(if bare { 1_000 } else { 5_000 }).collect();
            next += ids.len() as u64;
            let ops: Vec<_> = ids.chunks(per_op).map(|ids| op(json!({"op": "nft.mint", "symbol": sym,
                "items": ids.iter().map(|id| json!({"to": format!("player{:010}", id / 100), "type": 1 + id % 10_000,
                    "props": if bare { String::new() } else { props(*id) }})).collect::<Vec<_>>()}))).collect();
            let n = ops.len() as u64;
            let (t, s) = apply(ops);
            assert_eq!(s.ops_applied, n);
            if bare { mint_ms.push(t.as_millis()) }
        }
    }
    let (mut plain, mut checks) = (vec![], vec![]);
    // Checkpoints after building, after no change, and after 20,000 and 100,000 random NFTs were edited.
    for edits in [0u64, 0, 20_000, 100_000] {
        for c in 0..collections {
            let ids: std::collections::BTreeSet<u64> = (0..edits / collections).map(|k| {
                let h = blake3::hash(format!("{edits}-{c}-{k}-{}", checks.len()).as_bytes());
                1 + u64::from_be_bytes(h.as_bytes()[..8].try_into().unwrap()) % size
            }).collect();
            for ids in ids.into_iter().collect::<Vec<_>>().chunks(1_400) {
                apply(ids.chunks(14).map(|ids| op(json!({"op": "nft.set_props", "symbol": format!("LOAD{c}"),
                    "items": ids.iter().map(|id| json!({"id": id, "props": props(*id)})).collect::<Vec<_>>()}))).collect());
            }
        }
        loop {
            let (t, s) = apply(vec![]);
            if s.checkpoint_root.is_some() { checks.push(t.as_millis()); break } else { plain.push(t.as_micros()) }
        }
    }

    // The worst pack: 10 items from the longest table. 20 ops x 10 packs in one block.
    let packs = 2_000u64;
    apply(vec![HiveOperation::Transfer(L1TransferOp {
        from: "maker".into(), to: CLAIM_FEE_ACCOUNT.into(), amount_raw: 500_000, asset: L1Asset::Hive,
        memo: "hivedex:reserve:PACKS".into(),
    })]);
    apply(vec![op(json!({"op": "nft.create_collection", "symbol": "PACKS", "capacity": 100_000, "royalty_bps": 0,
        "mutable_props": false, "metadata": {"name": "Packs"}}))]);
    let pack = MAX_NFT_PACK_TABLE as u64 + 1;
    apply((0..pack.div_ceil(20)).map(|_| op(json!({"op": "nft.add_types", "symbol": "PACKS",
        "types": vec![json!({"name": "Load test item", "image": img}); 20]}))).collect());
    let table: Vec<_> = (1..pack).map(|t| (t, 1_000)).collect();
    let (_, s) = apply(vec![op(json!({"op": "nft.set_pack", "symbol": "PACKS", "type": pack, "items": 10, "table": table}))]);
    assert_eq!(s.ops_applied, 1);
    let (_, s) = apply((0..packs / 100).map(|_| op(json!({"op": "nft.mint", "symbol": "PACKS",
        "items": vec![json!({"to": "maker", "type": pack}); 100]}))).collect());
    assert_eq!(s.ops_applied, packs / 100);
    let mut open_ms: Vec<_> = (0..packs / 200).map(|k| {
        let (t, s) = apply((0..20).map(|i| op(json!({"op": "nft.open", "symbol": "PACKS",
            "ids": (1..=10).map(|j| k * 200 + i * 10 + j).collect::<Vec<_>>()}))).collect());
        assert_eq!(s.ops_applied, 20);
        t.as_millis()
    }).collect();
    open_ms.sort();
    println!("block opening 200 packs (2,000 items): median {} ms, slowest {} ms", open_ms[open_ms.len() / 2], open_ms[open_ms.len() - 1]);

    // Pages a site would ask for, including the worst: a filter that matches nothing.
    let rare = NftFilter { rarity: Some("Mythic".into()), ..Default::default() };
    let page = |name: &str, f: &dyn Fn() -> usize| {
        let t = Instant::now();
        let n = f();
        println!("page of {n} {name}: {} us", t.elapsed().as_micros());
    };
    page("items", &|| e.list_nfts("LOAD0", &NftFilter::default(), (0, 50_000), 200).unwrap().unwrap().items.len());
    page("items, nothing matches", &|| e.list_nfts("LOAD0", &rare, (0, 0), 200).unwrap().unwrap().items.len());
    page("items of one account", &|| e.list_account_nfts("player0000000500", NftRole::Owner, None, None, 200).unwrap().items.len());

    // A marketplace visit. The first search reads the whole collection; the next ones use it from memory.
    let kb = status_kb("VmRSS:");
    let traits = vec![NftTraitFilter { name: "trait_3".into(), any: vec!["value 2".into()], min: None, max: None }];
    let search = |q: NftSearch| e.search_nfts("LOAD0", &q, 0, 50).unwrap().unwrap().items.len();
    page("search results, first visit", &|| search(NftSearch::default()));
    println!("memory for searching {} MB", status_kb("VmRSS:").saturating_sub(kb) >> 10);
    page("search results, rarest", &|| search(NftSearch { sort: NftSort::Rarest, ..Default::default() }));
    page("search results, one trait by level", &|| search(NftSearch {
        traits: traits.clone(), sort: NftSort::Stat { name: "level".into(), desc: true }, ..Default::default()
    }));
    page("traits", &|| e.nft_traits("LOAD0").unwrap().unwrap().traits.len());

    mint_ms.sort();
    plain.sort();
    println!("1,000,000 NFTs in {collections} collection(s), {} types", collections * 10_000);
    println!("checkpoint block: unchanged {} ms, 20,000 edits {} ms, 100,000 edits {} ms", checks[1], checks[2], checks[3]);
    println!("empty block median {} us", plain[plain.len() / 2]);
    println!("block with 1,000 mints: median {} ms, slowest {} ms", mint_ms[mint_ms.len() / 2], mint_ms[mint_ms.len() - 1]);
    println!("database {} MB; memory now {} MB, peak {} MB", std::fs::metadata(&path).unwrap().len() >> 20,
        status_kb("VmRSS") >> 10, status_kb("VmHWM") >> 10);
}
