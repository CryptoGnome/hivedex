// A stand-in for Hive on this computer: it answers the two calls a HiveDEX node makes, holds HIVE and HBD
// balances, and refuses what Hive itself would refuse. Blocks are made only when asked for, and everything is
// deterministic, so a run can be repeated exactly. Signatures are not checked.
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';

const hash = (...parts) => createHash('sha256').update(JSON.stringify(parts)).digest('hex');
const MAX_CUSTOM_JSON_PER_ACCOUNT_AND_BLOCK = 5;

export class LocalHive {
  constructor({ firstBlock, accounts }) {
    this.first = firstBlock;
    this.head = firstBlock - 1;
    this.blocks = new Map();
    this.pending = [];
    this.count = 0;
    this.balances = new Map(Object.entries(accounts).map(([name, hive]) => [name, { HIVE: hive, HBD: hive }]));
  }

  hive(account) {
    return this.balances.get(account).HIVE;
  }

  /** Hive's clock: when the last block was made. */
  now() {
    return Date.parse(`${this.blocks.get(this.head).timestamp}Z`);
  }

  /** Queue a transaction for the next block, or throw if Hive would refuse it. Returns its id: `id`, or a made-up one. */
  broadcast(ops, id = hash('tx', this.count++, ops).slice(0, 40)) {
    if (!ops.length) throw new Error('hive: empty transaction');
    const after = structuredClone(this.balances);
    const customJson = this.pending.flatMap((tx) => tx.operations).concat(ops).filter(([kind]) => kind === 'custom_json');
    const keys = new Set();
    for (const [kind, op] of ops) {
      if (kind === 'transfer') {
        const [, whole, part, asset] = /^(\d+)\.(\d{3}) (HIVE|HBD)$/.exec(op.amount) ?? [];
        const raw = Number(whole + part);
        if (!asset || raw <= 0) throw new Error(`hive: bad amount ${op.amount}`);
        if (!after.has(op.from) || !after.has(op.to)) throw new Error(`hive: unknown account in ${op.from} -> ${op.to}`);
        if (after.get(op.from)[asset] < raw) throw new Error(`hive: ${op.from} does not have ${op.amount}`);
        if (Buffer.byteLength(op.memo) > 2048) throw new Error('hive: memo too long');
        after.get(op.from)[asset] -= raw;
        after.get(op.to)[asset] += raw;
        keys.add('active');
      } else if (kind === 'custom_json') {
        const signers = [...op.required_auths, ...op.required_posting_auths];
        if (!signers.length || op.id.length > 32) throw new Error('hive: custom_json needs a signer and a short id');
        if (Buffer.byteLength(op.json) > 8192) throw new Error('hive: custom_json too long');
        JSON.parse(op.json);
        for (const s of signers) {
          if (!after.has(s)) throw new Error(`hive: unknown account ${s}`);
          const n = customJson.filter(([, o]) => [...o.required_auths, ...o.required_posting_auths].includes(s)).length;
          if (n > MAX_CUSTOM_JSON_PER_ACCOUNT_AND_BLOCK) throw new Error(`hive: more than 5 custom_json by ${s} in one block`);
        }
        if (op.required_auths.length) keys.add('active');
        if (op.required_posting_auths.length) keys.add('posting');
      } else throw new Error(`hive: unsupported op ${kind}`);
    }
    if (keys.size > 1) throw new Error('hive: Posting and Active operations cannot share a transaction');
    this.balances = after;
    this.pending.push({ id, operations: structuredClone(ops) });
    return id;
  }

  /** Make `n` blocks. Everything queued goes into the first one. */
  mine(n = 1) {
    for (let i = 0; i < n; i++) {
      const num = this.head + 1;
      const previous = this.blocks.get(this.head)?.block_id ?? (num - 1).toString(16).padStart(8, '0') + '0'.repeat(32);
      this.blocks.set(num, {
        previous,
        timestamp: new Date(Date.UTC(2027, 0, 1) + (num - this.first) * 3000).toISOString().slice(0, 19),
        witness: 'local',
        block_id: num.toString(16).padStart(8, '0') + hash(previous, this.pending).slice(0, 32),
        transactions: this.pending.map(({ operations }) => ({ operations })),
        transaction_ids: this.pending.map(({ id }) => id),
      });
      this.pending = [];
      this.head = num;
    }
  }

  answer(method, params) {
    if (method === 'condenser_api.get_dynamic_global_properties') {
      const { block_id, timestamp } = this.blocks.get(this.head);
      return { head_block_number: this.head, head_block_id: block_id, last_irreversible_block_num: this.head, time: timestamp };
    }
    if (method === 'block_api.get_block_range') {
      const from = params.starting_block_num;
      const nums = Array.from({ length: params.count }, (_, i) => from + i).filter((n) => this.blocks.has(n));
      return { blocks: nums.map((n) => this.blocks.get(n)) };
    }
    throw new Error(`unsupported method ${method}`);
  }

  listen() {
    const server = createServer((req, res) => {
      let body = '';
      req.on('data', (d) => (body += d)).on('end', () => {
        const { id, method, params } = JSON.parse(body);
        res.setHeader('content-type', 'application/json');
        res.end(JSON.stringify({ jsonrpc: '2.0', id, result: this.answer(method, params) }));
      });
    });
    return new Promise((done) =>
      server.listen(0, '127.0.0.1', () => done({ url: `http://127.0.0.1:${server.address().port}`, close: () => server.close() })),
    );
  }
}
