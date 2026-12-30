export const HIVEDEX_PROTOCOL_ID = 'hivedex';
/** Destination of the token-creation / symbol-reservation fee (`hivedex:reserve:<SYMBOL>`). */
export const HIVEDEX_TOKEN_CREATE_FEE_ACCOUNT = 'hive-swap.com';
/** Destination of the order claim-lock fee (`hivedex:claim:...`); also receives the 0.25% base trade fee. */
export const HIVEDEX_CLAIM_FEE_ACCOUNT = 'hive-swap-fees';
export const HIVEDEX_RESERVE_HIVE_RAW = '50000'; // 50.000 HIVE token creation fee (minimum)
export const HIVEDEX_MIN_CLAIM_BURN_RAW = '1'; // 0.001 HIVE minimum claim-lock fee (from UNIFIED_MIN_TRADE)
export const HIVEDEX_CLAIM_BURN_BPS = 10; // 0.10% of the claimed HIVE amount
export const HIVEDEX_MIN_ORDER_HIVE_RAW = '100'; // 0.100 HIVE minimum want_hive / min_fill_hive (from UNIFIED_MIN_TRADE)
export const HIVEDEX_PROTOCOL_TRADE_FEE_BPS = 25; // 0.25% base fee, credited by consensus to @hive-swap-fees
export const HIVEDEX_MAX_PARTNER_FEE_BPS = 75; // 0.75% max optional partner fee on top of the base fee
export const HIVEDEX_RESERVED_SYMBOLS = ['HIVE', 'HBD', 'VESTS', 'HP', 'STEEM', 'SBD'] as const;
export const HIVEDEX_MIN_UNSTAKE_COOLDOWN_BLOCKS = 1200; // ~1 hour
export const HIVEDEX_MAX_UNSTAKE_COOLDOWN_BLOCKS = 806400; // ~28 days
export const HIVEDEX_MAX_PAYLOAD_BYTES = 8192; // Hive L1 custom_json byte limit
export const HIVEDEX_MAX_MEMO_BYTES = 256; // Max optional L2 op memo byte length
export const HIVEDEX_MAX_BATCH_RECIPIENTS = 200; // Max entries per token.transfer_many / token.issue_many / token.stake_many
export const HIVEDEX_MAX_META_NAME_BYTES = 64; // Token metadata UTF-8 byte caps
export const HIVEDEX_MAX_META_DESCRIPTION_BYTES = 280;
export const HIVEDEX_MAX_META_URL_BYTES = 256;
export const HIVEDEX_MAX_SUPPLY_CAP_RAW = '1000000000000000000000000000'; // 10^27 raw units: max token.create max_supply
export const HIVEDEX_STAKED_ORDER_LIMITS_BLOCK = 112_810_000;
export const HIVEDEX_ORDER_LIMIT_SWAP_TIERS = [
  { minSwapWhole: 50_000, maxOpenOrders: 300 },
  { minSwapWhole: 10_000, maxOpenOrders: 200 },
  { minSwapWhole: 1_000, maxOpenOrders: 100 },
  { minSwapWhole: 100, maxOpenOrders: 50 },
  { minSwapWhole: 0, maxOpenOrders: 25 },
] as const;

export function computeMaxOpenOrdersPerMarket(effectiveSwapStakeRaw: string | bigint): number {
  let raw = BigInt(0);
  try {
    raw = typeof effectiveSwapStakeRaw === 'bigint' ? effectiveSwapStakeRaw : BigInt(effectiveSwapStakeRaw || '0');
  } catch {
    raw = BigInt(0);
  }
  if (raw < BigInt(0)) raw = BigInt(0);
  const unit = BigInt(100_000_000);
  for (const tier of HIVEDEX_ORDER_LIMIT_SWAP_TIERS) {
    if (raw >= BigInt(tier.minSwapWhole) * unit) return tier.maxOpenOrders;
  }
  return 25;
}

export interface BatchRecipientInput {
  to: string;
  amountRaw: string;
}

export type L1Asset = 'HIVE' | 'HBD';

export interface TokenMetadata {
  name: string;
  icon_url: string;
  website: string;
  description: string;
  metadata_uri?: string;
}

export interface TokenRecord {
  symbol: string;
  issuer: string;
  precision: number;
  max_supply: string;
  supply: string;
  mintable: boolean;
  unstake_cooldown_blocks?: number;
  created_block: number;
  last_meta_block?: number;
  metadata: TokenMetadata;
}

