// BLAKE3 for inputs of up to 1,024 bytes, enough to check pack openings without a dependency.
const IV = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
const ORDER = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const [CHUNK_START, CHUNK_END, ROOT] = [1, 2, 8];
const rotr = (x, n) => (x >>> n) | (x << (32 - n));

function compress(cv, words, length, flags) {
  const v = [...cv, ...IV.slice(0, 4), 0, 0, length, flags];
  const mix = (a, b, c, d, x, y) => {
    v[a] = (v[a] + v[b] + x) | 0; v[d] = rotr(v[d] ^ v[a], 16);
    v[c] = (v[c] + v[d]) | 0; v[b] = rotr(v[b] ^ v[c], 12);
    v[a] = (v[a] + v[b] + y) | 0; v[d] = rotr(v[d] ^ v[a], 8);
    v[c] = (v[c] + v[d]) | 0; v[b] = rotr(v[b] ^ v[c], 7);
  };
  let m = words;
  for (let round = 0; round < 7; round++) {
    mix(0, 4, 8, 12, m[0], m[1]); mix(1, 5, 9, 13, m[2], m[3]); mix(2, 6, 10, 14, m[4], m[5]); mix(3, 7, 11, 15, m[6], m[7]);
    mix(0, 5, 10, 15, m[8], m[9]); mix(1, 6, 11, 12, m[10], m[11]); mix(2, 7, 8, 13, m[12], m[13]); mix(3, 4, 9, 14, m[14], m[15]);
    m = ORDER.map((i) => m[i]);
  }
  return cv.map((_, i) => v[i] ^ v[i + 8]);
}

export function blake3(input) {
  if (input.length > 1024) throw new Error('one chunk only');
  const blocks = Math.max(1, Math.ceil(input.length / 64));
  let cv = IV;
  for (let i = 0; i < blocks; i++) {
    const part = input.subarray(i * 64, i * 64 + 64);
    const padded = Buffer.alloc(64);
    part.copy(padded);
    const last = i === blocks - 1;
    cv = compress(cv, Array.from({ length: 16 }, (_, w) => padded.readUInt32LE(w * 4)), part.length, (i === 0 ? CHUNK_START : 0) | (last ? CHUNK_END | ROOT : 0));
  }
  const out = Buffer.alloc(32);
  cv.forEach((w, i) => out.writeInt32LE(w | 0, i * 4));
  return out;
}
