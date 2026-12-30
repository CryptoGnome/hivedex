import {
  BatchRecipientInput,
  HIVEDEX_CLAIM_BURN_BPS,
  HIVEDEX_CLAIM_FEE_ACCOUNT,
  HIVEDEX_MAX_BATCH_RECIPIENTS,
  HIVEDEX_MAX_CHOSEN_NFT_ID,
  HIVEDEX_MAX_IPFS_URI_BYTES,
  HIVEDEX_MAX_MEMO_BYTES,
  HIVEDEX_MAX_META_DESCRIPTION_BYTES,
  HIVEDEX_MAX_META_NAME_BYTES,
  HIVEDEX_MAX_META_URL_BYTES,
  HIVEDEX_MAX_NFTS_PER_OP,
  HIVEDEX_MAX_NFT_CAPACITY,
  HIVEDEX_MAX_NFT_HELPERS,
  HIVEDEX_MAX_NFT_MINTS_PER_OP,
  HIVEDEX_MAX_NFT_PACKS_PER_OP,
  HIVEDEX_MAX_NFT_PACK_ITEMS,
  HIVEDEX_MAX_NFT_PACK_TABLE,
  HIVEDEX_MAX_NFT_PACK_WEIGHT,
  HIVEDEX_MAX_NFT_PRICE_RAW,
  HIVEDEX_MAX_NFT_PROPS_BYTES,
  HIVEDEX_MAX_NFT_RARITY_BYTES,
  HIVEDEX_MAX_NFT_RENT_BLOCKS,
  HIVEDEX_MAX_NFT_ROYALTY_BPS,
  HIVEDEX_MAX_NFT_STAT_NAME_BYTES,
  HIVEDEX_MAX_NFT_TYPES_PER_OP,
  HIVEDEX_MAX_PARTNER_FEE_BPS,
  HIVEDEX_MAX_PAYLOAD_BYTES,
  HIVEDEX_MAX_SUPPLY_CAP_RAW,
  HIVEDEX_MAX_UNSTAKE_COOLDOWN_BLOCKS,
  HIVEDEX_MIN_CLAIM_BURN_RAW,
  HIVEDEX_MIN_NFT_RENT_BLOCKS,
  HIVEDEX_MIN_ORDER_HIVE_RAW,
  HIVEDEX_MIN_UNSTAKE_COOLDOWN_BLOCKS,
  HIVEDEX_NFT_CAPACITY_PER_RESERVE,
  HIVEDEX_PROTOCOL_ID,
  HIVEDEX_RESERVED_SYMBOLS,
  HIVEDEX_RESERVE_HIVE_RAW,
  HIVEDEX_TOKEN_CREATE_FEE_ACCOUNT,
  HiveCustomJsonTuple,
  HiveOpTuple,
  HiveTransferTuple,
  L1Asset,
  NftCollectionMetadata,
  NftItem,
  NftMintInput,
  NftPropsInput,
  NftStats,
  NftTypeInput,
  TokenMetadata,
} from './types.js';

const MAX_U128 = BigInt('340282366920938463463374607431768211455');
const SYMBOL_RE = /^[A-Z][A-Z0-9]{1,9}$/;
const HIVE_ACCOUNT_LABEL_RE = /^[a-z][a-z0-9-]*[a-z0-9]$/;
// Character classes of crates/protocol/src/types.rs: `has_unsafe_text_chars`, `is_invisible_format_char`
// and `is_combining_mark`.
const UNSAFE_TEXT_RE = /[\p{Cc}\u200E\u200F\u202A-\u202E\u2066-\u2069]/u;
const INVISIBLE_FORMAT_RE =
  /[\u00AD\u0600-\u0605\u061C\u06DD\u070F\u0890\u0891\u08E2\u115F\u1160\u180E\u200B-\u200F\u202A-\u202E\u2060-\u2064\u2066-\u206F\u3164\uFEFF\uFFA0\uFFF9-\uFFFB\u{110BD}\u{110CD}\u{13430}-\u{1343F}\u{1BCA0}-\u{1BCA3}\u{1D173}-\u{1D17A}\u{E0001}\u{E0020}-\u{E007F}]/u;
const COMBINING_MARK = String.raw`\u0300-\u036F\u0483-\u0489\u1AB0-\u1AFF\u1DC0-\u1DFF\u20D0-\u20FF\uFE00-\uFE0F\uFE20-\uFE2F\u{E0100}-\u{E01EF}`;
/** At least one combining mark and nothing else but combining marks and whitespace. */
const COMBINING_ONLY_RE = new RegExp(String.raw`^\p{White_Space}*[${COMBINING_MARK}][${COMBINING_MARK}\p{White_Space}]*$`, 'u');
const LONE_SURROGATE_RE = /\p{Cs}/u;

export function assertValidPrecision(precision: number): void {
  if (!Number.isInteger(precision) || precision < 0 || precision > 8) {
    throw new Error(`Precision must be an integer between 0 and 8, got: ${precision}`);
  }
}

export function assertValidSymbol(symbol: string): string {
  const sym = symbol.trim().toUpperCase();
  if (!SYMBOL_RE.test(sym)) {
    throw new Error(`Invalid HiveDEX token symbol: "${symbol}"`);
  }
  if ((HIVEDEX_RESERVED_SYMBOLS as readonly string[]).includes(sym)) {
    throw new Error(`Reserved native Hive symbol cannot be registered: "${sym}"`);
  }
  return sym;
}

export function assertValidHiveAccount(account: string): string {
  const acct = account.trim().toLowerCase();
  if (acct.length < 3 || acct.length > 16) {
    throw new Error(`Invalid Hive account name: "${account}"`);
  }
  for (const label of acct.split('.')) {
    if (label.length < 3 || !HIVE_ACCOUNT_LABEL_RE.test(label) || label.includes('--')) {
      throw new Error(`Invalid Hive account name: "${account}"`);
    }
  }
  return acct;
}

function parseU128(raw: string | bigint, label = 'amount'): bigint {
  let n: bigint;
  if (typeof raw === 'bigint') {
    n = raw;
  } else {
    const s = raw.trim();
    if (!/^\d+$/.test(s)) {
      throw new Error(`Invalid unsigned integer ${label}: "${raw}"`);
    }
    n = BigInt(s);
  }
  if (n < BigInt(0) || n > MAX_U128) {
    throw new Error(`${label} out of u128 range`);
  }
  return n;
}

