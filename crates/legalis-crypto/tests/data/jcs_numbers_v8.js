// Deterministic PRNG (xorshift64*) so the corpus is reproducible.
let s = 0x9E3779B97F4A7C15n;
function next() { s ^= s >> 12n; s ^= (s << 25n) & 0xFFFFFFFFFFFFFFFFn; s ^= s >> 27n; return (s * 0x2545F4914F6CDD1Dn) & 0xFFFFFFFFFFFFFFFFn; }
const buf = new BigUint64Array(1); const f = new Float64Array(buf.buffer);
const out = [];
function emit(bits) { buf[0] = bits; const v = f[0]; if (!Number.isFinite(v)) return; out.push(bits.toString(16).padStart(16,'0') + ' ' + JSON.stringify(v)); }
for (let i = 0; i < 1500; i++) emit(next());                       // uniform bit patterns
for (let i = 0; i < 500; i++) { const e = BigInt(Number(next() % 120n) + 960); emit((e << 52n) | (next() & 0xFFFFFFFFFFFFFn) | ((next() & 1n) << 63n)); } // |x| in ~[1e-19, 1e24]
for (let i = 0; i < 300; i++) { buf[0]=0n; f[0] = Number(next() % 100000000n) / 10 ** Number(next() % 12n); emit(buf[0]); } // short decimals
for (let i = 0; i < 200; i++) { emit(next() & 0x000FFFFFFFFFFFFFn); } // subnormals
console.log(out.join('\n'));
