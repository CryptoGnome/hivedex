//! `/v1/nft/*`: questions about the optional NFT ledger. The routes exist only while it runs.

use super::*;
use hivedex_nft::{ChainError, MarketSort, NftChain};

const MAX_PAGE: usize = 100;
/// Sorting the market looks at every listing, so a page can't be asked for from arbitrarily deep.
const MAX_OFFSET: usize = 10_000;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/nft/status", get(nft_status))
        .route("/v1/nft/state-root/{block}", get(state_root))
        .route("/v1/nft/snapshot", get(snapshot))
        .route("/v1/nft/collections", get(collections))
        .route("/v1/nft/collections/{code}", get(collection))
        .route("/v1/nft/collections/{code}/nfts", get(nfts))
        .route("/v1/nft/nfts/{code}/{id}", get(nft))
        .route("/v1/nft/accounts/{account}/nfts", get(owned))
        .route("/v1/nft/market", get(market))
        .route("/v1/nft/activity", get(activity))
}

type Reply = Result<Response, Response>;

/// Runs a question on the blocking pool, within the same limit as every other query.
async fn ask<T, F>(st: &AppState, f: F) -> Result<T, Response>
where
    T: Send + 'static,
    F: FnOnce(&NftChain) -> Result<T, ChainError> + Send + 'static,
{
    let Some(chain) = st.nft.clone() else {
        return Err(api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "this node doesn't keep the NFT ledger"));
    };
    let Ok(permit) = Arc::clone(&st.engine_permits).acquire_owned().await else {
        return Err(internal_err("nft", "query semaphore closed"));
    };
    let answer = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        f(&chain)
    });
    match answer.await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(internal_err("nft", e)),
        Err(e) => Err(internal_err("nft", e)),
    }
}

fn found(name: &str, value: Option<impl Serialize>) -> Reply {
    match value {
        Some(v) => Ok(Json(json!({"ok": true, name: v})).into_response()),
        None => Err(api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "not found")),
    }
}

#[derive(Deserialize)]
struct Page {
    after: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    before: Option<u64>,
    tx: Option<String>,
    account: Option<String>,
    code: Option<String>,
    /// `CODE/NUMBER`
    nft: Option<String>,
    /// `new`, `low` or `high`
    sort: Option<String>,
    currency: Option<String>,
}

impl Page {
    fn limit(&self) -> usize {
        self.limit.unwrap_or(50).clamp(1, MAX_PAGE)
    }
}

async fn nft_status(State(st): State<AppState>) -> Reply {
    let lib = st.chain_lib.load(Ordering::Relaxed);
    let body = ask(&st, move |c| {
        let cfg = c.config();
        let synced = c.synced_block()?;
        let root = synced.map(|b| c.state_root(b)).transpose()?.flatten();
        let fees = cfg.fee_rule(lib);
        Ok(json!({
            "ok": true, "chain": cfg.id, "start_block": cfg.start_block, "synced_block": synced, "chain_lib": lib,
            "blocks_behind": lib.saturating_sub(synced.unwrap_or(cfg.start_block - 1)), "state_root": root,
            "fee_account": fees.account, "fee_partner": fees.partner, "create_fee_raw": fees.create_fee_raw,
            "sale_fee_bps": cfg.sale_fee_bps, "hold_fee_bps": cfg.hold_fee_bps,
            "token_hold_fee_raw": cfg.token_hold_fee_raw,
            "tokens": cfg.tokens.iter().map(|(symbol, decimals)| json!({"symbol": symbol, "decimals": decimals})).collect::<Vec<_>>(),
        }))
    })
    .await?;
    Ok(Json(body).into_response())
}

async fn state_root(State(st): State<AppState>, Path(block): Path<u64>) -> Reply {
    found("state_root", ask(&st, move |c| c.state_root(block)).await?)
}

/// Reads the whole NFT ledger, so only the internal listener answers. `state-root` proves the same
/// thing to everyone else.
async fn snapshot(State(st): State<AppState>) -> Reply {
    if !st.internal {
        return Err(api_err(StatusCode::NOT_FOUND, "NOT_FOUND", "only on the internal listener"));
    }
    found("fingerprint", Some(ask(&st, |c| c.snapshot_fingerprint()).await?))
}

async fn collections(State(st): State<AppState>, Query(p): Query<Page>) -> Reply {
    let limit = p.limit();
    found("collections", Some(ask(&st, move |c| c.collections(p.after.as_deref().unwrap_or(""), limit)).await?))
}

async fn collection(State(st): State<AppState>, Path(code): Path<String>) -> Reply {
    found("collection", ask(&st, move |c| c.collection(&code)).await?)
}

async fn nfts(State(st): State<AppState>, Path(code): Path<String>, Query(p): Query<Page>) -> Reply {
    let after = p.after.as_deref().and_then(|a| a.parse().ok()).unwrap_or(0);
    found("nfts", Some(ask(&st, move |c| c.nfts(&code, after, p.limit())).await?))
}

async fn nft(State(st): State<AppState>, Path((code, id)): Path<(String, u64)>) -> Reply {
    found("nft", ask(&st, move |c| c.nft(&code, id)).await?)
}

async fn owned(State(st): State<AppState>, Path(account): Path<String>, Query(p): Query<Page>) -> Reply {
    let limit = p.limit();
    let nfts = ask(&st, move |c| c.owned_by(&account, p.after.as_deref().unwrap_or(""), limit)).await?;
    found("nfts", Some(nfts))
}

async fn market(State(st): State<AppState>, Query(p): Query<Page>) -> Reply {
    let sort = match p.sort.as_deref() {
        Some("low") => MarketSort::Cheapest,
        Some("high") => MarketSort::Dearest,
        _ => MarketSort::Newest,
    };
    let offset = p.offset.unwrap_or(0).min(MAX_OFFSET);
    let (nfts, total) =
        ask(&st, move |c| c.market(p.code.as_deref(), p.currency.as_deref(), sort, offset, p.limit())).await?;
    Ok(Json(json!({"ok": true, "nfts": nfts, "total": total})).into_response())
}

async fn activity(State(st): State<AppState>, Query(p): Query<Page>) -> Reply {
    let find = match (&p.tx, &p.nft, &p.account, &p.code) {
        (Some(tx), ..) => format!("tx/{tx}"),
        (_, Some(nft), ..) => format!("nft/{nft}"),
        (_, _, Some(account), _) => format!("account/{account}"),
        (_, _, _, Some(code)) => format!("code/{code}"),
        _ => String::new(),
    };
    found("activity", Some(ask(&st, move |c| c.activity(&find, p.before, p.limit())).await?))
}