export interface UnstakeRecord {
  unstake_id: number;
  kind: 'unstake' | 'undelegate';
  account: string;
  symbol: string;
  amount: string;
  created_block: number;
  unlock_block: number;
  status: 'pending' | 'completed' | 'cancelled';
}

export interface StakerSummary {
  account: string;
  staked: string;
  delegated_in: string;
  delegated_out: string;
  effective_stake: string;
  pending_unstake: string;
}

export interface OrderRecord {
  order_id: number;
  seller: string;
  token: string;
  sell_total: string;
  sell_available: string;
  sell_claimed: string;
  want_hive: string;
  min_fill_hive: string;
  created_block: number;
  expiry_block: number;
  status: 'open' | 'filled' | 'cancelled' | 'expired';
}

export interface ClaimRecord {
  claim_id: number;
  order_id: number;
  buyer: string;
  seller: string;
  token: string;
  token_amount: string;
  expected_hive: string;
  fee_to: string | null;
  fee_bps: number;
  created_block: number;
  expires_block: number;
  status: 'active' | 'filled' | 'expired';
}

export interface NodeStatus {
  protocol_id: string;
  version: string;
  node_version?: string;
  batch_token_ops_block?: number;
  staked_order_limits_block?: number;
  nft_activation_block?: number;
  genesis_block: number;
  synced_block: number;
  chain_lib: number;
  blocks_behind: number;
  state_root: string;
  checkpoint_root: string;
  op_count: number;
  history_days?: number;
  archive_mode?: boolean;
  token_create_fee_hive_raw?: string;
  token_create_fee_account?: string;
  claim_fee_account?: string;
}

export interface AccountBalances {
  account: string;
  balances: Record<string, string>;
  staked?: Record<string, string>;
  delegated_out?: Record<string, string>;
  delegated_in?: Record<string, string>;
  pending_unstake?: Record<string, string>;
  pending_unstakes?: UnstakeRecord[];
}

export type HiveCustomJsonTuple = [
  'custom_json',
  {
    id: string;
    required_auths: string[];
    required_posting_auths: string[];
    json: string;
  },
];

export type HiveTransferTuple = [
  'transfer',
  {
    from: string;
    to: string;
    amount: string;
    memo: string;
  },
];

export type HiveOpTuple = HiveCustomJsonTuple | HiveTransferTuple;

// ---- NFTs (SPEC.md section 5) ----

export const HIVEDEX_NFT_CAPACITY_PER_RESERVE = 10_000; // NFTs each 50.000 HIVE pays for
export const HIVEDEX_MAX_NFT_CAPACITY = 1_000_000;
export const HIVEDEX_MAX_NFT_ROYALTY_BPS = 1_000; // 10%
export const HIVEDEX_NFT_SALE_FEE_BPS = 100; // 1%, part of the price; half may go to the site where the sale is made
export const HIVEDEX_MAX_NFT_HELPERS = 10; // minters, and as many editors
export const HIVEDEX_MAX_NFT_TYPES_PER_OP = 20;
export const HIVEDEX_MAX_NFT_MINTS_PER_OP = 100;
export const HIVEDEX_MAX_NFTS_PER_OP = 50; // set_props, transfer, burn, list, unlist, delegate, undelegate
export const HIVEDEX_MAX_NFT_PACKS_PER_OP = 10;
export const HIVEDEX_MAX_NFT_PACK_ITEMS = 10;
export const HIVEDEX_MAX_NFT_PACK_TABLE = 300;
export const HIVEDEX_MAX_NFT_PACK_WEIGHT = 1_000_000;
export const HIVEDEX_MAX_CHOSEN_NFT_ID = 2 ** 52;
export const HIVEDEX_MAX_NFT_PRICE_RAW = '1000000000000'; // 1,000,000,000.000 HIVE
export const HIVEDEX_MIN_NFT_RENT_BLOCKS = 28_800; // 1 day
export const HIVEDEX_MAX_NFT_RENT_BLOCKS = 2_592_000; // 90 days
export const HIVEDEX_NFT_UNDELEGATE_BLOCKS = 28_800; // a lent NFT comes back 1 day after its owner asks
export const HIVEDEX_MAX_NFT_PROPS_BYTES = 512;
export const HIVEDEX_MAX_NFT_RARITY_BYTES = 32;
export const HIVEDEX_MAX_NFT_STAT_NAME_BYTES = 32;
export const HIVEDEX_MAX_IPFS_URI_BYTES = 128;

