// What an app could get wrong with NFT ops, written before the builders. A refused op costs the user a
// Hive transaction, and a wrong payment cannot be reversed, so every mistake must throw before signing.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as sdk from '../dist/index.js';
import { LOCKED_NFT, NFT_IMAGE } from './golden-ops.mjs';

const nft = { symbol: 'KNIGHT' };
const json = (op: any) => JSON.parse(op[1].json);
const bad = (cases: Record<string, () => unknown>) => {
  for (const [name, fn] of Object.entries(cases)) assert.throws(fn, Error, `should be refused: ${name}`);
};

test('the reservation always pays for the whole capacity', () => {
  const paid = (capacity: number) =>
    (sdk.buildNftReserveAndCreate({ issuer: 'maker', ...nft, capacity, royaltyBps: 0, mutableProps: false, metadata: { name: 'K' } })[0] as any)[1].amount;
  assert.equal(paid(1), '50.000 HIVE');
  assert.equal(paid(10_000), '50.000 HIVE');
  assert.equal(paid(10_001), '100.000 HIVE');
  assert.equal(paid(1_000_000), '5000.000 HIVE');
  bad({ zero: () => paid(0), 'over 1,000,000': () => paid(1_000_001), fraction: () => paid(1.5) });
});

test('more room costs the same as at the start, and never pays for room that does not fit', () => {
  const paid = (add: number, capacity = 100) => (sdk.buildNftExpand({ issuer: 'maker', ...nft, capacity, add }) as any)[1].amount;
  assert.equal(paid(10_000), '50.000 HIVE');
  assert.equal(paid(30_000), '150.000 HIVE');
  assert.equal(paid(10_000, 990_000), '50.000 HIVE');
  assert.equal(paid(10_000, 995_000), '50.000 HIVE'); // the last 5,000
  bad({
    zero: () => paid(0), 'part of a block': () => paid(15_000), negative: () => paid(-10_000),
    'already at the maximum': () => paid(10_000, 1_000_000), 'one block too many': () => paid(20_000, 990_000),
  });
});

test('collection settings', () => {
  const make = (over: object) => () =>
    sdk.buildNftReserveAndCreate({ issuer: 'maker', ...nft, capacity: 10, royaltyBps: 0, mutableProps: false, metadata: { name: 'K' }, ...over });
  assert.doesNotThrow(make({ royaltyBps: 1000 }));
  bad({
    'royalty over 10%': make({ royaltyBps: 1001 }),
    'no name': make({ metadata: { name: '' } }),
    'http logo': make({ metadata: { name: 'K', icon_url: 'http://x.com/a.png' } }),
    '@null minter': make({ minters: ['null'] }),
    'repeated minter': make({ minters: ['game', 'game'] }),
    '11 minters': make({ minters: Array.from({ length: 11 }, (_, i) => `game${i}`) }),
    '@null editor': make({ editors: ['null'] }),
    'repeated editor': make({ editors: ['bot', 'bot'] }),
    'reserved symbol': make({ symbol: 'HIVE' }),
  });
});

test('artwork must be a well-formed ipfs:// or https:// address', () => {
  const add = (image: string) => () => sdk.buildNftAddTypes({ issuer: 'maker', ...nft, types: [{ name: 'A', image }] });
  for (const ok of [NFT_IMAGE, `${NFT_IMAGE}/set-1/a_b~c.png`, `ipfs://Qm${'a'.repeat(44)}`,
    'https://example.com/a.png', 'https://example.com', 'https://api.my-game.example.com:8443/v1/art/7?size=big&v=2#top',
    "https://example.com/caf%C3%A9%20(1),a;b=c!$'*+[2]~_.png", `https://example.com/${'a'.repeat(236)}`]) assert.doesNotThrow(add(ok), ok);
  for (const no of ['', 'http://example.com/a.png', 'https://', 'https:/example.com/a.png', 'HTTPS://example.com/a.png', '//example.com/a.png',
    'https:///a.png', 'https://localhost/a.png', 'https://.com/a.png', 'https://example./a.png', 'https://a..com/a.png', 'https://?a.b/c.png',
    'https://example.com@evil.com/a.png', 'https://user:pw@example.com/a.png', 'https://ex\u0430mple.com/a.png', 'https://example.com/caf\u00e9.png',
    'https://example.com/a b.png', 'https://example.com/a.png ', 'https://example.com/a\n.png', 'https://example.com/a.png\n',
    'https://example.com/"onerror="x', 'https://example.com/<b>', 'https://example.com/a\\b', 'https://example.com/`a`', 'https://example.com/{id}',
    'https://example.com/a\u200b.png', `https://example.com/${'a'.repeat(237)}`, 'ipfs://', 'ipfs://abc', `${NFT_IMAGE}/`, `${NFT_IMAGE}/../a`, `${NFT_IMAGE}/a b`,
    `${NFT_IMAGE}/${'a'.repeat(62)}`, ` ${NFT_IMAGE}`, `ipfs://Qm${'0'.repeat(44)}`]) {
    assert.throws(add(no), Error, no);
  }
});

