// The NFT upgrade from start to finish on real nodes, driven by the SDK against a local stand-in for Hive.
//
//   npm run build && HIVEDEXD=<new hivedexd> HIVEDEXD_OLD=<released hivedexd> node e2e/nft-upgrade.e2e.mjs
//
// Written with the ways an upgrade can go wrong: the new version disagrees with the released one before the
// switch-on block, a feature works in unit tests but not through the SDK, Hive's own limits and the API, money
// goes to the wrong account, a crash damages a node, a second node ends up with different state, or an operator
// who upgrades late is stuck. Writes e2e/out/summary.md. Nothing leaves this computer.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createWriteStream, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import * as sdk from '../dist/index.js';
import { blake3 } from './blake3.mjs';
import { LocalHive } from './local-hive.mjs';

const { HIVEDEXD, HIVEDEXD_OLD } = process.env;
if (!HIVEDEXD || !HIVEDEXD_OLD) throw new Error('set HIVEDEXD and HIVEDEXD_OLD to the two node programs');
const SWITCH_ON = 113_150_000; // NFT_ACTIVATION_BLOCK
const FIRST = SWITCH_ON - 60;
const FEES = 'hive-swap-fees';
const TOKEN_FEES = 'hive-swap.com';
const IMAGE = 'ipfs://bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy';
const OWN_SERVER = 'https://art.example.com/shield.png?v=2'; // refused by v0.11.0, so a node still on it must replay
const K = { symbol: 'KNIGHT' };

const OUT = join(import.meta.dirname, 'out');
rmSync(OUT, { recursive: true, force: true });
mkdirSync(OUT, { recursive: true });
const DATA = mkdtempSync(join(tmpdir(), 'hivedex-e2e-'));

const hive = new LocalHive({
  firstBlock: FIRST,
  accounts: Object.fromEntries(
    ['artist', 'shop', 'statbot', 'alice', 'bob', 'carol', 'mallory', 'studio', FEES, TOKEN_FEES, 'null'].map((a) => [a, 10_000_000]),
  ),
});
hive.mine();
const { url: hiveUrl, close: closeHive } = await hive.listen();

// ---- Nodes ------------------------------------------------------------------------------------

const freePort = () =>
  new Promise((done) => {
    const s = createServer().listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => done(port));
    });
  });
const running = new Set();

async function startNode(name, program, { dir = name, batch = 200 } = {}) {
  const port = await freePort();
  const child = spawn(program, [
    '--data-dir', join(DATA, dir), '--genesis-block', String(FIRST), '--bind', `127.0.0.1:${port}`, '--hive-rpc', hiveUrl,
    '--rpc-quorum', '1', '--poll-ms', '500', '--batch-size', String(batch), '--history-days', '0',
    '--rate-limit-rps', '100000', '--rate-limit-burst', '100000',
  ]);
  const log = createWriteStream(join(OUT, `${name}.log`), { flags: 'a' });
  let output = '';
  for (const stream of [child.stdout, child.stderr]) {
    stream.on('data', (d) => (output += d));
    stream.pipe(log, { end: false });
  }
  running.add(child);
  const exited = new Promise((done) => child.on('exit', () => done(running.delete(child))));
  const url = `http://127.0.0.1:${port}`;
  const get = async (path) => (await fetch(url + path)).json();
  const node = {
    get,
    client: new sdk.HiveDexClient([url]),
    output: () => output,
    root: async (block) => (await get(`/v1/state-root/${block}`)).state_root,
    /** Wait until the node has applied `block`. */
    async synced(block = hive.head) {
      const end = Date.now() + 120_000;
      for (;;) {
        const s = await get('/v1/status').catch(() => null);
        if (s?.synced_block >= block) return s;
        if (child.exitCode !== null || Date.now() > end) throw new Error(`${name} did not reach block ${block}: ${output.slice(-600)}`);
        await new Promise((r) => setTimeout(r, 25));
      }
    },
    stop: (signal = 'SIGTERM') => (child.kill(signal), exited),
  };
  await node.synced(FIRST);
  return node;
}

// ---- Sending ----------------------------------------------------------------------------------

