# Vexil v2.1.0 & VexilReel — Mainstream Launch Playbook

**Author**: Shlok Bendkule (`ORCID 0009-0004-8376-4387` · `github.com/l4rp7/vexil`)  
**Release**: Vexil `v2.1.0` (Zero third-party Rust crates · MSRV `rustc 1.63.0` · `174/174` tests · ASan+UBSan clean · Polymorphic Wasm 1.0 validator)

---

## 1. Verified Technical Receipts (Zero-Hype, 100% Reproducible)

Every claim in launch posts maps directly to a reproducible command in this repository:

| Metric | Verified Result | Reproduction Command |
|---|---|---|
| Rust crate dependencies | **0 third-party crates** (all 13 workspace crates pure `std`) | `grep -rn "crates.io" crates/*/Cargo.toml` |
| Standalone Browser WASM | **2,698 bytes (2.63 KB)**, **0 JS imports**, zero-copy RGBA framebuffer | `vexil build examples/vexilreel/vexilreel_wasm.vxl --target wasm` |
| WASM Frame Throughput | **245.9 FPS** @ `320×180` (30 frames in `121.99 ms`, Node 18 V8) | `node -e ...` on `vexilreel_wasm.vxl.wasm` |
| Native C11 `-O3` Renderer | **322.6 FPS** @ `320×180` (30 PPM P6 frames in `93 ms` + 1.0s 22.05 kHz PCM WAV in `2 ms`) | `vexil build examples/vexilreel/vexilreel_native.vxl --target c && gcc -O3 ... -lm` |
| Cross-Target Pixel Parity | Bit-identical Frame-0 center pixel (`4294868385`) across Native C11 & Browser WASM | Compare `VEXILREEL_F0_CENTER` vs `WASM_F0_CENTER` |
| Memory Safety (Native C11) | **0 errors** under GCC `-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined` | Compile `vexilreel_native.vxl.c` with ASan+UBSan |
| Formal Contract Proof | **8/8 contracts statically proven** (`vexil.proof_cert.v1`, `cert_hash: 22aa7e364e726f02`) | `vexil verify examples/vexilreel/reel_kernel.vxl --cert-json` |

> **Honest Scope Note**: `vexil verify --cert-json` statically proves the pure-`int` safety kernel in `examples/vexilreel/reel_kernel.vxl` (`clamp_u8`, `pixel_index`, `pack_rgba`, `safe_stride`, division safety). Floating-point shader loops and PCM audio synthesis in `vexilreel_wasm.vxl` and `vexilreel_native.vxl` are runtime bounds-checked (WASM traps on `fb < 128 || idx < 0`; C11 checks handle/bounds and passes ASan+UBSan).

---

## 2. Show HN Launch

- **Title**: `Show HN: Vexil – Zero-dep language compiling to 2.6 KB WASM and native C11`
- **Opening Comment (3-line hook)**:
  > I built Vexil, an AI-native systems language whose entire 13-crate compiler, polymorphic WebAssembly 1.0 validator, MCP server, and LSP have zero third-party Rust dependencies (MSRV `rustc 1.63.0`).
  >
  > To stress-test v2.1.0, I built **VexilReel**: one procedural shader codebase compiles to a **2,698-byte zero-import Browser WASM module** driving an HTML5 `<canvas>` via zero-copy linear memory (245.9 FPS in Node 18 V8) and to **native C11 `-O3`** rendering 30 PPM frames + a synthesized 22.05 kHz WAV soundtrack in 93 ms (322.6 FPS, ASan+UBSan clean, bit-identical center pixel `4294868385`).
  >
  > Live offline HTML5 player: `examples/vexilreel/vexilreel_player.html` (also hosted on `https://l4rp7.github.io/vexil/`). Repo: `https://github.com/l4rp7/vexil`.

---

## 3. X / Twitter 4-Post Launch Thread (`l4rp7.github.io/vexil/` Funnel)

1. **Post 1 (Visual Hook + Size Receipt)**: Attach a 10-second screen recording of `vexilreel_player.html` switching across *Orbital Plasma*, *Interference Tunnel*, and *Cyber Horizon*. Caption: *"This 3-scene real-time shader engine is 2,698 bytes of WebAssembly with ZERO JS imports—compiled from Vexil v2.1.0 (0 third-party Rust crates)."*
2. **Post 2 (Dual-Target Bit-Parity Proof)**: Side-by-side terminal screenshot showing `WASM_F0_CENTER=4294868385` (`245.9 FPS`) and `VEXILREEL_F0_CENTER=4294868385` (`322.6 FPS` Native C11 `-O3` + synthesized 44.1 KB WAV in `2 ms`).
3. **Post 3 (Verification + Hardening)**: Screenshot of `vexil verify examples/vexilreel/reel_kernel.vxl --cert-json` (`8/8 proven`, `cert_hash: 22aa7e364e726f02`) + GCC ASan/UBSan clean output + polymorphic Wasm 1.0 operand-stack validator.
4. **Post 4 (Interactive CTA + AI Agent Hook)**: Link to `https://l4rp7.github.io/vexil/` (live 2.6 KB WASM demo) + `https://github.com/l4rp7/vexil` + 1-line MCP setup (`vexil mcp`) for Claude Code / Cursor / Gemini CLI.

---

## 4. Target Developer Communities & AI-Agent Distribution

1. **`r/rust`**: Lead with zero-dependency engineering (`0` crates across 13 workspace crates, MSRV `rustc 1.63.0`, polymorphic Wasm 1.0 stack validator, `174/174` tests under `-D warnings`).
2. **`r/ProgrammingLanguages` & `r/WebAssembly`**: Lead with the pure-WASM 13th-order Horner `sin`/`cos` (zero JS imports), zero-copy RGBA linear-memory framebuffer (`2,698` bytes), mockable `@[clock]`/`@[fs]` effects, and `vexil.proof_cert.v1` certificates.
3. **AI Coding Agent Ecosystem (MCP / Skills)**: Bundle `skill/SKILL.md` + `vexil mcp` (`vexil_check`, `vexil_verify`, `vexil_repair`, `vexil_run`, `vexil_build_wasm`) so agents can author, auto-repair, formally verify integer kernels, and compile `<3 KB` interactive HTML5 WASM widgets in a single tool loop.