test('types and packs', () => {
  const add = (over: object) => () => sdk.buildNftAddTypes({ issuer: 'maker', ...nft, types: [{ name: 'A', image: NFT_IMAGE, ...over }] });
  const pack = (items: number, table: [number, number][]) => () => sdk.buildNftSetPack({ issuer: 'maker', ...nft, type: 3, items, table });
  assert.doesNotThrow(pack(10, [[1, 1_000_000]]));
  bad({
    'no name': add({ name: '' }), 'long rarity': add({ rarity: 'r'.repeat(33) }), 'edition of 0': add({ max_supply: 0 }),
    'no types': () => sdk.buildNftAddTypes({ issuer: 'maker', ...nft, types: [] }),
    '11 items': pack(11, [[1, 1]]), 'no items': pack(0, [[1, 1]]), 'empty table': pack(1, []), 'zero weight': pack(1, [[1, 0]]),
    'huge weight': pack(1, [[1, 1_000_001]]), 'same type twice': pack(1, [[1, 1], [1, 2]]), 'pack in itself': pack(1, [[3, 1]]),
  });
});

test('stats follow the standard and read back unchanged', () => {
  const stats = { level: 12, crit_chance: 2.5, class: 'Mage', shiny: true, debt: -5 };
  const props = sdk.encodeNftStats(stats);
  assert.equal(props, '{"level":12,"crit_chance":2.5,"class":"Mage","shiny":true,"debt":-5}');
  assert.deepEqual(json(sdk.buildNftSetProps({ sender: 'game', ...nft, items: [{ id: 1, stats }] })).items, [{ id: 1, props }]);
  const enc = (s: any) => () => sdk.encodeNftStats(s);
  bad({
    nested: enc({ a: { b: 1 } }), list: enc({ a: [1] }), null: enc({ a: null }), missing: enc({ a: undefined }), 'not a number': enc({ a: NaN }),
    infinite: enc({ a: Infinity }), 'too big to be exact': enc({ a: 2 ** 53 }), 'empty name': enc({ '': 1 }), 'long name': enc({ ['k'.repeat(33)]: 1 }),
    'hidden character': enc({ 'le\u200Bvel': 1 }), 'line break': enc({ a: 'x\ny' }), 'over 512 bytes': enc({ a: 'x'.repeat(510) }),
    'an array': enc([1, 2]),
    'stats and props together': () => sdk.buildNftSetProps({ sender: 'game', ...nft, items: [{ id: 1, stats, props: 'x' }] } as any),
  });
});

test('mints, transfers and listings', () => {
  const mint = (items: any[]) => () => sdk.buildNftMint({ sender: 'maker', ...nft, items });
  const list = (over: object) => () => sdk.buildNftList({ seller: 'alice', ...nft, ids: [1], priceRaw: '10000', expiryBlock: 200_001_000, ...over });
  const move = (over: object) => () => sdk.buildNftTransfer({ sender: 'alice', ...nft, ids: [1], to: 'bob', ...over });
  assert.equal(json(mint(Array(100).fill({ to: 'alice', type: 1 }))()).items.length, 100);
  bad({
    'no items': mint([]), '101 items': mint(Array(101).fill({ to: 'alice', type: 1 })), 'to @null': mint([{ to: 'null', type: 1 }]),
    'type 0': mint([{ to: 'alice', type: 0 }]), 'id over 2^52': mint([{ to: 'alice', type: 1, id: 2 ** 52 + 1 }]),
    'ids going down': mint([{ to: 'alice', type: 1, id: 5 }, { to: 'alice', type: 1, id: 5 }]),
    'over 8 KB': mint(Array(20).fill({ to: 'alice', type: 1, props: 'x'.repeat(512) })),
    'price under 0.100': list({ priceRaw: '99' }), 'price over a billion': list({ priceRaw: '1000000000001' }),
    'rent under a day': list({ rentBlocks: 28_799 }), 'rent over 90 days': list({ rentBlocks: 2_592_001 }),
    'same id twice': list({ ids: [1, 1] }), '51 ids': list({ ids: Array.from({ length: 51 }, (_, i) => i + 1) }), 'no ids': list({ ids: [] }),
    'to self': move({ to: 'alice' }), 'to null': move({ to: 'null' }), 'long memo': move({ memo: 'm'.repeat(257) }),
    'lend to yourself': () => sdk.buildNftDelegate({ owner: 'alice', ...nft, ids: [1], to: 'alice' }),
    'lend to null': () => sdk.buildNftDelegate({ owner: 'alice', ...nft, ids: [1], to: 'null' }),
    'lend 51': () => sdk.buildNftDelegate({ owner: 'alice', ...nft, ids: Array.from({ length: 51 }, (_, i) => i + 1), to: 'bob' }),
    'take back nothing': () => sdk.buildNftUndelegate({ owner: 'alice', ...nft, ids: [] }),
    '11 packs': () => sdk.buildNftOpen({ sender: 'alice', ...nft, ids: Array.from({ length: 11 }, (_, i) => i + 1) }),
  });
});

