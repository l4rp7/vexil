import fs from 'node:fs';
import assert from 'node:assert/strict';

const wasmPath = process.argv[2] || '/tmp/v10_wasm_e2e.wasm';
const bytes = fs.readFileSync(wasmPath);
const { instance } = await WebAssembly.instantiate(bytes);
const { gcd, is_prime, count_primes } = instance.exports;

assert.equal(gcd(1071n, 462n), 21n);
assert.equal(is_prime(97n), 1);
assert.equal(is_prime(99n), 0);
assert.equal(count_primes(100n), 25n);
assert.equal(count_primes(1000n), 168n);

console.log(`WASM E2E OK (${bytes.length} bytes): gcd(1071,462)=21, is_prime(97)=1, count_primes(1000)=168`);
