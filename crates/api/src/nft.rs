//! `/v1/nft/*`: collections, types, items and accounts (SPEC.md section 5.11).

use hivedex_engine::{NftFilter, NftOffer, NftPage, NftRole};

use super::*;

/// Finding a floor price can read many listings, so collection pages are shorter.
const MAX_COLLECTIONS_PER_PAGE: usize = 50;
const MAX_NFTS_PER_PAGE: usize = 200;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/nft/collections", get(list_collections))
        .route("/v1/nft/collections/{symbol}", get(get_collection))
        .route("/v1/nft/collections/{symbol}/types", get(list_types))
        .route("/v1/nft/collections/{symbol}/items", get(list_items))
        .route("/v1/nft/collections/{symbol}/items/{id}", get(get_item))
        .route("/v1/nft/accounts/{account}", get(list_account))
}

fn bad(code: &str, message: &str) -> Response {
    api_err(StatusCode::BAD_REQUEST, code, message)
}

fn bad_cursor() -> Response {
    bad("INVALID_CURSOR", "cursor must be a next_cursor from the same query")
}

/// `{ok, synced_block, <name>: [...], next_cursor}`; `next_cursor` is `null` on the last page.
fn page<T: Serialize, C>(name: &str, p: NftPage<T, C>, cursor: impl FnOnce(C) -> String) -> Response {
    let mut body = json!({ "ok": true, "synced_block": p.synced_block, "next_cursor": p.next.map(cursor) });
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
    limit: Option<usize>,
    cursor: Option<String>,
}

async fn list_items(State(st): State<AppState>, Path(symbol): Path<String>, Query(q): Query<ItemsQuery>) -> Response {
    let symbol = symbol.to_ascii_uppercase();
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

async fn get_item(State(st): State<AppState>, Path((symbol, id)): Path<(String, u64)>) -> Response {
    let symbol = symbol.to_ascii_uppercase();
    match run_engine("nft_item", &st, move |e| e.get_nft(&symbol, id)).await {
        Ok(Some((synced_block, item))) => {
            Json(json!({ "ok": true, "synced_block": synced_block, "item": item })).into_response()
        }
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