let node;
/** Put each transaction (a list of ops) in one block, and return what the node made of every op. */
async function block(...txs) {
  const ids = txs.map((ops) => hive.broadcast(ops));
  hive.mine();
  await node.synced();
  return Promise.all(ids.map(async (id) => (await node.get(`/v1/tx/${id}`)).results ?? []));
}
const shown = (results) => JSON.stringify(results.map((r) => [r.op_kind, r.error ?? 'ok']));
async function accepted(...ops) {
  const [results] = await block(ops);
  assert(results.length > 0 && results.every((r) => r.ok), `should be accepted: ${shown(results)}`);
}
async function refused(reason, ...ops) {
  const [results] = await block(ops);
  assert(results.some((r) => !r.ok && reason.test(r.error)), `should be refused with ${reason}: ${shown(results)}`);
  assert(results.every((r) => !r.ok), `nothing should be accepted: ${shown(results)}`);
}
/** How much HIVE (raw) each account gained while `fn` ran. Accounts that did not change are left out. */
async function moved(fn) {
  const before = new Map([...hive.balances].map(([a, b]) => [a, b.HIVE]));
  await fn();
  return Object.fromEntries([...hive.balances].map(([a, b]) => [a, b.HIVE - before.get(a)]).filter(([, d]) => d));
}
const item = (id) => node.client.getNftItem('KNIGHT', id);
const collection = () => node.client.getNftCollection('KNIGHT');
const lastEvent = async (kind) => (await node.get(`/v1/events?kind=${kind}&limit=1`)).events[0].details;
const transfer = (from, to, amount, memo) => ['transfer', { from, to, amount, memo }];
const list = (seller, ids, priceRaw, rentBlocks) =>
  sdk.buildNftList({ seller, ...K, ids, priceRaw, expiryBlock: hive.head + 5_000, ...(rentBlocks ? { rentBlocks } : {}) });
const lock = (buyer, id, priceRaw, rentBlocks) => sdk.buildNftLock({ buyer, ...K, id, priceRaw, ...(rentBlocks ? { rentBlocks } : {}) });
const payFor = async (buyer, id, feeTo) => sdk.buildNftPayment({ buyer, feeTo, item: await item(id) });

// ---- Report -----------------------------------------------------------------------------------

