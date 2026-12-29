// One example of every SDK builder, keyed by case name. The same cases are written to
// crates/protocol/tests/sdk_ts_golden.json (by emit-golden.mjs) and fed through the Rust
// parser in crates/protocol/tests/sdk_ts_golden.rs, so SDK and protocol cannot drift apart.
import {
  buildNftAddTypes,
  buildNftBurn,
  buildNftCloseMint,
  buildNftList,
  buildNftLock,
  buildNftMint,
  buildNftOpen,
  buildNftPayment,
  buildNftExpand,
  buildNftReserveAndCreate,
  buildNftSetMeta,
  buildNftSetEditors,
  buildNftSetMinters,
  buildNftSetPack,
  buildNftSetProps,
  buildNftTransfer,
  buildNftTransferIssuer,
  buildNftUnlist,
  buildOrderCancel,
  buildOrderClaim,
  buildOrderCreate,
  buildOrderFill,
  buildTokenBurn,
  buildTokenCancelUnstake,
  buildTokenDelegate,
  buildTokenEnableStaking,
  buildTokenIssue,
  buildTokenIssueMany,
  buildTokenRenounceMint,
  buildTokenReserveAndCreate,
  buildTokenSetMeta,
  buildTokenStake,
  buildTokenStakeMany,
  buildTokenTransfer,
  buildTokenTransferIssuer,
  buildTokenTransferMany,
  buildTokenUndelegate,
  buildTokenUnstake,
} from '../dist/index.js';

export const NFT_IMAGE = 'ipfs://bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy';
/** The parts of an API item that a payment needs. */
export const LOCKED_NFT = {
  symbol: 'KNIGHT',
  id: 7,
  owner: 'alice',
  lock: { buyer: 'bob', expires_block: 200000060, seller_amount: '9400', royalty: '500', royalty_to: 'maker', fee: '100' },
};

export const GOLDEN_PATH = new URL('../../crates/protocol/tests/sdk_ts_golden.json', import.meta.url);

