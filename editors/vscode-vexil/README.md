# Vexil for VS Code (`vexil-lang`)

Zero-dependency VS Code language extension for [Vexil](../../README.md) (`.vxl`) with TextMate syntax highlighting, code snippets, and built-in `vexild` LSP 3.17 integration over JSON-RPC stdio.

## Features

- **Syntax Highlighting**: Full TextMate grammar for Vexil's 1-token lexicon, primitive and generic types (`int`, `uint`, `float`, `bool`, `str`, `void`, `List`, `Map`, `Option`, `Result`), effect annotations (`@[io, net, fs, dom, rand, clock]`), v0.3–v0.5 builtins, `?` propagation operator, hex colors, and Spatial UI tokens.
- **Zero-Dependency LSP Client**: Spawns `vexild` directly over stdio for live diagnostics, hover, completions, document symbols, and formatting—no `npm install` required.
- **Built-in Commands**:
  - `Vexil: Check Oracle JSON` (`vexil.checkOracleJson`) — runs `vexil/oracleCheck` via `vexild` (falling back to `vexil check <file> --json`).
  - `Vexil: UI Render Diff` (`vexil.uiRenderDiff`) — runs `vexil ui <file> --diff-json` for Spatial UI layout/WCAG diff output.
  - `Vexil: Restart Language Server` (`vexil.restartServer`) — restarts the `vexild` process.
- **Snippets**: `fn`, `fn-io`, `enum-match`, `result-try`, `ui-dual-theme`, `test`, and `contract`.

## Prerequisites

Ensure `vexild` (and optionally `vexil`) are built and available on your `PATH`, or point `vexil.serverPath` / `vexil.cliPath` to their compiled binaries:

```bash
cargo build --release -p vexil_lsp -p vexil_cli
```

## Local Install & Development

### Option 1: Symlink into VS Code extensions
```bash
ln -s "$(pwd)/editors/vscode-vexil" ~/.vscode/extensions/vexil-lang-0.5.0
```
Reload VS Code (`Developer: Reload Window`) and open any `.vxl` file.

### Option 2: Run in Extension Development Host
Open `editors/vscode-vexil` in VS Code and press `F5`.

### Option 3: Package a `.vsix`
```bash
cd editors/vscode-vexil
npx @vscode/vsce package
code --install-extension vexil-lang-0.5.0.vsix
```

## Settings

| Setting | Default | Description |
| :--- | :--- | :--- |
| `vexil.serverPath` | `"vexild"` | Path to the `vexild` LSP server binary |
| `vexil.cliPath` | `"vexil"` | Path to the `vexil` CLI binary |
| `vexil.trace.server` | `"off"` | JSON-RPC trace verbosity (`off`, `messages`, `verbose`) |