/** Exact string-based decimal -> raw integer conversion (zero float loss). */
export function parseToRawAmount(decimalStr: string, precision: number): string {
  assertValidPrecision(precision);
  const s = decimalStr.trim();
  if (!/^\d+(\.\d+)?$/.test(s)) {
    throw new Error(`Invalid decimal amount: "${decimalStr}"`);
  }
  const [whole, frac = ''] = s.split('.');
  if (frac.length > precision) {
    throw new Error(`Too many decimal places (max ${precision}): "${decimalStr}"`);
  }
  const padded = frac.padEnd(precision, '0');
  const val = BigInt(whole + padded);
  if (val > MAX_U128) {
    throw new Error('Amount exceeds u128 maximum');
  }
  return val.toString();
}

/** Exact raw integer -> human decimal string conversion. */
export function formatRawAmount(raw: string | bigint, precision: number): string {
  assertValidPrecision(precision);
  const n = parseU128(raw, 'raw amount');
  if (precision === 0) return n.toString();
  const s = n.toString().padStart(precision + 1, '0');
  const whole = s.slice(0, s.length - precision);
  const frac = s.slice(s.length - precision);
  return `${whole}.${frac}`;
}

export function formatHiveL1Amount(raw: string | bigint, asset: L1Asset): string {
  return `${formatRawAmount(raw, 3)} ${asset}`;
}

/** Anti-griefing L1 HIVE claim-lock fee: max(0.010, ceil(l1Amount * 10 / 10000)). */
export function computeRequiredClaimBurn(l1AmountRaw: string | bigint): string {
  const amt = parseU128(l1AmountRaw, 'l1AmountRaw');
  if (amt === BigInt(0)) {
    throw new Error('l1AmountRaw must be > 0');
  }
  const minBurn = BigInt(HIVEDEX_MIN_CLAIM_BURN_RAW);
  const scaled = (amt * BigInt(HIVEDEX_CLAIM_BURN_BPS) + BigInt(9999)) / BigInt(10000);
  return (scaled > minBurn ? scaled : minBurn).toString();
}

/**
 * Mirrors `TokenMetadata::validate` and `validate_v3` (crates/protocol/src/types.rs), which consensus
 * applies to the metadata of `token.create` and `token.set_meta`.
 */
function assertValidTokenMetadata(meta: TokenMetadata): void {
  const fields: [label: string, value: string, maxBytes: number, schemes?: string[]][] = [
    ['name', meta.name, HIVEDEX_MAX_META_NAME_BYTES],
    ['description', meta.description, HIVEDEX_MAX_META_DESCRIPTION_BYTES],
    ['icon_url', meta.icon_url, HIVEDEX_MAX_META_URL_BYTES, ['https://', 'ipfs://']],
    ['website', meta.website, HIVEDEX_MAX_META_URL_BYTES, ['https://']],
    ['metadata_uri', meta.metadata_uri ?? '', HIVEDEX_MAX_META_URL_BYTES, ['https://', 'ipfs://']],
  ];
  for (const [label, value, maxBytes, schemes] of fields) {
    // A lone surrogate cannot be encoded as UTF-8, so the op JSON would not parse.
    if (LONE_SURROGATE_RE.test(value)) {
      throw new Error(`metadata.${label} is not well-formed Unicode`);
    }
    const bytes = new TextEncoder().encode(value).length;
    if (bytes > maxBytes) {
      throw new Error(`metadata.${label} (${bytes} bytes) exceeds ${maxBytes}-byte limit`);
    }
    if (UNSAFE_TEXT_RE.test(value) || INVISIBLE_FORMAT_RE.test(value)) {
      throw new Error(`metadata.${label} contains control or invisible format characters`);
    }
    // URL fields may be empty; otherwise no ASCII whitespace and an allowed scheme.
    if (schemes && value) {
      if (/[\t\n\f\r ]/.test(value)) {
        throw new Error(`metadata.${label} cannot contain whitespace`);
      }
      if (!schemes.some((scheme) => value.startsWith(scheme))) {
        throw new Error(`metadata.${label} must start with ${schemes.join(' or ')}`);
      }
    }
  }
  if (COMBINING_ONLY_RE.test(meta.name)) {
    throw new Error('metadata.name cannot consist only of combining marks');
  }
}

function makeCustomJson(
  sender: string,
  payload: Record<string, unknown>,
  authority: 'active' | 'posting' = 'active',
): HiveCustomJsonTuple {
  const cleanSender = assertValidHiveAccount(sender);
  return [
    'custom_json',
    {
      id: HIVEDEX_PROTOCOL_ID,
      required_auths: authority === 'active' ? [cleanSender] : [],
      required_posting_auths: authority === 'posting' ? [cleanSender] : [],
      json: JSON.stringify(payload),
    },
  ];
}

/** HiveDEX only acts on native L1 HIVE transfers; HBD transfers with a `hivedex:` memo are ignored. */
function makeHiveTransfer(
  from: string,
  to: string,
  amountRaw: string | bigint,
  memo: string,
): HiveTransferTuple {
  const cleanFrom = assertValidHiveAccount(from);
  const cleanTo = assertValidHiveAccount(to);
  return [
    'transfer',
    {
      from: cleanFrom,
      to: cleanTo,
      amount: formatHiveL1Amount(amountRaw, 'HIVE'),
      memo,
    },
  ];
}

/**
 * `token.create` alone (Active key), for a sender that already holds a live reservation of the symbol.
 * Use `buildTokenReserveAndCreate` to pay the reservation in the same transaction.
 */