/** Collection metadata: only `name` is required. The logo and metadata are `ipfs://` or `https://` addresses. */
export type NftCollectionMetadata = Pick<TokenMetadata, 'name'> & Partial<TokenMetadata>;

export interface NftTypeInput {
  name: string;
  /** `ipfs://` address (cannot change), or `https://` on a server of your choice. */
  image: string;
  rarity?: string;
  metadata_uri?: string;
  /** Copies that can ever be minted. Unlimited when absent. */
  max_supply?: number;
}

/** Stats in the optional standard (SPEC.md section 5.10): one flat set of names and values. */
export type NftStats = Record<string, string | number | boolean>;

/** Give `stats` (the standard) or `props` (any text), not both. */
export type NftPropsInput = { stats: NftStats; props?: never } | { props: string; stats?: never };

export type NftMintInput = { to: string; type: number; id?: number } & (NftPropsInput | { stats?: never; props?: never });

export interface NftCollection {
  symbol: string;
  issuer: string;
  metadata: TokenMetadata;
  capacity: number;
  royalty_bps: number;
  mutable_props: boolean;
  minters: string[];
  editors: string[];
  mint_closed: boolean;
  used: number;
  last_id: number;
  last_type: number;
  created_block: number;
  last_meta_block: number;
  /** Cheapest NFT for sale now, in raw HIVE. */
  floor_hive: string | null;
}

export interface NftType {
  type: number;
  name: string;
  image: string;
  rarity: string;
  metadata_uri: string;
  max_supply: number | null;
  minted: number;
  in_pack: boolean;
  /** Can only be drawn from packs. */
  pack_only: boolean;
  /** `items` draws from `table`, a list of `[type, weight]`. */
  pack?: { items: number; table: [number, number][] };
}

export interface NftLock {
  buyer: string;
  expires_block: number;
  seller_amount: string;
  royalty: string;
  royalty_to: string | null;
  fee: string;
}

export interface NftItem {
  symbol: string;
  id: number;
  owner: string;
  type: number;
  name: string;
  image: string;
  rarity: string;
  metadata_uri: string;
  is_pack: boolean;
  props: string;
  /** Stats from `props`, or null if it is plain text. */
  attributes: { trait_type: string; value: string | number | boolean }[] | null;
  minted_block: number;
  /** For rent if `rent_blocks` is set, otherwise for sale. */
  listing: { price_hive: string; expiry_block: number; listed_block: number; rent_blocks?: number } | null;
  lock: NftLock | null;
  /** Who may use it instead of the owner: a renter, or a borrower. `until_block` is null while it is lent out with no end set. */
  rental: { renter: string; until_block: number | null } | null;
}

export interface NftPageInfo {
  /** Pass back as `cursor`; null on the last page. */
  next_cursor: string | null;
}

export type NftSort =
  | 'price' | 'price_desc' | 'rarest' | 'recent' | 'newest' | 'id'
  | `stat:${string}` | `stat_desc:${string}`;

export interface NftSearch {
  listed?: 'sale' | 'rent';
  type?: number;
  /** Any of these. */
  rarities?: string[];
  /** Part of the type's name, or an NFT's number. */
  q?: string;
  /** Raw HIVE, for NFTs offered as `listed` says (default: for sale). */
  min_price?: string;
  max_price?: string;
  /** All must match: any of the texts in `any` (`'true'` and `'false'` for yes or no), or a number from `min` to `max`. */
  traits?: { name: string; any?: string[]; min?: number; max?: number }[];
  sort?: NftSort;
  limit?: number;
  cursor?: string;
}

/** `rank` is the place in the collection, 1 being the rarest; NFTs that are alike share one. */
export type NftRankedItem = NftItem & { rank: number };

export interface NftTraitValue {
  value: string;
  count: number;
  for_sale: number;
}

export interface NftTraits {
  total: number;
  owners: number;
  for_sale: number;
  for_rent: number;
  rarities: NftTraitValue[];
  /** Those on the most NFTs first. `min` and `max` are set for numbers. */
  traits: { name: string; count: number; values: NftTraitValue[]; min?: number; max?: number }[];
}