test('a payment is exactly what the lock says, and only the lock holder can build it', () => {
  const pay = (over: object = {}, lock: object | null = {}) =>
    sdk.buildNftPayment({ buyer: 'bob', item: { ...LOCKED_NFT, ...over, lock: lock && { ...LOCKED_NFT.lock, ...lock } } } as any);
  assert.deepEqual(pay().map((o: any) => [o[1].to, o[1].amount, o[1].memo]), [
    ['alice', '9.400 HIVE', 'hivedex:nft_fill:KNIGHT:7'],
    ['hive-swap-fees', '0.100 HIVE', 'hivedex:nft_fee:KNIGHT:7'],
    ['maker', '0.500 HIVE', 'hivedex:nft_royalty:KNIGHT:7'],
  ]);
  assert.equal(pay({}, { seller_amount: '9900', royalty: '0', royalty_to: null }).length, 2, 'no royalty transfer when none is due');
  const fees = (feeTo: string | undefined, fee: string, buyer = 'bob') =>
    sdk.buildNftPayment({ buyer, feeTo, item: { ...LOCKED_NFT, lock: { ...LOCKED_NFT.lock, buyer, fee } } } as any)
      .filter((o: any) => /nft_(fee|partner)/.test(o[1].memo)).map((o: any) => [o[1].to, o[1].amount, o[1].memo.split(':')[1]]);
  const whole = [['hive-swap-fees', '0.100 HIVE', 'nft_fee']];
  assert.deepEqual(fees('site', '100'), [['hive-swap-fees', '0.050 HIVE', 'nft_fee'], ['site', '0.050 HIVE', 'nft_partner']]);
  assert.deepEqual(fees('site', '101'), [['hive-swap-fees', '0.051 HIVE', 'nft_fee'], ['site', '0.050 HIVE', 'nft_partner']], 'an odd unit goes to the protocol');
  assert.deepEqual(fees('site', '1'), [['hive-swap-fees', '0.001 HIVE', 'nft_fee']], 'too small to split');
  for (const none of [undefined, '', 'hive-swap-fees']) assert.deepEqual(fees(none, '100'), whole);
  assert.deepEqual(fees('site', '100', 'site'), whole, 'a buyer cannot take a part of the fee');
  bad({
    'no lock': () => pay({}, null),
    "someone else's lock": () => pay({}, { buyer: 'carol' }),
    'royalty with nobody to pay': () => pay({}, { royalty_to: null }),
    'own NFT': () => pay({ owner: 'bob' }),
    'bad site account': () => fees('Not An Account', '100'),
  });
});

test('client reads pages with the right addresses', async () => {
  const seen: string[] = [];
  const real = globalThis.fetch;
  globalThis.fetch = (async (url: string) => {
    seen.push(String(url));
    return new Response(JSON.stringify({ ok: true, next_cursor: null, items: [], types: [], collections: [], collection: { symbol: 'KNIGHT' }, item: { id: 7 } }));
  }) as typeof fetch;
  try {
    const c = new sdk.HiveDexClient(['https://n.test']);
    await c.getNftCollections({ limit: 5, cursor: 'AXE' });
    assert.equal((await c.getNftCollection('knight')).symbol, 'KNIGHT');
    await c.getNftTypes('KNIGHT');
    await c.getNftItems('KNIGHT', { type: 1, rarity: 'Very Rare', listed: 'sale', cursor: '100:7' });
    assert.equal((await c.getNftItem('KNIGHT', 7)).id, 7);
    await c.getAccountNfts('Bob', { role: 'buyer', symbol: 'knight' });
  } finally {
    globalThis.fetch = real;
  }
  assert.deepEqual(seen.map((u) => u.replace('https://n.test/v1/nft', '')), [
    '/collections?limit=5&cursor=AXE',
    '/collections/KNIGHT',
    '/collections/KNIGHT/types',
    '/collections/KNIGHT/items?type=1&rarity=Very+Rare&listed=sale&cursor=100%3A7',
    '/collections/KNIGHT/items/7',
    '/accounts/bob?role=buyer&symbol=KNIGHT',
  ]);
});

test('NFT limits match crates/protocol/src/constants.rs', () => {
  const rust = readFileSync(new URL('../../crates/protocol/src/constants.rs', import.meta.url), 'utf8');
  const names = Object.keys(sdk).filter((n) => /NFT|IPFS/.test(n) && n.startsWith('HIVEDEX_'));
  assert.equal(names.length, 21);
  for (const name of names) {
    const found = rust.match(new RegExp(`pub const ${name.slice(8)}: \\w+ = ([^;]+);`));
    assert.ok(found, `${name} is not a protocol constant`);
    const value = found[1] === '1 << 52' ? 2 ** 52 : Number(found[1].replaceAll('_', ''));
    assert.equal(Number((sdk as any)[name]), value, name);
  }
});