export function buildTokenCreate(params: {
  sender: string;
  symbol: string;
  precision: number;
  maxSupplyRaw: string;
  initialSupplyRaw?: string;
  unstakeCooldownBlocks?: number;
  mintable: boolean;
  metadata?: TokenMetadata;
}): HiveCustomJsonTuple {
  const sender = assertValidHiveAccount(params.sender);
  const symbol = assertValidSymbol(params.symbol);
  assertValidPrecision(params.precision);
  const maxSupply = parseU128(params.maxSupplyRaw, 'maxSupplyRaw');
  if (maxSupply === BigInt(0)) {
    throw new Error('maxSupplyRaw must be > 0');
  }
  if (maxSupply > BigInt(HIVEDEX_MAX_SUPPLY_CAP_RAW)) {
    throw new Error('maxSupplyRaw exceeds the 10^27 raw-unit supply cap');
  }
  const initSup = params.initialSupplyRaw ? parseU128(params.initialSupplyRaw, 'initialSupplyRaw') : BigInt(0);
  if (initSup > maxSupply) {
    throw new Error('initialSupplyRaw cannot exceed maxSupplyRaw');
  }
  if (!params.mintable && initSup === BigInt(0)) {
    throw new Error('Non-mintable token requires initialSupplyRaw > 0');
  }
  const cd = params.unstakeCooldownBlocks ?? 0;
  if (cd !== 0 && (!Number.isInteger(cd) || cd < HIVEDEX_MIN_UNSTAKE_COOLDOWN_BLOCKS || cd > HIVEDEX_MAX_UNSTAKE_COOLDOWN_BLOCKS)) {
    throw new Error(`unstakeCooldownBlocks must be 0 or ${HIVEDEX_MIN_UNSTAKE_COOLDOWN_BLOCKS}..=${HIVEDEX_MAX_UNSTAKE_COOLDOWN_BLOCKS}`);
  }

  const payload: Record<string, unknown> = {
    op: 'token.create',
    symbol,
    precision: params.precision,
    max_supply: maxSupply.toString(),
    mintable: params.mintable,
  };
  if (initSup > BigInt(0)) {
    payload.initial_supply = initSup.toString();
  }
  if (cd > 0) {
    payload.unstake_cooldown_blocks = cd;
  }
  if (params.metadata) {
    assertValidTokenMetadata(params.metadata);
    payload.metadata = {
      name: params.metadata.name,
      icon_url: params.metadata.icon_url,
      website: params.metadata.website,
      description: params.metadata.description,
      metadata_uri: params.metadata.metadata_uri ?? '',
    };
  }
  return makeCustomJson(sender, payload);
}

/**
 * Batches the 50.000 HIVE symbol reservation (`hivedex:reserve:<SYMBOL>` -> `@hive-swap.com`)
 * plus `token.create` in one atomic Hive L1 transaction (Active key).
 */
export function buildTokenReserveAndCreate(params: Parameters<typeof buildTokenCreate>[0]): HiveOpTuple[] {
  const createOp = buildTokenCreate(params);
  const reserveOp = makeHiveTransfer(
    params.sender,
    HIVEDEX_TOKEN_CREATE_FEE_ACCOUNT,
    HIVEDEX_RESERVE_HIVE_RAW,
    `hivedex:reserve:${assertValidSymbol(params.symbol)}`,
  );
  return [reserveOp, createOp];
}

export function buildTokenIssue(params: {
  issuer: string;
  symbol: string;
  to: string;
  amountRaw: string;
  memo?: string;
}): HiveCustomJsonTuple {
  const issuer = assertValidHiveAccount(params.issuer);
  const to = assertValidHiveAccount(params.to);
  if (to === 'null') throw new Error('to cannot be @null');
  const amt = parseU128(params.amountRaw, 'amountRaw');
  if (amt === BigInt(0)) throw new Error('amountRaw must be > 0');
  return assertPayloadFits(
    makeCustomJson(issuer, {
      op: 'token.issue',
      symbol: assertValidSymbol(params.symbol),
      to,
      amount: amt.toString(),
      ...(params.memo ? { memo: params.memo } : {}),
    }),
    params.memo,
  );
}

function encodeBatchRecipients(
  recipients: readonly BatchRecipientInput[],
  disallowAccount?: string,
): [string, string][] {
  if (recipients.length === 0 || recipients.length > HIVEDEX_MAX_BATCH_RECIPIENTS) {
    throw new Error(`recipients must contain 1..=${HIVEDEX_MAX_BATCH_RECIPIENTS} entries`);
  }
  return recipients.map((entry, idx) => {
    const to = assertValidHiveAccount(entry.to);
    if (to === 'null') {
      throw new Error(`recipients[${idx}].to cannot be @null`);
    }
    if (disallowAccount !== undefined && to === disallowAccount) {
      throw new Error(`recipients[${idx}].to cannot be sender`);
    }
    const amt = parseU128(entry.amountRaw, `recipients[${idx}].amountRaw`);
    if (amt === BigInt(0)) {
      throw new Error(`recipients[${idx}].amountRaw must be > 0`);
    }
    return [to, amt.toString()];
  });
}

function assertPayloadFits(op: HiveCustomJsonTuple, memo?: string): HiveCustomJsonTuple {
  const enc = new TextEncoder();
  if (memo !== undefined) {
    const memoBytes = enc.encode(memo).length;
    if (memoBytes > HIVEDEX_MAX_MEMO_BYTES) {
      throw new Error(`memo (${memoBytes} bytes) exceeds ${HIVEDEX_MAX_MEMO_BYTES}-byte limit`);
    }
    if (UNSAFE_TEXT_RE.test(memo)) {
      throw new Error('memo contains control or bidirectional formatting characters');
    }
  }
  const bytes = enc.encode(op[1].json).length;
  if (bytes > HIVEDEX_MAX_PAYLOAD_BYTES) {
    throw new Error(`custom_json payload (${bytes} bytes) exceeds ${HIVEDEX_MAX_PAYLOAD_BYTES}-byte limit`);
  }
  return op;
}

/** Batch-mint tokens to 1..=200 recipients in one atomic Active-key custom_json op. */
export function buildTokenIssueMany(params: {
  issuer: string;
  symbol: string;
  recipients: readonly BatchRecipientInput[];
  memo?: string;
}): HiveCustomJsonTuple {
  const issuer = assertValidHiveAccount(params.issuer);
  const encoded = encodeBatchRecipients(params.recipients);
  return assertPayloadFits(
    makeCustomJson(issuer, {
      op: 'token.issue_many',
      symbol: assertValidSymbol(params.symbol),
      recipients: encoded,
      ...(params.memo ? { memo: params.memo } : {}),
    }),
    params.memo,
  );
}

export function buildTokenRenounceMint(params: {
  issuer: string;
  symbol: string;
}): HiveCustomJsonTuple {
  return makeCustomJson(params.issuer, {
    op: 'token.renounce_mint',
    symbol: assertValidSymbol(params.symbol),
  });
}

/** Turn staking on for a token created without it (issuer's Active key). Works once: the cooldown can never change after. */
export function buildTokenEnableStaking(params: {
  issuer: string;
  symbol: string;
  unstakeCooldownBlocks: number;
}): HiveCustomJsonTuple {
  return makeCustomJson(params.issuer, {
    op: 'token.enable_staking',
    symbol: assertValidSymbol(params.symbol),
    unstake_cooldown_blocks: assertInt(
      params.unstakeCooldownBlocks,
      'unstakeCooldownBlocks',
      HIVEDEX_MIN_UNSTAKE_COOLDOWN_BLOCKS,
      HIVEDEX_MAX_UNSTAKE_COOLDOWN_BLOCKS,
    ),
  });
}

