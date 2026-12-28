import {
  AccountBalances,
  ClaimRecord,
  NftCollection,
  NftItem,
  NftPageInfo,
  NftRankedItem,
  NftSearch,
  NftTraits,
  NftType,
  NodeStatus,
  OrderRecord,
  StakerSummary,
  TokenRecord,
} from './types.js';

const DEFAULT_REQUEST_TIMEOUT_MS = 8_000;
const MAX_CONSENSUS_LAG_BLOCKS = 20;

export interface ConsensusCheck {
  agreed: boolean;
  commonBlock?: number;
  checkedNodes: Array<{
    url: string;
    synced_block: number;
    state_root: string;
  }>;
  failedNodes?: string[];
  disagreementReason?: string;
}

export class HiveDexClient {
  private nodes: string[];
  private cursor = 0;
  private timeoutMs: number;

  constructor(nodes: string[], options?: { timeoutMs?: number }) {
    if (nodes.length === 0) {
      throw new Error('HiveDexClient requires at least one RPC URL');
    }
    const timeoutMs = options?.timeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;
    if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) {
      throw new Error('timeoutMs must be a positive number');
    }
    this.nodes = nodes.map((u) => u.replace(/\/+$/, ''));
    this.timeoutMs = timeoutMs;
  }

  getNodes(): string[] {
    return [...this.nodes];
  }

  private async getJson<T>(path: string, noStore = false): Promise<T> {
    let lastError: unknown;
    const n = this.nodes.length;
    for (let i = 0; i < n; i++) {
      const idx = (this.cursor + i) % n;
      const base = this.nodes[idx];
      try {
        const res = await fetch(`${base}${path}`, {
          headers: { Accept: 'application/json' },
          signal: AbortSignal.timeout(this.timeoutMs),
          ...(noStore ? { cache: 'no-store' as const } : {}),
        });
        const body = (await res.json()) as { ok?: boolean; error?: { code: string; message: string } } & T;
        if (!res.ok || body.ok === false) {
          const msg = body.error ? `${body.error.code}: ${body.error.message}` : `HTTP ${res.status}`;
          if (res.status >= 400 && res.status < 500) {
            throw new Error(msg);
          }
          lastError = new Error(msg);
          continue;
        }
        this.cursor = idx;
        return body;
      } catch (err) {
        if (err instanceof Error && (err.message.startsWith('NO_ROUTE:') || err.message.startsWith('NOT_FOUND:'))) {
          throw err;
        }
        lastError = err;
      }
    }
    throw lastError instanceof Error ? lastError : new Error('All HiveDEX RPC nodes failed');
  }

  async getStatus(): Promise<NodeStatus> {
    return this.getJson<NodeStatus>('/v1/status', true);
  }

  async getStateRootAt(block: number): Promise<{ block: number; state_root: string }> {
    return this.getJson<{ block: number; state_root: string }>(`/v1/state-root/${block}`, true);
  }

  async getTokens(): Promise<TokenRecord[]> {
    const res = await this.getJson<{ tokens: TokenRecord[] }>('/v1/tokens');
    return res.tokens;
  }

  async getStakers(
    symbol: string,
    params?: { limit?: number; offset?: number },
  ): Promise<StakerSummary[]> {
    const qs = new URLSearchParams();
    if (params?.limit) qs.set('limit', String(params.limit));
    if (params?.offset) qs.set('offset', String(params.offset));
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    const res = await this.getJson<{ stakers: StakerSummary[] }>(
      `/v1/stakers/${encodeURIComponent(symbol.toUpperCase())}${suffix}`,
    );
    return res.stakers;
  }

  async getBalances(account: string): Promise<AccountBalances> {
    return this.getJson<AccountBalances>(`/v1/balances/${encodeURIComponent(account)}`, true);
  }

  async getOrders(params?: {
    token?: string;
    seller?: string;
    status?: 'open' | 'filled' | 'cancelled' | 'expired' | 'all';
    limit?: number;
  }): Promise<{ orders: OrderRecord[]; active_claims: ClaimRecord[] }> {
    const qs = new URLSearchParams();
    if (params?.token) qs.set('token', params.token.toUpperCase());
    if (params?.seller) qs.set('seller', params.seller.trim().toLowerCase());
    if (params?.status) qs.set('status', params.status);
    if (params?.limit !== undefined) qs.set('limit', String(params.limit));
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return this.getJson<{ orders: OrderRecord[]; active_claims: ClaimRecord[] }>(`/v1/orders${suffix}`, true);
  }

  private async getNft<T>(path: string, params: Record<string, string | number | undefined> = {}): Promise<T> {
    const qs = new URLSearchParams();
    for (const [key, value] of Object.entries(params)) {
      if (value !== undefined) qs.set(key, String(value));
    }
    return this.getJson<T>(`/v1/nft/${path}${qs.size > 0 ? `?${qs.toString()}` : ''}`, true);
  }

  async getNftCollections(params?: { limit?: number; cursor?: string }): Promise<NftPageInfo & { collections: NftCollection[] }> {
    return this.getNft('collections', params);
  }

  async getNftCollection(symbol: string): Promise<NftCollection> {
    const res = await this.getNft<{ collection: NftCollection }>(`collections/${encodeURIComponent(symbol.toUpperCase())}`);
    return res.collection;
  }

  async getNftTypes(symbol: string, params?: { limit?: number; cursor?: string }): Promise<NftPageInfo & { types: NftType[] }> {
    return this.getNft(`collections/${encodeURIComponent(symbol.toUpperCase())}/types`, params);
  }

  /** NFTs of a collection by id, or cheapest first with `listed`. A filtered page can be short and still have a `next_cursor`. */
  async getNftItems(
    symbol: string,
    params?: { type?: number; rarity?: string; listed?: 'sale' | 'rent'; limit?: number; cursor?: string },
  ): Promise<NftPageInfo & { items: NftItem[] }> {
    return this.getNft(`collections/${encodeURIComponent(symbol.toUpperCase())}/items`, params);
  }

  /**
   * A marketplace page: filters, sorting and rarity ranks. For browsing only: read what is about to be bought again
   * with `getNftsById` from a trusted node.
   */
  async searchNfts(symbol: string, search: NftSearch = {}): Promise<NftPageInfo & { items: NftRankedItem[]; total: number }> {
    const { rarities, traits, ...rest } = search;
    return this.getNft(`collections/${encodeURIComponent(symbol.toUpperCase())}/search`, {
      ...rest,
      rarities: rarities?.length ? JSON.stringify(rarities) : undefined,
      traits: traits?.length ? JSON.stringify(traits) : undefined,
    });
  }

  /** What a collection can be filtered by, with counts. */
  async getNftTraits(symbol: string): Promise<NftTraits> {
    return this.getNft(`collections/${encodeURIComponent(symbol.toUpperCase())}/traits`);
  }

  /** Up to 50 NFTs by id; those that do not exist are left out. */
  async getNftsById(symbol: string, ids: number[]): Promise<NftItem[]> {
    const res = await this.getNft<{ items: NftItem[] }>(`collections/${encodeURIComponent(symbol.toUpperCase())}/items`, { ids: ids.join(',') });
    return res.items;
  }

  async getNftItem(symbol: string, id: number): Promise<NftItem> {
    const res = await this.getNft<{ item: NftItem }>(`collections/${encodeURIComponent(symbol.toUpperCase())}/items/${id}`);
    return res.item;
  }

  /** NFTs an account owns (default), rents, or has locked and still has to pay for. */
  async getAccountNfts(
    account: string,
    params?: { role?: 'owner' | 'buyer' | 'renter'; symbol?: string; limit?: number; cursor?: string },
  ): Promise<NftPageInfo & { items: NftItem[] }> {
    return this.getNft(`accounts/${encodeURIComponent(account.trim().toLowerCase())}`, {
      ...params,
      symbol: params?.symbol?.toUpperCase(),
    });
  }

  /**
   * Cross-check `state_root` across >= 2 configured RPC nodes at a common height
   * using `/v1/state-root/{block}`, ignoring lagging/future height outliers and
   * excluding any node whose root could not be verified at `commonBlock`.
   */
  async verifyConsensus(): Promise<ConsensusCheck> {
    const failedNodes: string[] = [];
    const results = await Promise.all(
      this.nodes.map(async (url) => {
        try {
          const res = await fetch(`${url}/v1/status`, {
            cache: 'no-store',
            signal: AbortSignal.timeout(this.timeoutMs),
          });
          if (!res.ok) {
            failedNodes.push(url);
            return null;
          }
          const s = (await res.json()) as NodeStatus;
          if (
            typeof s.synced_block !== 'number' ||
            !Number.isInteger(s.synced_block) ||
            s.synced_block <= 0 ||
            typeof s.state_root !== 'string' ||
            s.state_root.length === 0
          ) {
            failedNodes.push(url);
            return null;
          }
          return { url, synced_block: s.synced_block, state_root: s.state_root };
        } catch {
          failedNodes.push(url);
          return null;
        }
      }),
    );
    const checked = results.filter((x): x is NonNullable<typeof x> => x !== null);
    if (checked.length < 2) {
      return {
        agreed: false,
        checkedNodes: checked,
        ...(failedNodes.length > 0 ? { failedNodes } : {}),
        disagreementReason: 'Quorum requires at least 2 reachable RPC nodes',
      };
    }

    // Pick the largest cluster of nodes within MAX_CONSENSUS_LAG_BLOCKS of each other
    // (tie-breaking on highest commonBlock) so one stale or lying outlier cannot DoS quorum.
    const sorted = [...checked].sort((a, b) => a.synced_block - b.synced_block);
    let bestCluster: typeof checked = [];
    let bestCommonBlock = 0;
    for (let i = 0; i < sorted.length; i++) {
      const lo = sorted[i].synced_block;
      const cluster = sorted.filter(
        (c) => c.synced_block >= lo && c.synced_block - lo <= MAX_CONSENSUS_LAG_BLOCKS,
      );
      if (
        cluster.length > bestCluster.length ||
        (cluster.length === bestCluster.length && lo > bestCommonBlock)
      ) {
        bestCluster = cluster;
        bestCommonBlock = lo;
      }
    }
    if (bestCluster.length < 2) {
      return {
        agreed: false,
        checkedNodes: [],
        failedNodes: [...failedNodes, ...checked.map((c) => c.url)],
        disagreementReason: `Reachable RPC nodes differ by more than ${MAX_CONSENSUS_LAG_BLOCKS} blocks`,
      };
    }

    const clusterUrls = new Set(bestCluster.map((c) => c.url));
    for (const c of checked) {
      if (!clusterUrls.has(c.url)) {
        failedNodes.push(c.url);
      }
    }

    const commonBlock = bestCommonBlock;
    const verifiedNodes: Array<{ url: string; synced_block: number; state_root: string }> = [];
    const rootLookups = await Promise.all(
      bestCluster.map(async (c) => {
        if (c.synced_block === commonBlock) {
          return { node: c, root: c.state_root };
        }
        try {
          const res = await fetch(`${c.url}/v1/state-root/${commonBlock}`, {
            cache: 'no-store',
            signal: AbortSignal.timeout(this.timeoutMs),
          });
          if (!res.ok) return { node: c, root: null };
          const body = (await res.json()) as { state_root?: string };
          const root = typeof body.state_root === 'string' && body.state_root.length > 0 ? body.state_root : null;
          return { node: c, root };
        } catch {
          return { node: c, root: null };
        }
      }),
    );

    for (const { node, root } of rootLookups) {
      if (root === null) {
        failedNodes.push(node.url);
      } else {
        verifiedNodes.push({
          url: node.url,
          synced_block: node.synced_block,
          state_root: root,
        });
      }
    }

    if (verifiedNodes.length < 2) {
      return {
        agreed: false,
        commonBlock,
        checkedNodes: verifiedNodes,
        ...(failedNodes.length > 0 ? { failedNodes } : {}),
        disagreementReason: `Unable to fetch common state_root at block ${commonBlock} from >= 2 nodes`,
      };
    }

    const distinct = new Set(verifiedNodes.map((n) => n.state_root));
    if (distinct.size > 1) {
      return {
        agreed: false,
        commonBlock,
        checkedNodes: verifiedNodes,
        ...(failedNodes.length > 0 ? { failedNodes } : {}),
        disagreementReason: `State root divergence at block ${commonBlock}`,
      };
    }

    // Point cursor at a verified agreeing node so subsequent reads prefer it.
    const verifiedIdx = this.nodes.indexOf(verifiedNodes[0].url);
    if (verifiedIdx >= 0) {
      this.cursor = verifiedIdx;
    }

    return {
      agreed: true,
      commonBlock,
      checkedNodes: verifiedNodes,
      ...(failedNodes.length > 0 ? { failedNodes } : {}),
    };
  }
}
