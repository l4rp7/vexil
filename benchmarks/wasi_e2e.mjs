import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { WASI } from 'node:wasi';

const scriptPath = new URL(import.meta.url).pathname;
const repoRoot = path.resolve(path.dirname(scriptPath), '..');

if (process.argv[2] === '--wasi-child') {
  const wasmPath = process.argv[3];
  const wasi = new WASI({ version: 'preview1', returnOnExit: true });
  const bytes = fs.readFileSync(wasmPath);
  const { instance } = await WebAssembly.instantiate(bytes, {
    wasi_snapshot_preview1: wasi.wasiImport,
  });
  const code = wasi.start(instance);
  process.exit(typeof code === 'number' ? code : 0);
}

function runWasiCapture(wasmPath) {
  const bytes = fs.readFileSync(wasmPath);
  assert.equal(WebAssembly.validate(bytes), true, `WASI wasm must validate: ${wasmPath}`);
  const res = spawnSync(
    process.execPath,
    ['--no-warnings', scriptPath, '--wasi-child', wasmPath],
    { encoding: 'utf-8' }
  );
  if (res.error) throw res.error;
  return {
    stdout: res.stdout,
    stderr: res.stderr,
    status: res.status,
    bytes: bytes.length,
  };
}

function runNativeCapture(binPath) {
  const res = spawnSync(binPath, [], { encoding: 'utf-8' });
  if (res.error) throw res.error;
  return {
    stdout: res.stdout,
    stderr: res.stderr,
    status: res.status,
  };
}

function makeStrHelpers(ex) {
  const dec = new TextDecoder('utf-8');
  const enc = new TextEncoder();
  return {
    readStr(packed) {
      const ptr = Number(packed & 0xffffffffn);
      const len = Number(packed >> 32n);
      return dec.decode(new Uint8Array(ex.memory.buffer, ptr, len));
    },
    writeStr(str) {
      const bytes = enc.encode(str);
      const ptr = ex.__vexil_alloc(bytes.length);
      new Uint8Array(ex.memory.buffer, ptr, bytes.length).set(bytes);
      return (BigInt(bytes.length) << 32n) | BigInt(ptr >>> 0);
    },
  };
}

async function runLegacyV11(standalonePath, wasiPath, nativeExpected) {
  const standaloneBytes = fs.readFileSync(standalonePath);
  assert.equal(WebAssembly.validate(standaloneBytes), true, 'standalone wasm must validate');
  const mod = new WebAssembly.Module(standaloneBytes);
  assert.equal(WebAssembly.Module.imports(mod).length, 0, 'standalone wasm must have zero imports');
  const sInst = await WebAssembly.instantiate(mod);
  const ex = sInst.exports;
  const { readStr, writeStr } = makeStrHelpers(ex);

  const nameArg = writeStr('Vexil');
  const greeted = ex.greet(nameArg, 11n);
  assert.equal(readStr(greeted), 'Hello, Vexil #11');
  assert.equal(ex.measure_len(greeted), 16n);
  assert.equal(ex.has_tag(greeted, writeStr('Vexil')), 1);
  assert.equal(ex.has_tag(greeted, writeStr('Rust')), 0);
  assert.equal(ex.check_label(greeted, writeStr('Hello, Vexil #11')), 1);
  assert.equal(ex.check_label(greeted, writeStr('Other')), 0);
  assert.equal(readStr(ex.slice_word(greeted, 7n, 12n)), 'Vexil');
  assert.equal(readStr(ex.slice_word(greeted, -5n, 5n)), 'Hello');
  assert.equal(readStr(ex.slice_word(greeted, 10n, 999n)), 'il #11');
  assert.equal(readStr(ex.format_num(0n)), '0');
  assert.equal(readStr(ex.format_num(-42n)), '-42');
  assert.equal(readStr(ex.format_num(-9223372036854775808n)), '-9223372036854775808');
  assert.equal(ex.repeat_grow(15n), 98304n);
  assert.ok(ex.memory.buffer.byteLength >= 131072, 'linear memory should have grown past 1 page');

  const wasiRes = runWasiCapture(wasiPath);
  assert.equal(wasiRes.status, 0);
  const expectedStdout = nativeExpected ?? 'Hello, Vexil #11\nVexil\n-42\n0\n16\n';
  assert.equal(
    wasiRes.stdout,
    expectedStdout,
    `WASI stdout mismatch:\ngot: ${JSON.stringify(wasiRes.stdout)}\nexp: ${JSON.stringify(expectedStdout)}`
  );

  console.log(
    `WASM+WASI Strings E2E OK (standalone=${standaloneBytes.length} B, wasi=${wasiRes.bytes} B, memory.grow=${ex.memory.buffer.byteLength} B, stdout parity=exact)`
  );
}