export function buildTokenTransferIssuer(params: {
  issuer: string;
  symbol: string;
  newIssuer: string;
}): HiveCustomJsonTuple {
  return makeCustomJson(params.issuer, {
    op: 'token.transfer_issuer',
    symbol: assertValidSymbol(params.symbol),
    new_issuer: assertValidHiveAccount(params.newIssuer),
  });
}

export function buildTokenSetMeta(params: {
  issuer: string;
  symbol: string;
  metadata: TokenMetadata;
}): HiveCustomJsonTuple {
  assertValidTokenMetadata(params.metadata);
  return makeCustomJson(params.issuer, {
    op: 'token.set_meta',
    symbol: assertValidSymbol(params.symbol),
    metadata: {
      name: params.metadata.name,
      icon_url: params.metadata.icon_url,
      website: params.metadata.website,
      description: params.metadata.description,
      metadata_uri: params.metadata.metadata_uri ?? '',
    },
  });
}

export function buildTokenStake(params: {
  sender: string;
  symbol: string;
  amountRaw: string;
  to?: string;
}): HiveCustomJsonTuple {
  const amt = parseU128(params.amountRaw, 'amountRaw');
  if (amt === BigInt(0)) throw new Error('amountRaw must be > 0');
  const to = params.to ? assertValidHiveAccount(params.to) : undefined;
  if (to === 'null') throw new Error('to cannot be @null');
  return makeCustomJson(params.sender, {
    op: 'token.stake',
    symbol: assertValidSymbol(params.symbol),
    amount: amt.toString(),
    ...(to ? { to } : {}),
  });
}

/** Batch-stake liquid tokens to 1..=200 recipients (the sender included) in one atomic Active-key custom_json op. */
export function buildTokenStakeMany(params: {
  sender: string;
  symbol: string;
  recipients: readonly BatchRecipientInput[];
  memo?: string;
}): HiveCustomJsonTuple {
  const encoded = encodeBatchRecipients(params.recipients);
  return assertPayloadFits(
    makeCustomJson(params.sender, {
      op: 'token.stake_many',
      symbol: assertValidSymbol(params.symbol),
      recipients: encoded,
      ...(params.memo ? { memo: params.memo } : {}),
    }),
    params.memo,
  );
}

export function buildTokenUnstake(params: {
  sender: string;
  symbol: string;
  amountRaw: string;
}): HiveCustomJsonTuple {
  const amt = parseU128(params.amountRaw, 'amountRaw');
  if (amt === BigInt(0)) throw new Error('amountRaw must be > 0');
  return makeCustomJson(params.sender, {
    op: 'token.unstake',
    symbol: assertValidSymbol(params.symbol),
    amount: amt.toString(),
  });
}

export function buildTokenCancelUnstake(params: {
  sender: string;
  unstakeId: number;
}): HiveCustomJsonTuple {
  if (!Number.isInteger(params.unstakeId) || params.unstakeId <= 0) {
    throw new Error('unstakeId must be a positive integer');
  }
  return makeCustomJson(params.sender, {
    op: 'token.cancel_unstake',
    unstake_id: params.unstakeId,
  });
}

export function buildTokenDelegate(params: {
  sender: string;
  symbol: string;
  to: string;
  amountRaw: string;
}): HiveCustomJsonTuple {
  const sender = assertValidHiveAccount(params.sender);
  const to = assertValidHiveAccount(params.to);
  if (to === 'null') throw new Error('to cannot be @null');
  if (to === sender) throw new Error('to cannot be sender');
  const amt = parseU128(params.amountRaw, 'amountRaw');
  if (amt === BigInt(0)) throw new Error('amountRaw must be > 0');
  return makeCustomJson(sender, {
    op: 'token.delegate',
    symbol: assertValidSymbol(params.symbol),
    to,
    amount: amt.toString(),
  });
}

export function buildTokenUndelegate(params: {
  sender: string;
  symbol: string;
  from: string;
  amountRaw: string;
}): HiveCustomJsonTuple {
  const amt = parseU128(params.amountRaw, 'amountRaw');
  if (amt === BigInt(0)) throw new Error('amountRaw must be > 0');
  return makeCustomJson(params.sender, {
    op: 'token.undelegate',
    symbol: assertValidSymbol(params.symbol),
    from: assertValidHiveAccount(params.from),
    amount: amt.toString(),
  });
}

export function buildTokenTransfer(params: {
  sender: string;
  symbol: string;
  to: string;
  amountRaw: string;
  memo?: string;
}): HiveCustomJsonTuple {
  const sender = assertValidHiveAccount(params.sender);
  const to = assertValidHiveAccount(params.to);
  if (to === 'null') throw new Error('to cannot be @null');
  if (to === sender) throw new Error('to cannot be sender');
  const amt = parseU128(params.amountRaw, 'amountRaw');
  if (amt === BigInt(0)) throw new Error('amountRaw must be > 0');
  return assertPayloadFits(
    makeCustomJson(sender, {
      op: 'token.transfer',
      symbol: assertValidSymbol(params.symbol),
      to,
      amount: amt.toString(),
      ...(params.memo ? { memo: params.memo } : {}),
    }),
    params.memo,
  );
}

/** Batch-transfer tokens to 1..=200 recipients in one atomic Active-key custom_json op. */
export function buildTokenTransferMany(params: {
  sender: string;
  symbol: string;
  recipients: readonly BatchRecipientInput[];
  memo?: string;
}): HiveCustomJsonTuple {
  const sender = assertValidHiveAccount(params.sender);
  const encoded = encodeBatchRecipients(params.recipients, sender);
  return assertPayloadFits(
    makeCustomJson(sender, {
      op: 'token.transfer_many',
      symbol: assertValidSymbol(params.symbol),
      recipients: encoded,
      ...(params.memo ? { memo: params.memo } : {}),
    }),
    params.memo,
  );
}

export function buildTokenBurn(params: {
  sender: string;
  symbol: string;
  amountRaw: string;
  memo?: string;
}): HiveCustomJsonTuple {
  const amt = parseU128(params.amountRaw, 'amountRaw');
  if (amt === BigInt(0)) throw new Error('amountRaw must be > 0');
  return assertPayloadFits(
    makeCustomJson(params.sender, {
      op: 'token.burn',
      symbol: assertValidSymbol(params.symbol),
      amount: amt.toString(),
      ...(params.memo ? { memo: params.memo } : {}),
    }),
    params.memo,
  );
}

