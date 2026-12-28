//! `/v1/nft/*`: collections, types, items and accounts (SPEC.md section 5.11).

use std::collections::BTreeSet;

use hivedex_engine::{NftFilter, NftOffer, NftPage, NftRole, NftSearch, NftSort};
use hivedex_protocol::MAX_NFTS_PER_OP;

use super::*;

/// Finding a floor price can read many listings, so collection pages are shorter.
const MAX_COLLECTIONS_PER_PAGE: usize = 50;
const MAX_NFTS_PER_PAGE: usize = 200;
const MAX_TRAIT_FILTERS: usize = 20;
const MAX_RARITY_FILTERS: usize = 50;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/nft/collections", get(list_collections))
        .route("/v1/nft/collections/{symbol}", get(get_collection))
        .route("/v1/nft/collections/{symbol}/types", get(list_types))
        .route("/v1/nft/collections/{symbol}/items", get(list_items))
        .route("/v1/nft/collections/{symbol}/items/{id}", get(get_item))
        .route("/v1/nft/collections/{symbol}/search", get(search))
        .route("/v1/nft/collections/{symbol}/traits", get(traits))
        .route("/v1/nft/accounts/{account}", get(list_account))
}

fn bad(code: &str, message: &str) -> Response {
    api_err(StatusCode::BAD_REQUEST, code, message)
}

fn bad_cursor() -> Response {
    bad("INVALID_CURSOR", "cursor must be a next_cursor from the same query")
}

/// `{ok, <name>: [...], next_cursor}`; `next_cursor` is `null` on the last page.
fn page<T: Serialize, C>(name: &str, p: NftPage<T, C>, cursor: impl FnOnce(C) -> String) -> Response {
    let mut body = json!({ "ok": true, "next_cursor": p.next.map(cursor) });
    body[name] = json!(p.items);
    Json(body).into_response()
}

#[derive(Deserialize)]
struct CursorQuery {
    limit: Option<usize>,
    cursor: Option<String>,
}

async fn list_collections(State(st): State<AppState>, Query(q): Query<CursorQuery>) -> Response {
    let limit = q.limit.unwrap_or(MAX_COLLECTIONS_PER_PAGE).clamp(1, MAX_COLLECTIONS_PER_PAGE);
    match run_engine("nft_collections", &st, move |e| e.list_nft_collections(q.cursor.as_deref(), limit)).await {
        Ok(p) => page("collections", p, |symbol| symbol),
        Err(resp) => resp,
    }
}

async fn get_collection(State(st): State<AppState>, Path(symbol): Path<String>) -> Response {
    let symbol = symbol.to_ascii_uppercase();
    match run_engine("nft_collection", &st, move |e| e.get_nft_collection(&symbol)).await {
        Ok(Some(c)) => Json(json!({ "ok": true, "collection": c })).into_response(),
        Ok(None) => api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "collection not found"),
        Err(resp) => resp,
    }
}

async fn list_types(State(st): State<AppState>, Path(symbol): Path<String>, Query(q): Query<CursorQuery>) -> Response {
    let symbol = symbol.to_ascii_uppercase();
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_NFTS_PER_PAGE);
    let Ok(after) = q.cursor.map_or(Ok(0), |c| c.parse::<u64>()) else {
        return bad_cursor();
    };
    match run_engine("nft_types", &st, move |e| e.list_nft_types(&symbol, after, limit)).await {
        Ok(Some(p)) => page("types", p, |id| id.to_string()),
        Ok(None) => api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "collection not found"),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct ItemsQuery {
    #[serde(rename = "type")]
    type_id: Option<u64>,
    rarity: Option<String>,
    listed: Option<NftOffer>,
    ids: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

async fn list_items(State(st): State<AppState>, Path(symbol): Path<String>, Query(q): Query<ItemsQuery>) -> Response {
    let symbol = symbol.to_ascii_uppercase();
    if let Some(ids) = q.ids {
        let ids: Option<BTreeSet<u64>> = ids.split(',').map(|id| id.parse().ok().filter(|id| *id > 0)).collect();
        let Some(ids) = ids.filter(|ids| ids.len() <= MAX_NFTS_PER_OP) else {
            return bad("INVALID_IDS", "ids must be up to 50 NFT numbers separated by commas");
        };
        return match run_engine("nft_items", &st, move |e| e.get_nfts(&symbol, &ids)).await {
            Ok(Some(items)) => page("items", NftPage::<_, ()> { items, next: None }, |()| String::new()),
            Ok(None) => api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "collection not found"),
            Err(resp) => resp,
        };
    }
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_NFTS_PER_PAGE);
    // `<id>`, or `<price>:<id>` when sorted by price.
    let by_price = q.listed.is_some();
    let after = match q.cursor.as_deref() {
        None => Some((0, 0)),
        Some(c) if by_price => c.split_once(':').and_then(|(price, id)| Some((price.parse().ok()?, id.parse().ok()?))),
        Some(c) => c.parse().ok().map(|id| (0, id)),
    };
    let Some(after) = after else {
        return bad_cursor();
    };
    let filter = NftFilter { type_id: q.type_id, rarity: q.rarity, listed: q.listed };
    match run_engine("nft_items", &st, move |e| e.list_nfts(&symbol, &filter, after, limit)).await {
        Ok(Some(p)) => page("items", p, |(price, id)| if by_price { format!("{price}:{id}") } else { id.to_string() }),
        Ok(None) => api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "collection not found"),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct SearchQuery {
    listed: Option<NftOffer>,
    #[serde(rename = "type")]
    type_id: Option<u64>,
    /// JSON list of texts.
    rarities: Option<String>,
    q: Option<String>,
    min_price: Option<u64>,
    max_price: Option<u64>,
    /// JSON list of `{name, any?, min?, max?}`.
    traits: Option<String>,
    sort: Option<String>,
    limit: Option<usize>,
    cursor: Option<usize>,
}