async function runRc1Suite(vexilBin) {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'vexil_rc1_wasi_'));
  try {
    const v12Src = path.join(repoRoot, 'examples', 'v12_wasm_wasi_rc1.vxl');
    const standalonePath = path.join(tmpDir, 'v12_standalone.wasm');
    const wasiPath = path.join(tmpDir, 'v12_wasi.wasm');
    const nativePath = path.join(tmpDir, 'v12_native');

    execFileSync(vexilBin, ['build', v12Src, '--target', 'wasm', '-o', standalonePath]);
    execFileSync(vexilBin, ['build', v12Src, '--target', 'wasi', '-o', wasiPath]);
    execFileSync(vexilBin, ['build', v12Src, '-o', nativePath]);

    // 1. Standalone zero-import WASM verification (f64, structs, nested structs, enums, memory.grow)
    const standaloneBytes = fs.readFileSync(standalonePath);
    assert.equal(WebAssembly.validate(standaloneBytes), true, 'v12 standalone wasm must validate');
    const sMod = new WebAssembly.Module(standaloneBytes);
    assert.equal(
      WebAssembly.Module.imports(sMod).length,
      0,
      'v12 standalone wasm must have ZERO imports'
    );
    const sInst = await WebAssembly.instantiate(sMod);
    const ex = sInst.exports;
    const { readStr, writeStr } = makeStrHelpers(ex);

    // f64 arithmetic, negation, comparisons, casts, float_to_str
    assert.equal(ex.f64_ops(5.0, 3.0), -8.0);
    assert.equal(ex.f64_ops(2.5, -1.5), -2.0);
    assert.equal(ex.f64_cmp_mask(1.5, 2.5), 14n); // !=(2) + <(4) + <=(8)
    assert.equal(ex.f64_cmp_mask(2.5, 2.5), 41n); // ==(1) + <=(8) + >=(32)
    assert.equal(ex.f64_cmp_mask(3.5, 2.5), 50n); // !=(2) + >(16) + >=(32)
    assert.equal(ex.f64_cmp_mask(NaN, NaN), 2n);  // only != is true for NaN
    assert.equal(ex.cast_roundtrip(15n, 2.5), 37n);
    assert.equal(ex.trunc_float(3.7), 3n);
    assert.equal(ex.trunc_float(-3.7), -3n);
    assert.equal(ex.trunc_float(NaN), 0n);
    assert.equal(ex.trunc_float(1e30), 9223372036854775807n);
    assert.equal(ex.trunc_float(-1e30), -9223372036854775808n);
    assert.equal(readStr(ex.fmt_float(0.0)), '0');
    assert.equal(readStr(ex.fmt_float(-0.0)), '-0');
    assert.equal(readStr(ex.fmt_float(42.0)), '42');
    assert.equal(readStr(ex.fmt_float(-2.5)), '-2.5');
    assert.equal(readStr(ex.fmt_float(0.125)), '0.125');
    assert.equal(readStr(ex.fmt_float(0.000125)), '0.000125');
    assert.equal(readStr(ex.fmt_float(3.14)), '3.14');
    assert.equal(readStr(ex.fmt_float(1e16)), '10000000000000000');
    assert.equal(readStr(ex.fmt_float(1e17)), '1e+17');
    assert.equal(readStr(ex.fmt_float(2.5e20)), '2.5e+20');
    assert.equal(readStr(ex.fmt_float(Infinity)), 'inf');
    assert.equal(readStr(ex.fmt_float(-Infinity)), '-inf');
    assert.equal(readStr(ex.fmt_float(NaN)), 'nan');

    // Structs, nested structs, 8-byte aligned DataView ABI, and enums + match
    const bodyPtr = ex.make_body(12.75, -2.5, writeStr('orb'), 1, 7n, 2); // Axis::Z = 2
    assert.equal(bodyPtr % 8, 0, 'struct pointer must be 8-byte aligned');
    assert.ok(bodyPtr >= 128, 'struct pointer must be non-zero above static base');
    const dv = new DataView(ex.memory.buffer);
    const posPtr = dv.getInt32(bodyPtr + 0, true);
    assert.equal(posPtr % 8, 0, 'nested Vec2 pointer must be 8-byte aligned');
    assert.equal(dv.getFloat64(posPtr + 0, true), 12.75);
    assert.equal(dv.getFloat64(posPtr + 8, true), -2.5);
    assert.equal(readStr(dv.getBigUint64(bodyPtr + 8, true)), 'orb');
    assert.equal(dv.getInt32(bodyPtr + 16, true), 1);
    assert.equal(dv.getBigInt64(bodyPtr + 24, true), 7n);
    assert.equal(dv.getInt32(bodyPtr + 32, true), 2);
    assert.equal(ex.body_axis_coord(bodyPtr), 10.25);
    assert.equal(readStr(ex.body_summary(bodyPtr)), 'orb:10.25#7');

    // Short-circuit and/or + lexical scoped shadowing
    assert.equal(ex.safe_div_gt(10n, 0n, 1n), 0);
    assert.equal(ex.safe_div_gt(10n, 2n, 4n), 1);
    assert.equal(ex.short_or_zero(1, 0n), 1);
    assert.equal(ex.shadow_branch(1), 7n);
    assert.equal(ex.shadow_branch(0), 99n);

    // Hardened __vexil_alloc rejects negative size
    assert.throws(() => ex.__vexil_alloc(-1), WebAssembly.RuntimeError);

    // memory.grow past 128 KiB while keeping live struct intact
    assert.equal(ex.grow_and_keep(bodyPtr, 15n), 10.25);
    assert.ok(ex.memory.buffer.byteLength >= 131072, 'memory.grow should exceed 128 KiB');

    // 2. WASI vs Native C11 byte-for-byte parity on stdout, stderr, and exit code 0
    const wasiMain = runWasiCapture(wasiPath);
    const nativeMain = runNativeCapture(nativePath);
    assert.equal(wasiMain.status, 0);
    assert.equal(nativeMain.status, 0);
    assert.equal(wasiMain.stdout, nativeMain.stdout, 'v12 stdout must match native C11 byte-for-byte');
    assert.equal(wasiMain.stderr, nativeMain.stderr, 'v12 stderr must match native C11 byte-for-byte');
    assert.equal(wasiMain.stderr, 'stderr:rc1-ok\n');

    // 3. Exit code 42 parity (`fn main() @[io] -> int`)
    const exitSrc = path.join(tmpDir, 'exit42.vxl');
    fs.writeFileSync(
      exitSrc,
      [
        'mod exit42;',
        'fn main() @[io] -> int {',
        '  println("leaving");',
        '  eprintln("code=42");',
        '  return 42;',
        '}',
      ].join('\n')
    );
    const exitWasiPath = path.join(tmpDir, 'exit42.wasm');
    const exitNativePath = path.join(tmpDir, 'exit42_native');
    execFileSync(vexilBin, ['build', exitSrc, '--target', 'wasi', '-o', exitWasiPath]);
    execFileSync(vexilBin, ['build', exitSrc, '-o', exitNativePath]);
    const wasi42 = runWasiCapture(exitWasiPath);
    const native42 = runNativeCapture(exitNativePath);
    assert.equal(wasi42.status, 42);
    assert.equal(native42.status, 42);
    assert.equal(wasi42.stdout, native42.stdout);
    assert.equal(wasi42.stderr, native42.stderr);

    // 4. Failing assert(false) parity (exit code 1 + stderr "VEXIL ASSERTION FAILED\n")
    const assertSrc = path.join(tmpDir, 'assert_fail.vxl');
    fs.writeFileSync(
      assertSrc,
      [
        'mod assert_fail;',
        'fn main() @[io] -> void {',
        '  println("before");',
        '  assert(1 == 2);',
        '  println("after");',
        '}',
      ].join('\n')
    );
    const assertWasiPath = path.join(tmpDir, 'assert_fail.wasm');
    const assertNativePath = path.join(tmpDir, 'assert_fail_native');
    execFileSync(vexilBin, ['build', assertSrc, '--target', 'wasi', '-o', assertWasiPath]);
    execFileSync(vexilBin, ['build', assertSrc, '-o', assertNativePath]);
    const wasiAssert = runWasiCapture(assertWasiPath);
    const nativeAssert = runNativeCapture(assertNativePath);
    assert.equal(wasiAssert.status, 1);
    assert.equal(nativeAssert.status, 1);
    assert.equal(wasiAssert.stderr, 'VEXIL ASSERTION FAILED\n');
    assert.equal(wasiAssert.stderr, nativeAssert.stderr);
    assert.equal(wasiAssert.stdout, 'before\n');

    console.log(
      `WASM+WASI v1.0.0-rc1 E2E OK (standalone=${standaloneBytes.length} B [0 imports], wasi=${wasiMain.bytes} B, memory.grow=${ex.memory.buffer.byteLength} B, stdout/stderr/exit(0,42,1) C11 parity=exact)`
    );
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

if (process.argv[2] === '--rc1') {
  const vexilBin =
    process.argv[3] ||
    path.join(process.env.CARGO_TARGET_DIR || '/tmp/vexil_target', 'debug', 'vexil');
  await runRc1Suite(vexilBin);
} else {
  const standalonePath = process.argv[2] || '/tmp/v11_standalone.wasm';
  const wasiPath = process.argv[3] || '/tmp/v11_wasi.wasm';
  const nativeExpected = process.argv[4] || null;
  await runLegacyV11(standalonePath, wasiPath, nativeExpected);
}