/** Post a Token -> native L1 HIVE sell order (Active key). Amounts are raw integers (HIVE has 3 decimals). */
export function buildOrderCreate(params: {
  seller: string;
  token: string;
  sellAmountRaw: string;
  wantHiveRaw: string;
  minFillHiveRaw?: string;
  expiryBlock: number;
}): HiveCustomJsonTuple {
  const sellAmount = parseU128(params.sellAmountRaw, 'sellAmountRaw');
  if (sellAmount === BigInt(0)) throw new Error('sellAmountRaw must be > 0');
  const minHive = BigInt(HIVEDEX_MIN_ORDER_HIVE_RAW);
  const wantHive = parseU128(params.wantHiveRaw, 'wantHiveRaw');
  if (wantHive < minHive) throw new Error('wantHiveRaw must be at least 0.100 HIVE (100 raw)');
  const minFill = params.minFillHiveRaw ? parseU128(params.minFillHiveRaw, 'minFillHiveRaw') : undefined;
  if (minFill !== undefined && (minFill < minHive || minFill > wantHive)) {
    throw new Error('minFillHiveRaw must be 0.100 HIVE (100 raw)..=wantHiveRaw');
  }
  if (!Number.isInteger(params.expiryBlock) || params.expiryBlock <= 0) {
    throw new Error('expiryBlock must be a positive integer');
  }
  return makeCustomJson(params.seller, {
    op: 'order.create',
    token: assertValidSymbol(params.token),
    sell_amount: sellAmount.toString(),
    want_hive: wantHive.toString(),
    ...(minFill !== undefined ? { min_fill_hive: minFill.toString() } : {}),
    expiry_block: params.expiryBlock,
  });
}

export function buildOrderCancel(params: {
  seller: string;
  orderId: number;
}): HiveCustomJsonTuple {
  if (!Number.isInteger(params.orderId) || params.orderId <= 0) {
    throw new Error('orderId must be a positive integer');
  }
  return makeCustomJson(params.seller, {
    op: 'order.cancel',
    order_id: params.orderId,
  });
}

/**
 * Step 1 of a zero-custody order fill: send the max(0.010, 0.10% of l1AmountRaw) HIVE claim-lock fee to
 * `@hive-swap-fees` to reserve `l1AmountRaw` of the order for 60 blocks.
 *
 * Optional partner fee: `feeTo` receives `feeBps` (0..=75) on top of the 0.25% base protocol fee, which
 * consensus always credits to `@hive-swap-fees`. `feeTo` and `feeBps` must be given together.
 */
export function buildOrderClaim(params: {
  buyer: string;
  orderId: number;
  l1AmountRaw: string;
  feeTo?: string;
  feeBps?: number;
}): HiveTransferTuple {
  if (!Number.isInteger(params.orderId) || params.orderId <= 0) {
    throw new Error('orderId must be a positive integer');
  }
  const l1Amt = parseU128(params.l1AmountRaw, 'l1AmountRaw');
  if (l1Amt === BigInt(0)) {
    throw new Error('l1AmountRaw must be > 0');
  }
  const burnRaw = computeRequiredClaimBurn(l1Amt);
  const feeTo = params.feeTo ? assertValidHiveAccount(params.feeTo) : undefined;
  if ((feeTo === undefined) !== (params.feeBps === undefined)) {
    throw new Error('feeTo and feeBps must be given together');
  }
  const feeBps = params.feeBps ?? 0;
  if (!Number.isInteger(feeBps) || feeBps < 0 || feeBps > HIVEDEX_MAX_PARTNER_FEE_BPS) {
    throw new Error(`feeBps must be an integer in 0..=${HIVEDEX_MAX_PARTNER_FEE_BPS}`);
  }
  const base = `hivedex:claim:${params.orderId}:${l1Amt.toString()}`;
  const memo = feeTo && feeTo !== HIVEDEX_CLAIM_FEE_ACCOUNT && feeBps > 0 ? `${base}:${feeTo}:${feeBps}` : base;
  return makeHiveTransfer(params.buyer, HIVEDEX_CLAIM_FEE_ACCOUNT, burnRaw, memo);
}

/** Step 2 of a zero-custody order fill: send exactly the claimed L1 HIVE amount directly to the seller. */
export function buildOrderFill(params: {
  buyer: string;
  seller: string;
  claimId: number;
  l1AmountRaw: string;
}): HiveTransferTuple {
  if (!Number.isInteger(params.claimId) || params.claimId <= 0) {
    throw new Error('claimId must be a positive integer');
  }
  const buyer = assertValidHiveAccount(params.buyer);
  const seller = assertValidHiveAccount(params.seller);
  if (buyer === seller) {
    throw new Error('buyer cannot be seller');
  }
  const amt = parseU128(params.l1AmountRaw, 'l1AmountRaw');
  if (amt === BigInt(0)) {
    throw new Error('l1AmountRaw must be > 0');
  }
  return makeHiveTransfer(
    buyer,
    seller,
    amt,
    `hivedex:fill:${params.claimId}`,
  );
}

// ---- NFTs (SPEC.md section 5) ----

const CID_RE = /^(Qm[1-9A-HJ-NP-Za-km-z]{44}|b[a-z2-7]{58,100})$/;
const IPFS_PATH_SEGMENT_RE = /^[A-Za-z0-9._~-]+$/;