async fn search(State(st): State<AppState>, Path(symbol): Path<String>, Query(q): Query<SearchQuery>) -> Response {
    let symbol = symbol.to_ascii_uppercase();
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_NFTS_PER_PAGE);
    let Some(sort) = q.sort.as_deref().map_or(Some(NftSort::default()), NftSort::parse) else {
        return bad("INVALID_SORT", "sort must be price, price_desc, rarest, recent, newest, id, stat:<name> or stat_desc:<name>");
    };
    let rarities: Vec<String> = match q.rarities.as_deref().map_or(Ok(vec![]), serde_json::from_str) {
        Ok(rarities) => rarities,
        Err(_) => return bad("INVALID_FILTER", "rarities must be a JSON list of texts"),
    };
    if rarities.len() > MAX_RARITY_FILTERS {
        return bad("INVALID_FILTER", "at most 50 rarities");
    }
    let traits: Vec<_> = match q.traits.as_deref().map_or(Ok(vec![]), serde_json::from_str) {
        Ok(traits) => traits,
        Err(_) => return bad("INVALID_FILTER", "traits must be a JSON list of {name, any, min, max}"),
    };
    if traits.len() > MAX_TRAIT_FILTERS {
        return bad("INVALID_FILTER", "at most 20 trait filters");
    }
    let query = NftSearch {
        listed: q.listed, type_id: q.type_id, rarities, text: q.q.filter(|t| !t.trim().is_empty()),
        min_price: q.min_price, max_price: q.max_price, traits, sort,
    };
    // Reading a large collection takes a while; waiting for it must not use up the permits of quick queries.
    let scan = match scan_permit(&st.nft_permits).await {
        Ok(scan) => scan,
        Err(resp) => return resp,
    };
    match run_engine("nft_search", &st, move |e| {
        let _scan = scan;
        e.search_nfts(&symbol, &query, q.cursor.unwrap_or(0), limit)
    })
    .await
    {
        Ok(Some(p)) => {
            let next = p.next.map(|n| n.to_string());
            Json(json!({ "ok": true, "items": p.items, "total": p.total, "next_cursor": next })).into_response()
        }
        Ok(None) => api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "collection not found"),
        Err(resp) => resp,
    }
}

async fn traits(State(st): State<AppState>, Path(symbol): Path<String>) -> Response {
    let symbol = symbol.to_ascii_uppercase();
    match cached_scan_value("nft_traits", &st, &st.nft_permits, format!("nft_traits:{symbol}"), "collection not found", move |e| {
        Ok(e.nft_traits(&symbol)?.map(|t| {
            let mut body = json!(t);
            body["ok"] = json!(true);
            body
        }))
    })
    .await
    {
        Ok(v) => Json(&*v).into_response(),
        Err(resp) => resp,
    }
}

async fn get_item(State(st): State<AppState>, Path((symbol, id)): Path<(String, u64)>) -> Response {
    let symbol = symbol.to_ascii_uppercase();
    match run_engine("nft_item", &st, move |e| e.get_nft(&symbol, id)).await {
        Ok(Some(item)) => Json(json!({ "ok": true, "item": item })).into_response(),
        Ok(None) => api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "NFT not found"),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct AccountQuery {
    role: Option<NftRole>,
    symbol: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

async fn list_account(State(st): State<AppState>, Path(account): Path<String>, Query(q): Query<AccountQuery>) -> Response {
    let account = account.trim().to_ascii_lowercase();
    if AccountName::parse(&account).is_err() {
        return bad("INVALID_ACCOUNT", "not a Hive account name");
    }
    let role = q.role.unwrap_or(NftRole::Owner);
    let symbol = q.symbol.map(|s| s.to_ascii_uppercase());
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_NFTS_PER_PAGE);
    let after = match q.cursor.as_deref().map(|c| c.split_once(':').and_then(|(s, id)| Some((s.to_string(), id.parse().ok()?)))) {
        Some(None) => return bad_cursor(),
        Some(after) => after,
        None => None,
    };
    match run_engine("nft_account", &st, move |e| {
        let after = after.as_ref().map(|(s, id): &(String, u64)| (s.as_str(), *id));
        e.list_account_nfts(&account, role, symbol.as_deref(), after, limit)
    })
    .await
    {
        Ok(p) => page("items", p, |(symbol, id)| format!("{symbol}:{id}")),
        Err(resp) => resp,
    }
}