export function goldenOps() {
  const [tokenReserve, tokenCreate] = buildTokenReserveAndCreate({
    sender: 'alice',
    symbol: 'pizza',
    precision: 3,
    maxSupplyRaw: '1000000000',
    initialSupplyRaw: '100000',
    unstakeCooldownBlocks: 28800,
    mintable: true,
    metadata: {
      name: 'Hive Pizza',
      icon_url: 'ipfs://QmPizzaIconHash',
      website: 'https://hive.pizza',
      description: 'Community gaming token',
      metadata_uri: 'ipfs://QmPizzaMetaJson',
    },
  });
  const [nftReserve, nftCreate] = buildNftReserveAndCreate({
    issuer: 'maker',
    symbol: 'knight',
    capacity: 10001,
    royaltyBps: 500,
    mutableProps: true,
    metadata: { name: 'Knights', icon_url: NFT_IMAGE },
    minters: ['knight.game'],
    editors: ['knight.bot'],
  });
  const [nftFill, nftFee, nftRoyalty] = buildNftPayment({ buyer: 'bob', item: LOCKED_NFT });
  const [, nftFeeHalf, nftPartner] = buildNftPayment({ buyer: 'bob', item: LOCKED_NFT, feeTo: 'peakd' });
  const nft = { symbol: 'KNIGHT' };
  return {
    nft_reserve: nftReserve,
    nft_create: nftCreate,
    nft_expand: buildNftExpand({ issuer: 'maker', symbol: 'KNIGHT', capacity: 10_001, add: 20_000 }),
    nft_add_types: buildNftAddTypes({ issuer: 'maker', ...nft, types: [
      { name: 'Sword', image: NFT_IMAGE, rarity: 'Common' },
      { name: 'Blade', image: NFT_IMAGE, metadata_uri: NFT_IMAGE, max_supply: 100 },
    ] }),
    nft_set_pack: buildNftSetPack({ issuer: 'maker', ...nft, type: 3, items: 5, table: [[1, 90], [2, 10]] }),
    nft_mint: buildNftMint({ sender: 'knight.game', ...nft, items: [
      { to: 'alice', type: 1, stats: { level: 12, class: 'Mage' } },
      { to: 'bob', type: 1, id: 5001 },
    ] }),
    nft_set_props: buildNftSetProps({ sender: 'knight.game', ...nft, items: [{ id: 1, stats: { level: 13 } }, { id: 2, props: 'a note' }] }),
    nft_set_minters: buildNftSetMinters({ issuer: 'maker', ...nft, minters: ['knight.game'] }),
    nft_set_editors: buildNftSetEditors({ issuer: 'maker', ...nft, editors: ['knight.bot'] }),
    nft_set_props_posting: buildNftSetProps({ sender: 'knight.bot', ...nft, items: [{ id: 1, props: 'a note' }], authority: 'posting' }),
    nft_set_meta: buildNftSetMeta({ issuer: 'maker', ...nft, metadata: { name: 'Knights 2' } }),
    nft_close_mint: buildNftCloseMint({ issuer: 'maker', ...nft }),
    nft_transfer_issuer: buildNftTransferIssuer({ issuer: 'maker', ...nft, newIssuer: 'studio' }),
    nft_transfer: buildNftTransfer({ sender: 'alice', ...nft, ids: [1, 2], to: 'bob', memo: 'gift' }),
    nft_burn: buildNftBurn({ sender: 'alice', ...nft, ids: [1] }),
    nft_list: buildNftList({ seller: 'alice', ...nft, ids: [7], priceRaw: '10000', expiryBlock: 200001000 }),
    nft_list_rent: buildNftList({ seller: 'alice', ...nft, ids: [7], priceRaw: '10000', expiryBlock: 200001000, rentBlocks: 28800 }),
    nft_unlist: buildNftUnlist({ seller: 'alice', ...nft, ids: [7] }),
    nft_open: buildNftOpen({ sender: 'alice', ...nft, ids: [9, 10] }),
    nft_lock: buildNftLock({ buyer: 'bob', ...nft, id: 7, priceRaw: '10000' }),
    nft_lock_rent: buildNftLock({ buyer: 'bob', ...nft, id: 7, priceRaw: '10000', rentBlocks: 28800 }),
    nft_fill: nftFill,
    nft_fee: nftFee,
    nft_fee_half: nftFeeHalf,
    nft_partner: nftPartner,
    nft_royalty: nftRoyalty,
    token_reserve: tokenReserve,
    token_create: tokenCreate,
    token_issue: buildTokenIssue({ issuer: 'alice', symbol: 'PIZZA', to: 'bob', amountRaw: '1000', memo: 'welcome' }),
    token_issue_many: buildTokenIssueMany({
      issuer: 'alice',
      symbol: 'PIZZA',
      recipients: [
        { to: 'bob', amountRaw: '1000' },
        { to: 'carol', amountRaw: '2500' },
      ],
      memo: 'airdrop',
    }),
    token_renounce_mint: buildTokenRenounceMint({ issuer: 'alice', symbol: 'PIZZA' }),
    token_transfer_issuer: buildTokenTransferIssuer({ issuer: 'alice', symbol: 'PIZZA', newIssuer: 'bob' }),
    token_set_meta: buildTokenSetMeta({
      issuer: 'bob',
      symbol: 'PIZZA',
      metadata: {
        name: 'Hive Pizza v2',
        icon_url: 'https://hive.pizza/icon.png',
        website: 'https://hive.pizza',
        description: 'Updated description',
        metadata_uri: 'ipfs://QmUpdatedMeta',
      },
    }),
    token_enable_staking: buildTokenEnableStaking({ issuer: 'alice', symbol: 'PIZZA', unstakeCooldownBlocks: 28800 }),
    token_stake: buildTokenStake({ sender: 'alice', symbol: 'PIZZA', amountRaw: '5000', to: 'bob' }),
    token_unstake: buildTokenUnstake({ sender: 'bob', symbol: 'PIZZA', amountRaw: '2000' }),
    token_cancel_unstake: buildTokenCancelUnstake({ sender: 'bob', unstakeId: 1 }),
    token_delegate: buildTokenDelegate({ sender: 'bob', symbol: 'PIZZA', to: 'alice', amountRaw: '1000' }),
    token_undelegate: buildTokenUndelegate({ sender: 'bob', symbol: 'PIZZA', from: 'alice', amountRaw: '1000' }),
    token_transfer: buildTokenTransfer({ sender: 'alice', symbol: 'PIZZA', to: 'bob', amountRaw: '500', memo: 'gift' }),
    token_transfer_many: buildTokenTransferMany({
      sender: 'alice',
      symbol: 'PIZZA',
      recipients: [
        { to: 'bob', amountRaw: '500' },
        { to: 'carol', amountRaw: '750' },
      ],
      memo: 'rewards',
    }),
    token_stake_many: buildTokenStakeMany({
      sender: 'alice',
      symbol: 'PIZZA',
      recipients: [
        { to: 'bob', amountRaw: '500' },
        { to: 'carol', amountRaw: '750' },
      ],
      memo: 'migration stake',
    }),
    token_burn: buildTokenBurn({ sender: 'bob', symbol: 'PIZZA', amountRaw: '1000' }),
    order_create: buildOrderCreate({
      seller: 'alice',
      token: 'PIZZA',
      sellAmountRaw: '10000',
      wantHiveRaw: '50000',
      minFillHiveRaw: '1000',
      expiryBlock: 95000500,
    }),
    order_cancel: buildOrderCancel({ seller: 'alice', orderId: 1 }),
    order_claim: buildOrderClaim({ buyer: 'bob', orderId: 1, l1AmountRaw: '25000' }),
    order_claim_partner: buildOrderClaim({ buyer: 'bob', orderId: 1, l1AmountRaw: '25000', feeTo: 'peakd', feeBps: 50 }),
    order_fill: buildOrderFill({ buyer: 'bob', seller: 'alice', claimId: 7, l1AmountRaw: '25000' }),
  };
}