const HTTPS_URI_RE = /^https:\/\/[A-Za-z0-9:-]+(\.[A-Za-z0-9:-]+)+([/?#][!#-;=?-[\]_a-z~]*)?$/;

/** `ipfs://`, or `https://` on a server of your choice. Mirrors `validate_art_uri` (crates/protocol/src/nft.rs). */
export function assertValidArtUri(uri: string, label = 'address'): string {
  if (!uri.startsWith('https://')) return assertValidIpfsUri(uri, label);
  if (uri.length > HIVEDEX_MAX_META_URL_BYTES || !HTTPS_URI_RE.test(uri)) {
    throw new Error(`${label} is not a valid https:// address of at most ${HIVEDEX_MAX_META_URL_BYTES} bytes: "${uri}"`);
  }
  return uri;
}

export function assertValidIpfsUri(uri: string, label = 'address'): string {
  const [cid, ...path] = uri.startsWith('ipfs://') ? uri.slice(7).split('/') : [''];
  const pathOk = path.every((seg) => IPFS_PATH_SEGMENT_RE.test(seg) && seg !== '.' && seg !== '..');
  if (uri.length > HIVEDEX_MAX_IPFS_URI_BYTES || !CID_RE.test(cid) || !pathOk) {
    throw new Error(`${label} must be an https:// address, or an ipfs:// address of at most ${HIVEDEX_MAX_IPFS_URI_BYTES} bytes: "${uri}"`);
  }
  return uri;
}

function assertNftText(value: string, label: string, maxBytes: number): string {
  if (LONE_SURROGATE_RE.test(value) || UNSAFE_TEXT_RE.test(value) || INVISIBLE_FORMAT_RE.test(value) || COMBINING_ONLY_RE.test(value)) {
    throw new Error(`${label} contains control, invisible or malformed characters`);
  }
  const bytes = new TextEncoder().encode(value).length;
  if (bytes > maxBytes) {
    throw new Error(`${label} (${bytes} bytes) exceeds ${maxBytes}-byte limit`);
  }
  return value;
}

function assertInt(value: number, label: string, min: number, max: number = Number.MAX_SAFE_INTEGER): number {
  if (!Number.isInteger(value) || value < min || value > max) {
    throw new Error(`${label} must be an integer in ${min}..=${max}`);
  }
  return value;
}

/** `1..=max` entries, none repeated. */
function assertDistinct<T>(values: readonly T[], label: string, max: number, min = 1): T[] {
  if (values.length < min || values.length > max) {
    throw new Error(`${label} must contain ${min}..=${max} entries`);
  }
  if (new Set(values).size !== values.length) {
    throw new Error(`${label} cannot repeat an entry`);
  }
  return [...values];
}

function assertNftIds(ids: readonly number[], max = HIVEDEX_MAX_NFTS_PER_OP): number[] {
  return assertDistinct(ids, 'ids', max).map((id) => assertInt(id, 'id', 1));
}

function assertHelpers(accounts: readonly string[], label: 'minters' | 'editors'): string[] {
  const clean = accounts.map(assertValidHiveAccount);
  if (clean.includes('null')) throw new Error(`${label} cannot include @null`);
  return assertDistinct(clean, label, HIVEDEX_MAX_NFT_HELPERS, 0);
}

function encodeCollectionMetadata(meta: NftCollectionMetadata): TokenMetadata {
  const full = { name: meta.name, icon_url: meta.icon_url ?? '', website: meta.website ?? '', description: meta.description ?? '', metadata_uri: meta.metadata_uri ?? '' };
  assertValidTokenMetadata(full);
  if (!full.name) throw new Error('metadata.name is required');
  if (full.icon_url) assertValidArtUri(full.icon_url, 'metadata.icon_url');
  if (full.metadata_uri) assertValidArtUri(full.metadata_uri, 'metadata.metadata_uri');
  return full;
}

/** `props` text for a set of stats. Throws if any reader would show it as plain text instead. */
export function encodeNftStats(stats: NftStats): string {
  if (typeof stats !== 'object' || stats === null || Array.isArray(stats)) {
    throw new Error('stats must be an object of names and values');
  }
  for (const [name, value] of Object.entries(stats)) {
    if (!name) throw new Error('a stat needs a name');
    assertNftText(name, 'stat name', HIVEDEX_MAX_NFT_STAT_NAME_BYTES);
    if (typeof value === 'string') {
      assertNftText(value, `stat "${name}"`, HIVEDEX_MAX_NFT_PROPS_BYTES);
    } else if (typeof value === 'number' ? !(Math.abs(value) <= Number.MAX_SAFE_INTEGER) : typeof value !== 'boolean') {
      throw new Error(`stat "${name}" must be text, true/false, or a number up to 2^53 - 1`);
    }
  }
  return assertNftText(JSON.stringify(stats), 'stats', HIVEDEX_MAX_NFT_PROPS_BYTES);
}

function encodeProps(input: { stats?: NftStats; props?: string }): string | undefined {
  if (input.stats !== undefined && input.props !== undefined) {
    throw new Error('give stats or props, not both');
  }
  if (input.stats !== undefined) return encodeNftStats(input.stats);
  return input.props === undefined ? undefined : assertNftText(input.props, 'props', HIVEDEX_MAX_NFT_PROPS_BYTES);
}

function makeNftOp(
  sender: string,
  op: string,
  symbol: string,
  fields: Record<string, unknown> = {},
  memo?: string,
  authority?: 'active' | 'posting',
): HiveCustomJsonTuple {
  return assertPayloadFits(
    makeCustomJson(sender, { op, symbol: assertValidSymbol(symbol), ...fields, ...(memo ? { memo } : {}) }, authority),
    memo,
  );
}

/**
 * Reserve the symbol and create a collection in one Hive transaction (Active key). Costs 50.000 HIVE for
 * every 10,000 NFTs of `capacity`. `royaltyBps` and `mutableProps` can never change; room can be added later.
 * The payment is lost if somebody reserves the symbol a moment earlier, so create with at most 10,000 and add the
 * rest with `buildNftExpand` once a trusted node shows the collection.
 */
export function buildNftReserveAndCreate(params: {
  issuer: string;
  symbol: string;
  capacity: number;
  royaltyBps: number;
  mutableProps: boolean;
  metadata: NftCollectionMetadata;
  minters?: readonly string[];
  editors?: readonly string[];
}): [HiveTransferTuple, HiveCustomJsonTuple] {
  const capacity = assertInt(params.capacity, 'capacity', 1, HIVEDEX_MAX_NFT_CAPACITY);
  const create = makeNftOp(params.issuer, 'nft.create_collection', params.symbol, {
    capacity,
    royalty_bps: assertInt(params.royaltyBps, 'royaltyBps', 0, HIVEDEX_MAX_NFT_ROYALTY_BPS),
    mutable_props: params.mutableProps,
    metadata: encodeCollectionMetadata(params.metadata),
    minters: assertHelpers(params.minters ?? [], 'minters'),
    editors: assertHelpers(params.editors ?? [], 'editors'),
  });
  const reserve = makeHiveTransfer(
    params.issuer,
    HIVEDEX_CLAIM_FEE_ACCOUNT,
    BigInt(HIVEDEX_RESERVE_HIVE_RAW) * BigInt(Math.ceil(capacity / HIVEDEX_NFT_CAPACITY_PER_RESERVE)),
    `hivedex:reserve:${assertValidSymbol(params.symbol)}`,
  );
  return [reserve, create];
}

/**
 * Buy more room for a collection (the issuer's Active key): 50.000 HIVE for every 10,000 NFTs in `add`, which must
 * be a multiple of 10,000. Pass the collection's current `capacity`: a payment past the maximum is not refunded.
 */
export function buildNftExpand(params: { issuer: string; symbol: string; capacity: number; add: number }): HiveTransferTuple {
  const capacity = assertInt(params.capacity, 'capacity', 1, HIVEDEX_MAX_NFT_CAPACITY);
  const add = assertInt(params.add, 'add', HIVEDEX_NFT_CAPACITY_PER_RESERVE, HIVEDEX_MAX_NFT_CAPACITY);
  if (add % HIVEDEX_NFT_CAPACITY_PER_RESERVE) throw new Error(`add must be a multiple of ${HIVEDEX_NFT_CAPACITY_PER_RESERVE}`);
  if (capacity + add - HIVEDEX_MAX_NFT_CAPACITY >= HIVEDEX_NFT_CAPACITY_PER_RESERVE) throw new Error('add pays for more room than a collection can have');
  return makeHiveTransfer(
    params.issuer,
    HIVEDEX_CLAIM_FEE_ACCOUNT,
    BigInt(HIVEDEX_RESERVE_HIVE_RAW) * BigInt(add / HIVEDEX_NFT_CAPACITY_PER_RESERVE),
    `hivedex:nft_expand:${assertValidSymbol(params.symbol)}`,
  );
}

export function buildNftAddTypes(params: { issuer: string; symbol: string; types: readonly NftTypeInput[] }): HiveCustomJsonTuple {
  const types = assertDistinct(params.types, 'types', HIVEDEX_MAX_NFT_TYPES_PER_OP).map((t) => {
    if (!t.name) throw new Error('a type needs a name');
    return {
      name: assertNftText(t.name, 'name', HIVEDEX_MAX_META_NAME_BYTES),
      image: assertValidArtUri(t.image, 'image'),
      ...(t.rarity ? { rarity: assertNftText(t.rarity, 'rarity', HIVEDEX_MAX_NFT_RARITY_BYTES) } : {}),
      ...(t.metadata_uri ? { metadata_uri: assertValidArtUri(t.metadata_uri, 'metadata_uri') } : {}),
      ...(t.max_supply !== undefined ? { max_supply: assertInt(t.max_supply, 'max_supply', 1) } : {}),
    };
  });
  return makeNftOp(params.issuer, 'nft.add_types', params.symbol, { types });
}

/** Turn a type into a pack of `items` draws from `table` (`[type, weight]`). Fixed for good, and only before any copy is minted. */
export function buildNftSetPack(params: {
  issuer: string;
  symbol: string;
  type: number;
  items: number;
  table: readonly (readonly [type: number, weight: number])[];
}): HiveCustomJsonTuple {
  const type = assertInt(params.type, 'type', 1);
  const types = assertDistinct(params.table.map(([t]) => t), 'table', HIVEDEX_MAX_NFT_PACK_TABLE);
  if (types.includes(type)) throw new Error('a pack cannot contain itself');
  return makeNftOp(params.issuer, 'nft.set_pack', params.symbol, {
    type,
    items: assertInt(params.items, 'items', 1, HIVEDEX_MAX_NFT_PACK_ITEMS),
    table: params.table.map(([t, weight]) => [assertInt(t, 'type', 1), assertInt(weight, 'weight', 1, HIVEDEX_MAX_NFT_PACK_WEIGHT)]),
  });
}

/** Mint up to 100 NFTs. Entries with long `props` fill the 8,192-byte limit sooner: about 14 at full size. */
export function buildNftMint(params: { sender: string; symbol: string; items: readonly NftMintInput[] }): HiveCustomJsonTuple {
  if (params.items.length < 1 || params.items.length > HIVEDEX_MAX_NFT_MINTS_PER_OP) {
    throw new Error(`items must contain 1..=${HIVEDEX_MAX_NFT_MINTS_PER_OP} entries`);
  }
  let lastId = 0;
  const items = params.items.map((item) => {
    const to = assertValidHiveAccount(item.to);
    if (to === 'null') throw new Error('to cannot be @null');
    if (item.id !== undefined) lastId = assertInt(item.id, 'id', lastId + 1, HIVEDEX_MAX_CHOSEN_NFT_ID);
    const props = encodeProps(item);
    return { to, type: assertInt(item.type, 'type', 1), ...(item.id !== undefined ? { id: item.id } : {}), ...(props ? { props } : {}) };
  });
  return makeNftOp(params.sender, 'nft.mint', params.symbol, { items });
}

/**
 * Replace the whole `props` of up to 50 NFTs, if the collection allows it. The issuer and minters must sign
 * with Active; editors may use `authority: 'posting'`.
 */
export function buildNftSetProps(params: {
  sender: string;
  symbol: string;
  items: readonly ({ id: number } & NftPropsInput)[];
  authority?: 'posting' | 'active';
}): HiveCustomJsonTuple {
  assertNftIds(params.items.map((i) => i.id));
  return makeNftOp(params.sender, 'nft.set_props', params.symbol, {
    items: params.items.map((i) => ({ id: i.id, props: encodeProps(i) ?? '' })),
  }, undefined, params.authority);
}

/** Replace the accounts that may mint and edit `props` besides the issuer. */
export function buildNftSetMinters(params: { issuer: string; symbol: string; minters: readonly string[] }): HiveCustomJsonTuple {
  return makeNftOp(params.issuer, 'nft.set_minters', params.symbol, { minters: assertHelpers(params.minters, 'minters') });
}

/** Replace the accounts that may edit `props` and nothing else. Meant for game servers: a Posting key is enough. */
export function buildNftSetEditors(params: { issuer: string; symbol: string; editors: readonly string[] }): HiveCustomJsonTuple {
  return makeNftOp(params.issuer, 'nft.set_editors', params.symbol, { editors: assertHelpers(params.editors, 'editors') });
}

export function buildNftSetMeta(params: { issuer: string; symbol: string; metadata: NftCollectionMetadata }): HiveCustomJsonTuple {
  return makeNftOp(params.issuer, 'nft.set_meta', params.symbol, { metadata: encodeCollectionMetadata(params.metadata) });
}

/** Permanently end minting and adding types. */
export function buildNftCloseMint(params: { issuer: string; symbol: string }): HiveCustomJsonTuple {
  return makeNftOp(params.issuer, 'nft.close_mint', params.symbol);
}

/** Hand over the issuer role and clear the minters and editors. `null` freezes the collection for good. */
export function buildNftTransferIssuer(params: { issuer: string; symbol: string; newIssuer: string }): HiveCustomJsonTuple {
  return makeNftOp(params.issuer, 'nft.transfer_issuer', params.symbol, { new_issuer: assertValidHiveAccount(params.newIssuer) });
}

export function buildNftTransfer(params: { sender: string; symbol: string; ids: readonly number[]; to: string; memo?: string }): HiveCustomJsonTuple {
  const to = assertValidHiveAccount(params.to);
  if (to === 'null') throw new Error('to cannot be @null; use buildNftBurn');
  if (to === assertValidHiveAccount(params.sender)) throw new Error('to cannot be sender');
  return makeNftOp(params.sender, 'nft.transfer', params.symbol, { ids: assertNftIds(params.ids), to }, params.memo);
}

export function buildNftBurn(params: { sender: string; symbol: string; ids: readonly number[]; memo?: string }): HiveCustomJsonTuple {
  return makeNftOp(params.sender, 'nft.burn', params.symbol, { ids: assertNftIds(params.ids) }, params.memo);
}

/** Offer NFTs at `priceRaw` HIVE each: for sale, or for rent when `rentBlocks` is given. */
export function buildNftList(params: {
  seller: string;
  symbol: string;
  ids: readonly number[];
  priceRaw: string;
  expiryBlock: number;
  rentBlocks?: number;
}): HiveCustomJsonTuple {
  return makeNftOp(params.seller, 'nft.list', params.symbol, {
    ids: assertNftIds(params.ids),
    price_hive: assertNftPrice(params.priceRaw),
    expiry_block: assertInt(params.expiryBlock, 'expiryBlock', 1),
    ...(params.rentBlocks !== undefined ? { rent_blocks: assertRentBlocks(params.rentBlocks) } : {}),
  });
}

export function buildNftUnlist(params: { seller: string; symbol: string; ids: readonly number[] }): HiveCustomJsonTuple {
  return makeNftOp(params.seller, 'nft.unlist', params.symbol, { ids: assertNftIds(params.ids) });
}

/** Lend up to 50 NFTs to `to` for free. They can use them in games; nobody can sell, send, burn or lend them meanwhile. */
export function buildNftDelegate(params: { owner: string; symbol: string; ids: readonly number[]; to: string }): HiveCustomJsonTuple {
  const to = assertValidHiveAccount(params.to);
  if (to === 'null' || to === assertValidHiveAccount(params.owner)) throw new Error('to cannot be @null or the owner');
  return makeNftOp(params.owner, 'nft.delegate', params.symbol, { ids: assertNftIds(params.ids), to });
}

/** Ask for lent NFTs back. They come back `HIVEDEX_NFT_UNDELEGATE_BLOCKS` (1 day) later. Not for rentals: those end by themselves. */
export function buildNftUndelegate(params: { owner: string; symbol: string; ids: readonly number[] }): HiveCustomJsonTuple {
  return makeNftOp(params.owner, 'nft.undelegate', params.symbol, { ids: assertNftIds(params.ids) });
}

/** Open up to 10 packs of the same type. The packs are burned and their contents go to the sender. */
export function buildNftOpen(params: { sender: string; symbol: string; ids: readonly number[] }): HiveCustomJsonTuple {
  return makeNftOp(params.sender, 'nft.open', params.symbol, { ids: assertNftIds(params.ids, HIVEDEX_MAX_NFT_PACKS_PER_OP) });
}

function assertNftPrice(priceRaw: string): string {
  const price = parseU128(priceRaw, 'priceRaw');
  if (price < BigInt(HIVEDEX_MIN_ORDER_HIVE_RAW) || price > BigInt(HIVEDEX_MAX_NFT_PRICE_RAW)) {
    throw new Error('priceRaw must be 0.100..=1,000,000,000.000 HIVE');
  }
  return price.toString();
}

function assertRentBlocks(blocks: number): number {
  return assertInt(blocks, 'rentBlocks', HIVEDEX_MIN_NFT_RENT_BLOCKS, HIVEDEX_MAX_NFT_RENT_BLOCKS);
}

/**
 * Step 1 of buying or renting: pay the lock fee to hold a listed NFT for 60 blocks. `priceRaw` and
 * `rentBlocks` must equal the listing's, so a changed offer is refused. Never send it in one transaction
 * with the payment: read the lock back from a trusted node first.
 */
export function buildNftLock(params: { buyer: string; symbol: string; id: number; priceRaw: string; rentBlocks?: number }): HiveTransferTuple {
  const price = assertNftPrice(params.priceRaw);
  const target = `${assertValidSymbol(params.symbol)}:${assertInt(params.id, 'id', 1)}:${price}`;
  const memo = params.rentBlocks === undefined ? `hivedex:nft_claim:${target}` : `hivedex:nft_rent:${target}:${assertRentBlocks(params.rentBlocks)}`;
  return makeHiveTransfer(params.buyer, HIVEDEX_CLAIM_FEE_ACCOUNT, computeRequiredClaimBurn(price), memo);
}

/**
 * Step 2 of buying or renting: the transfers to seller, protocol and creator. **Sign all of them in one
 * Hive transaction.** `item` must come from a trusted node just before signing. HIVE already sent cannot
 * be returned by the protocol, so stop if few blocks are left before `item.lock.expires_block`.
 * `feeTo` is the account of the site where the sale is made. It gets half of the 1% fee; the buyer pays the same.
 */
export function buildNftPayment(params: {
  buyer: string;
  feeTo?: string;
  item: Pick<NftItem, 'symbol' | 'id' | 'owner' | 'lock'>;
}): HiveTransferTuple[] {
  const buyer = assertValidHiveAccount(params.buyer);
  const { lock, owner } = params.item;
  if (!lock || lock.buyer !== buyer) throw new Error('this NFT is not locked by the buyer');
  if (owner === buyer) throw new Error('buyer already owns this NFT');
  const feeTo = params.feeTo ? assertValidHiveAccount(params.feeTo) : undefined;
  const target = `${assertValidSymbol(params.item.symbol)}:${assertInt(params.item.id, 'id', 1)}`;
  const fee = parseU128(lock.fee, 'fee');
  const half = feeTo && ![buyer, HIVEDEX_CLAIM_FEE_ACCOUNT].includes(feeTo) ? fee / BigInt(2) : BigInt(0);
  const transfers = [
    makeHiveTransfer(buyer, owner, lock.seller_amount, `hivedex:nft_fill:${target}`),
    makeHiveTransfer(buyer, HIVEDEX_CLAIM_FEE_ACCOUNT, fee - half, `hivedex:nft_fee:${target}`),
  ];
  if (feeTo && half > BigInt(0)) transfers.push(makeHiveTransfer(buyer, feeTo, half, `hivedex:nft_partner:${target}`));
  if (parseU128(lock.royalty, 'royalty') > BigInt(0)) {
    if (!lock.royalty_to) throw new Error('the lock has a royalty but nobody to pay it to');
    transfers.push(makeHiveTransfer(buyer, lock.royalty_to, lock.royalty, `hivedex:nft_royalty:${target}`));
  }
  return transfers;
}