const report = [];
async function step(title, fn) {
  const t = Date.now();
  try {
    const note = await fn();
    report.push(`| ok | ${title} | ${note ?? ''} |`);
    console.log(`ok    ${title}${note ? ` — ${note}` : ''} (${Date.now() - t} ms)`);
  } catch (e) {
    report.push(`| **FAILED** | ${title} | ${String(e.message).replaceAll('\n', ' ').replaceAll('|', '\\|')} |`);
    console.log(`FAIL  ${title}`);
    throw e;
  }
}
const started = Date.now();
let failure;
try {
  // ---- Before the switch-on block ---------------------------------------------------------------
  node = await startNode('new', HIVEDEXD);
  const old = await startNode('old', HIVEDEXD_OLD);
  let punctual = await startNode('punctual', HIVEDEXD_OLD);

  await step('Before the switch-on block, everything new is ignored and tokens work as today', async () => {
    const [reserve, create] = sdk.buildTokenReserveAndCreate({
      sender: 'artist', symbol: 'COIN', precision: 3, maxSupplyRaw: '1000000', initialSupplyRaw: '1000000', mintable: false,
    });
    await accepted(reserve, create);
    await accepted(sdk.buildTokenTransfer({ sender: 'artist', symbol: 'COIN', to: 'alice', amountRaw: '500000' }));
    const early = [
      sdk.buildNftReserveAndCreate({ issuer: 'artist', ...K, capacity: 100, royaltyBps: 500, mutableProps: true, metadata: { name: 'Knights' } }),
      [sdk.buildNftExpand({ issuer: 'artist', ...K, capacity: 100, add: 10_000 })],
      [sdk.buildTokenEnableStaking({ issuer: 'artist', symbol: 'COIN', unstakeCooldownBlocks: 1_200 })],
      [sdk.buildNftMint({ sender: 'shop', ...K, items: [{ to: 'alice', type: 1 }] })],
      [lock('bob', 1, '10000')],
      [sdk.buildNftSetProps({ sender: 'statbot', ...K, items: [{ id: 1, props: 'x' }], authority: 'posting' })],
    ];
    assert.deepEqual(await block(...early), early.map(() => []), 'must leave no trace');
  });

  await step('The new and the released version agree on every block up to the switch-on', async () => {
    hive.mine(SWITCH_ON - 2 - hive.head);
    const early = sdk.buildTokenEnableStaking({ issuer: 'artist', symbol: 'COIN', unstakeCooldownBlocks: 1_200 });
    assert.deepEqual(await block([early]), [[]], 'still ignored in the last block before');
    assert.equal(hive.head, SWITCH_ON - 1);
    await old.synced();
    for (let b = FIRST; b < SWITCH_ON; b++) {
      const [a, z] = await Promise.all([node.root(b), old.root(b)]);
      assert(a && a === z, `block ${b}: new ${a}, released ${z}`);
    }
    return `${SWITCH_ON - FIRST} blocks compared`;
  });

  await step('An operator who upgrades in time keeps their data and follows along', async () => {
    await punctual.synced();
    await punctual.stop();
    punctual = await startNode('punctual', HIVEDEXD);
    assert.equal((await punctual.synced()).state_root, (await node.synced()).state_root);
    assert.doesNotMatch(punctual.output(), /missed activation|mismatch/, 'nothing to replay');
  });

  // ---- Tokens -----------------------------------------------------------------------------------
  let unlock;
  await step('An issuer turns staking on for an existing token, once', async () => {
    const enable = (issuer, blocks) => sdk.buildTokenEnableStaking({ issuer, symbol: 'COIN', unstakeCooldownBlocks: blocks });
    const stake = sdk.buildTokenStake({ sender: 'alice', symbol: 'COIN', amountRaw: '300000' });
    await refused(/issuer/, enable('mallory', 1_200));
    assert.equal(hive.head, SWITCH_ON, 'the new rules apply from exactly this block');
    await refused(/staking/i, stake);
    await accepted(enable('artist', 1_200));
    await refused(/already enabled/, enable('artist', 28_800));
    await accepted(stake);
    await accepted(sdk.buildTokenUnstake({ sender: 'alice', symbol: 'COIN', amountRaw: '100000' }));
    const b = await node.client.getBalances('alice');
    assert.deepEqual([b.balances.COIN, b.staked.COIN, b.pending_unstake.COIN], ['200000', '200000', '100000']);
    unlock = b.pending_unstakes[0].unlock_block;
    assert.equal(unlock, hive.head + 1_200);
  });

  // ---- Making a collection ----------------------------------------------------------------------
  await step('Creating a collection pays @hive-swap-fees, and only that account counts', async () => {
    const make = (symbol) => sdk.buildNftReserveAndCreate({
      issuer: 'artist', symbol, capacity: 100, royaltyBps: 500, mutableProps: true, metadata: { name: 'Knights', icon_url: IMAGE },
      minters: ['shop'], editors: ['statbot'],
    });
    const [pay, create] = make('WRONG');
    const [results] = await block([[pay[0], { ...pay[1], to: TOKEN_FEES }], create]);
    assert.match(results.find((r) => !r.ok)?.error ?? 'accepted', /not reserved for a collection/);
    assert.deepEqual(await moved(() => accepted(...make('KNIGHT'))), { artist: -50_000, [FEES]: 50_000 });
    assert.equal((await collection()).capacity, 100);
  });

  await step('Item types, a limited edition and a pack with odds', async () => {
    await accepted(
      sdk.buildNftAddTypes({ issuer: 'artist', ...K, types: [
        { name: 'Iron Sword', image: IMAGE, rarity: 'Common' },
        { name: 'Dragon Blade', image: IMAGE, rarity: 'Legendary', max_supply: 2 },
        { name: 'Shield', image: OWN_SERVER, rarity: 'Common' },
        { name: 'Booster', image: IMAGE },
        { name: 'Founder', image: IMAGE, rarity: 'Unique', max_supply: 2 },
      ] }),
      sdk.buildNftSetPack({ issuer: 'artist', ...K, type: 4, items: 3, table: [[1, 60], [3, 30], [2, 10]] }),
    );
    const { types } = await node.client.getNftTypes('KNIGHT');
    assert.deepEqual(types.map((t) => [t.name, t.pack_only, t.max_supply]), [
      ['Iron Sword', false, null], ['Dragon Blade', true, 2], ['Shield', false, null], ['Booster', false, null], ['Founder', false, 2],
    ]);
    assert.deepEqual(types[3].pack, { items: 3, table: [[1, 60], [3, 30], [2, 10]] });
    assert.deepEqual([types[0].image, types[2].image], [IMAGE, OWN_SERVER]);
  });

  await step('A minter mints; limits and strangers are refused', async () => {
    const mint = (sender, items) => sdk.buildNftMint({ sender, ...K, items });
    await accepted(mint('shop', [
      ...Array.from({ length: 10 }, () => ({ to: 'alice', type: 1, stats: { level: 1, class: 'Knight' } })), // 1-10
      ...Array.from({ length: 8 }, () => ({ to: 'artist', type: 4 })), // packs 11-18
      { to: 'artist', type: 5 }, { to: 'artist', type: 5 }, // 19-20
    ]));
    await refused(/sold out/, mint('shop', [{ to: 'bob', type: 5 }]));
    await refused(/only from packs/, mint('shop', [{ to: 'bob', type: 2 }]));
    for (const who of ['mallory', 'statbot']) await refused(/issuer or a minter/, mint(who, [{ to: who, type: 1 }]));
    assert.equal((await collection()).used, 10 + 8 * 3 + 2);
  });

  await step("A game's editor account changes stats with only a Posting key", async () => {
    const edit = (sender, authority) => sdk.buildNftSetProps({ sender, ...K, items: [{ id: 2, stats: { level: 12, class: 'Mage' } }], authority });
    await accepted(edit('statbot', 'posting'));
    assert.deepEqual((await item(2)).attributes, [{ trait_type: 'level', value: 12 }, { trait_type: 'class', value: 'Mage' }]);
    for (const [who, key] of [['shop', 'posting'], ['mallory', 'active'], ['alice', 'active']]) await refused(/editor/, edit(who, key));
  });

  await step('Owners send and burn; nobody else can', async () => {
    await refused(/owner/, sdk.buildNftTransfer({ sender: 'mallory', ...K, ids: [1], to: 'bob' }));
    await accepted(sdk.buildNftTransfer({ sender: 'alice', ...K, ids: [1, 10], to: 'carol', memo: 'gift' }));
    await accepted(sdk.buildNftBurn({ sender: 'carol', ...K, ids: [10] }));
    assert.deepEqual((await node.client.getAccountNfts('carol')).items.map((i) => i.id), [1]);
    await assert.rejects(item(10), /NOT_FOUND/);
  });

  // ---- Market -----------------------------------------------------------------------------------
  await step('A sale pays the seller, the creator and @hive-swap-fees exactly', async () => {
    await accepted(list('alice', [2, 3, 4], '10000'));
    assert.equal((await collection()).floor_hive, '10000');
    const delta = await moved(async () => {
      await accepted(lock('bob', 2, '10000'));
      await accepted(...(await payFor('bob', 2)));
    });
    assert.deepEqual(delta, { bob: -10_010, alice: 9_400, artist: 500, [FEES]: 110 });
    assert.equal((await item(2)).owner, 'bob');
    return '10.000 HIVE: seller 9.400, creator 0.500, fees 0.110';
  });

  await step('Two buyers in the same block: the first wins, and must pay the fee and the royalty too', async () => {
    const [[first], [second]] = await block([lock('bob', 3, '10000')], [lock('carol', 3, '10000')]);
    assert.deepEqual([first.ok, second.ok], [true, false]);
    await assert.rejects(payFor('carol', 3), /not locked by the buyer/);
    const [toSeller, half, site, toCreator] = await payFor('bob', 3, 'shop');
    await refused(/fee missing/, toSeller, half, toCreator);
    await refused(/fee missing/, toSeller, site, toCreator);
    const [seller, fee, royalty] = await payFor('bob', 3);
    await refused(/royalty missing/, seller, fee);
    await refused(/fee missing/, seller, royalty);
    assert.equal((await item(3)).owner, 'alice');
    await accepted(seller, fee, royalty);
    assert.equal((await item(3)).owner, 'bob');
  });

  await step('A buyer who pays too late, after someone else reserved it, is recorded for support', async () => {
    await accepted(lock('carol', 4, '10000'));
    const stale = await payFor('carol', 4);
    hive.mine(61);
    await accepted(lock('bob', 4, '10000'));
    await refused(/./, ...stale);
    const missed = await lastEvent('fill.unmatched');
    assert.deepEqual([missed.from, missed.to, missed.amount, missed.id], ['carol', 'alice', '9400', 4]);
    // Also covers a sale on another site: that site gets half of the fee, and the buyer pays the same.
    const sale = await payFor('bob', 4, 'shop');
    assert.deepEqual(await moved(() => accepted(...sale)), { bob: -10_000, alice: 9_400, artist: 500, shop: 50, [FEES]: 50 });
    const sold = await lastEvent('nft.sold');
    assert.deepEqual([sold.fee, sold.partner_fee, sold.partner_fee_to], ['100', '50', 'shop']);
  });

  await step('One transaction buys several packs, with no royalty when the creator is the seller', async () => {
    await accepted(list('artist', [11, 12, 13, 14, 15, 16], '2000'));
    const packs = [11, 12, 13];
    const delta = await moved(async () => {
      await accepted(...packs.map((id) => lock('bob', id, '2000')));
      await accepted(...(await Promise.all(packs.map((id) => payFor('bob', id)))).flat());
    });
    assert.deepEqual(delta, { bob: -6_006, artist: 5_940, [FEES]: 66 });
    assert.deepEqual((await node.client.getAccountNfts('bob')).items.filter((i) => i.is_pack).map((i) => i.id), packs);
  });

  /** The published formula (SPEC.md section 5.6), worked out here without the node's code. */
  function expectedContents(packId, blockNum, types, symbol = 'KNIGHT', packType = 4) {
    const u64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(n)); return b; };
    const framed = (parts) => Buffer.concat(parts.flatMap((p) => [u64(p.length), p]));
    const pack = types.find((t) => t.type === packType).pack;
    return Array.from({ length: pack.items }, (_, i) => {
      const live = pack.table.filter(([t]) => { const ty = types.find((x) => x.type === t); return ty.max_supply === null || ty.minted < ty.max_supply; });
      const digest = blake3(framed([Buffer.from('hivedex:nft-pack:v1'), Buffer.from(hive.blocks.get(blockNum).block_id, 'hex'), Buffer.from(symbol), u64(packId), u64(i)]));
      let n = BigInt(`0x${digest.toString('hex')}`) % BigInt(live.reduce((s, [, w]) => s + w, 0));
      const [type] = live.find(([, w]) => (n -= BigInt(w)) < 0n);
      types.find((t) => t.type === type).minted++;
      return type;
    });
  }
  await step('Anyone can work out what a pack gave from the public block id', async () => {
    const { types } = await node.client.getNftTypes('KNIGHT');
    await refused(/owner/, sdk.buildNftOpen({ sender: 'mallory', ...K, ids: [11] }));
    await accepted(sdk.buildNftOpen({ sender: 'bob', ...K, ids: [11, 12, 13] }));
    const { events } = await node.get('/v1/events?kind=nft.pack_opened&limit=3');
    const got = events.map((e) => e.details).sort((a, b) => a.pack_id - b.pack_id);
    const want = [11, 12, 13].map((id) => expectedContents(id, hive.head, types));
    assert.deepEqual(got.map((d) => d.items.map(([type]) => type)), want);
    for (const [, id] of got.flatMap((d) => d.items)) assert.equal((await item(id)).owner, 'bob');
    return `types ${want.map((w) => w.join('-')).join(', ')}`;
  });

  // ---- Room -------------------------------------------------------------------------------------
  await step('A full collection stops minting until the creator buys more room at the same price', async () => {
    const free = async () => { const c = await collection(); return c.capacity - c.used; };
    const mint = (n) => sdk.buildNftMint({ sender: 'shop', ...K, items: Array.from({ length: n }, () => ({ to: 'alice', type: 3 })) });
    await accepted(mint(await free()));
    await refused(/full/, mint(1));
    const room = (who, add) => sdk.buildNftExpand({ issuer: who, ...K, capacity: 100, add });
    await refused(/issuer/, room('mallory', 10_000));
    await refused(/cooldown/, sdk.buildNftSetMeta({ issuer: 'artist', ...K, metadata: { name: 'Too soon' } }));
    assert.equal((await lastEvent('fill.unmatched')).from, 'mallory');
    assert.deepEqual(await moved(() => accepted(room('artist', 30_000))), { artist: -150_000, [FEES]: 150_000 });
    assert.equal((await collection()).capacity, 30_100);
    await accepted(mint(100));
    await refused(/sold out/, sdk.buildNftMint({ sender: 'shop', ...K, items: [{ to: 'bob', type: 5 }] }));
  });

  // ---- Rent, and a crash while a day passes ------------------------------------------------------
  await step('A one-day rental, with the node killed and restarted in the middle of the day', async () => {
    const DAY = 28_800;
    await accepted(list('alice', [5], '1000', DAY));
    const delta = await moved(async () => {
      await accepted(lock('carol', 5, '1000', DAY));
      await accepted(...(await payFor('carol', 5)));
    });
    assert.deepEqual(delta, { carol: -1_001, alice: 940, artist: 50, [FEES]: 11 });
    const until = hive.head + DAY;
    assert.deepEqual([(await item(5)).owner, (await item(5)).rental], ['alice', { renter: 'carol', until_block: until }]);
    await refused(/owner/, sdk.buildNftTransfer({ sender: 'carol', ...K, ids: [5], to: 'mallory' }));
    await refused(/rented/, sdk.buildNftTransfer({ sender: 'alice', ...K, ids: [5], to: 'bob' }));

    hive.mine(until - 2 - hive.head);
    await node.synced(until - 20_000);
    await node.stop('SIGKILL');
    node = await startNode('new', HIVEDEXD);
    const { synced_block } = await node.synced();
    assert(synced_block === until - 2);
    await refused(/rented/, sdk.buildNftTransfer({ sender: 'alice', ...K, ids: [5], to: 'bob' }));
    assert.equal((await item(5)).rental, null, 'over in the next block');
    await accepted(sdk.buildNftTransfer({ sender: 'alice', ...K, ids: [5], to: 'bob' }));
    const { balances, pending_unstakes } = await node.client.getBalances('alice');
    assert.deepEqual([balances.COIN, pending_unstakes], ['300000', []], 'the unstaked COIN arrived meanwhile');
    await accepted(sdk.buildNftSetMeta({ issuer: 'artist', ...K, metadata: { name: 'Knights II' } }));
    assert.equal((await collection()).metadata.name, 'Knights II');
  });

  // Ways this can go wrong through the SDK and the API: a game that looks up who uses an NFT, or what a player
  // borrowed, does not see it; it comes back too early or not at all; or a node that was off meanwhile disagrees.
  await step('An owner lends NFTs for free, a game sees who uses them, and they come back a day after asking', async () => {
    const DAY = 28_800;
    await accepted(sdk.buildNftMint({ sender: 'shop', ...K, items: Array(2).fill({ to: 'alice', type: 3 }) }));
    const [a, b] = (await lastEvent('nft.minted')).items.map(([, , id]) => id);
    const borrowed = async (who) => (await node.client.getAccountNfts(who, { role: 'renter' })).items.map((i) => i.id);
    const lend = (ids, to) => sdk.buildNftDelegate({ owner: 'alice', ...K, ids, to });
    const takeBack = (ids, owner = 'alice') => sdk.buildNftUndelegate({ owner, ...K, ids });
    assert.deepEqual(await moved(() => accepted(lend([a, b], 'bob'))), {}, 'free');
    assert.deepEqual([(await item(a)).owner, (await item(a)).rental], ['alice', { renter: 'bob', until_block: null }]);
    assert.deepEqual(await borrowed('bob'), [a, b]);
    assert.deepEqual((await node.get('/v1/events?to=bob&kind=nft.delegated')).events.map((e) => e.details.ids), [[a, b]]);
    await refused(/lent/, sdk.buildNftTransfer({ sender: 'alice', ...K, ids: [a], to: 'carol' }));
    await refused(/lent/, list('alice', [a], '1000'));
    await refused(/owner/, sdk.buildNftTransfer({ sender: 'bob', ...K, ids: [a], to: 'carol' }));
    await refused(/owner/, takeBack([a], 'bob'));

    await accepted(takeBack([a]));
    const until = hive.head + DAY;
    assert.deepEqual((await item(a)).rental, { renter: 'bob', until_block: until });
    await refused(/already/, takeBack([a]));
    hive.mine(until - 2 - hive.head);
    await refused(/until/, lend([a], 'carol'));
    assert.deepEqual(await borrowed('bob'), [b], 'over in the next block; the other one stays');
    await accepted(lend([a], 'carol'));
    assert.deepEqual([await borrowed('carol'), await borrowed('bob')], [[a], [b]]);
  });

  // ---- Ending a collection ----------------------------------------------------------------------
  await step('Closing the mint is final, but packs already sold still open', async () => {
    await accepted(sdk.buildNftCloseMint({ issuer: 'artist', ...K }));
    await refused(/closed/, sdk.buildNftMint({ sender: 'shop', ...K, items: [{ to: 'bob', type: 1 }] }));
    await refused(/closed/, sdk.buildNftExpand({ issuer: 'artist', ...K, capacity: 30_100, add: 10_000 }));
    await accepted(sdk.buildNftOpen({ sender: 'artist', ...K, ids: [17] }));
  });

  await step('A new owner of the collection earns the royalties; a frozen one earns none', async () => {
    const sale = async (seller, buyer, id) => moved(async () => {
      await accepted(list(seller, [id], '10000'));
      await accepted(lock(buyer, id, '10000'));
      await accepted(...(await payFor(buyer, id)));
    });
    const hand = (issuer, newIssuer) => sdk.buildNftTransferIssuer({ issuer, ...K, newIssuer });
    await accepted(hand('artist', 'studio'));
    await refused(/editor/, sdk.buildNftSetProps({ sender: 'statbot', ...K, items: [{ id: 2, props: 'x' }], authority: 'posting' }));
    assert.deepEqual(await sale('bob', 'carol', 2), { carol: -10_010, bob: 9_400, studio: 500, [FEES]: 110 });
    await accepted(hand('studio', 'null'));
    await refused(/issuer/, hand('studio', 'mallory'));
    assert.deepEqual(await sale('carol', 'bob', 2), { bob: -10_010, carol: 9_900, [FEES]: 110 });
  });

  // ---- A big pack -------------------------------------------------------------------------------
  // Ways this can go wrong: the op outgrows Hive's 8,192 bytes, a node refuses the 300th item or takes a 301st,
  // items past the 100th (the limit in v0.10.1) never come out or come out with other odds than published, or a
  // node that ran v0.10.1 past the switch-on keeps different state after upgrading (the last step).
  await step('A pack can hold 300 different items, and not one more', async () => {
    const C = { symbol: 'CARDS' };
    const [PACK, MAX] = [302, 300];
    await accepted(...sdk.buildNftReserveAndCreate({ issuer: 'artist', ...C, capacity: 10_000, royaltyBps: 0, mutableProps: false, metadata: { name: 'Cards' } }));
    const cards = Array.from({ length: PACK }, (_, i) => ({ name: `Card ${i + 1}`, image: IMAGE }));
    for (let i = 0; i < PACK; i += 20) await accepted(sdk.buildNftAddTypes({ issuer: 'artist', ...C, types: cards.slice(i, i + 20) }));
    const table = Array.from({ length: MAX }, (_, i) => [i + 1, i < 100 ? 1 : 1_000_000 - i]);
    const setPack = sdk.buildNftSetPack({ issuer: 'artist', ...C, type: PACK, items: 10, table });
    const tooMany = structuredClone(setPack);
    tooMany[1].json = JSON.stringify({ ...JSON.parse(setPack[1].json), table: [...table, [MAX + 1, 1]] });
    assert.deepEqual(await block([tooMany]), [[]], 'ignored like any other malformed op');
    await accepted(setPack);
    await accepted(sdk.buildNftMint({ sender: 'artist', ...C, items: Array(10).fill({ to: 'bob', type: PACK }) }));

    const types = [];
    for (let cursor; ;) {
      const page = await node.client.getNftTypes('CARDS', { limit: 200, cursor });
      types.push(...page.types);
      if (!(cursor = page.next_cursor)) break;
    }
    assert.deepEqual(types[PACK - 1].pack, { items: 10, table });
    const ids = Array.from({ length: 10 }, (_, i) => i + 1);
    await accepted(sdk.buildNftOpen({ sender: 'bob', ...C, ids }));
    const { events } = await node.get('/v1/events?kind=nft.pack_opened&limit=10');
    const got = events.map((e) => e.details).sort((a, b) => a.pack_id - b.pack_id).map((d) => d.items.map(([type]) => type));
    assert.deepEqual(got, ids.map((id) => expectedContents(id, hive.head, types, 'CARDS', PACK)));
    const past = got.flat().filter((t) => t > 100);
    assert(Math.max(...past) > 250, 'items near the end of the list come out');
    return `${setPack[1].json.length} bytes; ${past.length} of 100 cards were items past the 100th, up to number ${Math.max(...past)}`;
  });

  // ---- Other nodes ------------------------------------------------------------------------------
  hive.mine(1_000); // past the next checkpoint
  await node.synced();
  const pages = [
    '/v1/tokens', '/v1/nft/collections', '/v1/nft/collections/KNIGHT', '/v1/nft/collections/KNIGHT/types', '/v1/events?limit=100',
    '/v1/nft/collections/KNIGHT/items?limit=200', '/v1/nft/collections/KNIGHT/items?listed=sale',
    '/v1/nft/accounts/bob?role=renter', '/v1/nft/accounts/carol?role=renter',
    ...['alice', 'bob', 'carol', 'artist'].flatMap((a) => [`/v1/nft/accounts/${a}`, `/v1/balances/${a}`]),
  ];
  const everything = async (n) => {
    const { state_root, checkpoint_root, op_count, synced_block } = await n.synced();
    return { state_root, checkpoint_root, op_count, synced_block, pages: await Promise.all(pages.map(n.get)) };
  };
  const mine = await everything(node);

  await step('A node that starts from nothing ends up exactly the same', async () => {
    const fresh = await startNode('fresh', HIVEDEXD, { batch: 37 });
    assert.deepEqual(await everything(fresh), mine);
    await fresh.stop();
    return `${mine.synced_block - FIRST + 1} blocks, state ${mine.state_root.slice(0, 16)}`;
  });

  await step('The node that was upgraded in time went through all of it the same', async () => {
    await punctual.synced();
    assert.deepEqual(await everything(punctual), mine);
    await punctual.stop();
  });

  await step('An operator who upgrades late is corrected automatically', async () => {
    const { state_root } = await old.synced();
    assert.notEqual(state_root, mine.state_root, 'the released version cannot follow the upgrade');
    await old.stop();
    const late = await startNode('late', HIVEDEXD, { dir: 'old' });
    assert.deepEqual(await everything(late), mine);
    assert.match(late.output(), /missed activation/);
    await late.stop();
  });
} catch (e) {
  failure = e;
} finally {
  for (const child of running) child.kill('SIGKILL');
  closeHive();
  rmSync(DATA, { recursive: true, force: true });
}

const verdict = failure ? 'FAILED' : 'PASSED';
writeFileSync(join(OUT, 'summary.md'), [
  `# NFT upgrade on local nodes: ${verdict}`, '',
  `${hive.head - FIRST + 1} blocks, ${hive.count} transactions, ${Math.round((Date.now() - started) / 1000)} s. Node logs are next to this file.`, '',
  '| | Step | Detail |', '| --- | --- | --- |', ...report, '', ...(failure ? ['```text', failure.stack, '```', ''] : []),
].join('\n'));
console.log(`${verdict}: ${join(OUT, 'summary.md')}`);
if (failure) {
  console.error(failure);
  process.exitCode = 1;
}
