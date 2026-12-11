'use strict';

const vscode = require('vscode');
const cp = require('child_process');
const path = require('path');

/**
 * Zero-dependency LSP 3.17 JSON-RPC stdio client for `vexild`.
 */
class VexilLspClient {
  constructor(outputChannel, diagnostics) {
    this.output = outputChannel;
    this.diagnostics = diagnostics;
    this.proc = null;
    this.nextId = 1;
    this.pending = new Map();
    this.buffer = Buffer.alloc(0);
    this.ready = false;
    this.disposed = false;
  }

  getServerPath() {
    const cfg = vscode.workspace.getConfiguration('vexil');
    return cfg.get('serverPath', 'vexild') || 'vexild';
  }

  getTraceLevel() {
    const cfg = vscode.workspace.getConfiguration('vexil');
    return cfg.get('trace.server', 'off');
  }

  log(msg) {
    this.output.appendLine(`[vexild] ${msg}`);
  }

  trace(direction, payload) {
    const level = this.getTraceLevel();
    if (level === 'off') return;
    if (level === 'messages') {
      const label = payload.method || `response#${payload.id}`;
      this.output.appendLine(`[trace ${direction}] ${label}`);
    } else {
      this.output.appendLine(`[trace ${direction}] ${JSON.stringify(payload)}`);
    }
  }

  async start() {
    await this.stop();
    const serverPath = this.getServerPath();
    const cwd =
      vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders.length > 0
        ? vscode.workspace.workspaceFolders[0].uri.fsPath
        : undefined;

    this.log(`Starting language server: ${serverPath}`);

    try {
      this.proc = cp.spawn(serverPath, [], {
        cwd,
        stdio: ['pipe', 'pipe', 'pipe']
      });
    } catch (err) {
      this.log(`Failed to spawn ${serverPath}: ${err.message}`);
      vscode.window.showWarningMessage(
        `Vexil: could not start "${serverPath}". Check "vexil.serverPath" in settings.`
      );
      return false;
    }

    this.buffer = Buffer.alloc(0);

    this.proc.stdout.on('data', (chunk) => this.onData(chunk));
    this.proc.stderr.on('data', (chunk) => {
      const text = chunk.toString('utf8').trim();
      if (text) this.log(`stderr: ${text}`);
    });
    this.proc.on('error', (err) => {
      this.ready = false;
      this.log(`Process error: ${err.message}`);
      this.rejectAllPending(err);
    });
    this.proc.on('exit', (code, signal) => {
      this.ready = false;
      this.log(`Server exited (code=${code}, signal=${signal})`);
      this.rejectAllPending(new Error(`vexild exited (code=${code})`));
    });

    const rootUri = cwd ? vscode.Uri.file(cwd).toString() : null;
    try {
      await this.sendRequest('initialize', {
        processId: process.pid,
        rootUri,
        capabilities: {
          textDocument: {
            synchronization: {
              didSave: true,
              willSave: false,
              willSaveWaitUntil: false
            },
            hover: { contentFormat: ['markdown', 'plaintext'] },
            completion: {
              completionItem: { snippetSupport: false }
            },
            publishDiagnostics: {}
          }
        },
        clientInfo: {
          name: 'vscode-vexil',
          version: '1.0.0-rc1'
        }
      });
      this.sendNotification('initialized', {});
      this.ready = true;
      this.log('Language server initialized.');

      for (const doc of vscode.workspace.textDocuments) {
        if (doc.languageId === 'vexil') {
          this.didOpen(doc);
        }
      }
      return true;
    } catch (err) {
      this.log(`Initialization failed: ${err.message}`);
      return false;
    }
  }

  async stop() {
    this.ready = false;
    if (!this.proc) return;
    const proc = this.proc;
    this.proc = null;

    try {
      this.sendRaw({ jsonrpc: '2.0', id: this.nextId++, method: 'shutdown', params: null }, proc);
      this.sendRaw({ jsonrpc: '2.0', method: 'exit', params: null }, proc);
    } catch (_) {
      // Ignore write errors on closing pipes.
    }

    this.rejectAllPending(new Error('vexild stopped'));

    setTimeout(() => {
      if (!proc.killed) {
        try {
          proc.kill();
        } catch (_) {
          // Ignore kill errors.
        }
      }
    }, 500);
  }

  rejectAllPending(err) {
    for (const [, entry] of this.pending) {
      entry.reject(err);
    }
    this.pending.clear();
  }

  sendRaw(payload, targetProc = this.proc) {
    if (!targetProc || !targetProc.stdin || !targetProc.stdin.writable) {
      throw new Error('vexild stdin is not writable');
    }
    const json = JSON.stringify(payload);
    const bytes = Buffer.byteLength(json, 'utf8');
    const frame = `Content-Length: ${bytes}\r\n\r\n${json}`;
    this.trace('->', payload);
    targetProc.stdin.write(frame, 'utf8');
  }

  sendRequest(method, params) {
    return new Promise((resolve, reject) => {
      if (!this.proc) {
        reject(new Error('vexild is not running'));
        return;
      }
      const id = this.nextId++;
      this.pending.set(id, { resolve, reject });
      try {
        this.sendRaw({ jsonrpc: '2.0', id, method, params });
      } catch (err) {
        this.pending.delete(id);
        reject(err);
      }
    });
  }

  sendNotification(method, params) {
    if (!this.proc) return;
    try {
      this.sendRaw({ jsonrpc: '2.0', method, params });
    } catch (err) {
      this.log(`Notification ${method} failed: ${err.message}`);
    }
  }

  onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    while (true) {
      const sepIdx = this.buffer.indexOf('\r\n\r\n');
      if (sepIdx === -1) break;

      const headerStr = this.buffer.slice(0, sepIdx).toString('ascii');
      const match = /Content-Length:\s*(\d+)/i.exec(headerStr);
      if (!match) {
        this.log(`Malformed LSP header: ${headerStr}`);
        this.buffer = this.buffer.slice(sepIdx + 4);
        continue;
      }

      const contentLength = parseInt(match[1], 10);
      const totalLen = sepIdx + 4 + contentLength;
      if (this.buffer.length < totalLen) break;

      const body = this.buffer.slice(sepIdx + 4, totalLen).toString('utf8');
      this.buffer = this.buffer.slice(totalLen);

      try {
        const msg = JSON.parse(body);
        this.trace('<-', msg);
        this.handleMessage(msg);
      } catch (err) {
        this.log(`Failed to parse LSP JSON: ${err.message}`);
      }
    }
  }

  handleMessage(msg) {
    if (typeof msg.id !== 'undefined' && !msg.method) {
      const pending = this.pending.get(msg.id);
      if (!pending) return;
      this.pending.delete(msg.id);
      if (msg.error) {
        pending.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
      } else {
        pending.resolve(msg.result);
      }
      return;
    }

    if (msg.method === 'textDocument/publishDiagnostics' && msg.params) {
      this.handlePublishDiagnostics(msg.params);
    }
  }

  handlePublishDiagnostics(params) {
    if (!params.uri) return;
    const uri = vscode.Uri.parse(params.uri);
    const items = (params.diagnostics || []).map((d) => {
      const range = lspRangeToVscode(d.range);
      const severity = lspSeverityToVscode(d.severity);
      const diag = new vscode.Diagnostic(range, d.message || 'Vexil diagnostic', severity);
      if (d.code !== undefined) diag.code = d.code;
      diag.source = d.source || 'vexild';
      return diag;
    });
    this.diagnostics.set(uri, items);
  }

  didOpen(doc) {
    if (!this.ready) return;
    this.sendNotification('textDocument/didOpen', {
      textDocument: {
        uri: doc.uri.toString(),
        languageId: 'vexil',
        version: doc.version,
        text: doc.getText()
      }
    });
  }

  didChange(doc) {
    if (!this.ready) return;
    this.sendNotification('textDocument/didChange', {
      textDocument: {
        uri: doc.uri.toString(),
        version: doc.version
      },
      contentChanges: [{ text: doc.getText() }]
    });
  }

  didClose(doc) {
    this.diagnostics.delete(doc.uri);
    if (!this.ready) return;
    this.sendNotification('textDocument/didClose', {
      textDocument: {
        uri: doc.uri.toString()
      }
    });
  }
}

function lspRangeToVscode(range) {
  if (!range || !range.start || !range.end) {
    return new vscode.Range(0, 0, 0, 0);
  }
  return new vscode.Range(
    new vscode.Position(range.start.line || 0, range.start.character || 0),
    new vscode.Position(range.end.line || 0, range.end.character || 0)
  );
}

function lspSeverityToVscode(sev) {
  switch (sev) {
    case 1:
      return vscode.DiagnosticSeverity.Error;
    case 2:
      return vscode.DiagnosticSeverity.Warning;
    case 3:
      return vscode.DiagnosticSeverity.Information;
    case 4:
      return vscode.DiagnosticSeverity.Hint;
    default:
      return vscode.DiagnosticSeverity.Error;
  }
}

function runCli(args, cwd) {
  const cfg = vscode.workspace.getConfiguration('vexil');
  const cliPath = cfg.get('cliPath', 'vexil') || 'vexil';
  return new Promise((resolve, reject) => {
    cp.execFile(cliPath, args, { cwd, maxBuffer: 10 * 1024 * 1024 }, (err, stdout, stderr) => {
      if (err && !stdout && !stderr) {
        reject(err);
        return;
      }
      resolve({
        code: err && typeof err.code === 'number' ? err.code : 0,
        stdout: stdout || '',
        stderr: stderr || ''
      });
    });
  });
}

function getActiveVexilDocument() {
  const editor = vscode.window.activeTextEditor;
  if (!editor) {
    vscode.window.showWarningMessage('Vexil: open a .vxl file first.');
    return null;
  }
  const doc = editor.document;
  if (doc.languageId !== 'vexil' && !doc.fileName.endsWith('.vxl')) {
    vscode.window.showWarningMessage('Vexil: active file is not a .vxl file.');
    return null;
  }
  return doc;
}

let client = null;

function activate(context) {
  const outputChannel = vscode.window.createOutputChannel('Vexil');
  const oracleChannel = vscode.window.createOutputChannel('Vexil Oracle');
  const diagnostics = vscode.languages.createDiagnosticCollection('vexil');

  client = new VexilLspClient(outputChannel, diagnostics);
  client.start();

  context.subscriptions.push(outputChannel, oracleChannel, diagnostics);

  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument((doc) => {
      if (doc.languageId === 'vexil' && client) client.didOpen(doc);
    }),
    vscode.workspace.onDidChangeTextDocument((e) => {
      if (e.document.languageId === 'vexil' && client) client.didChange(e.document);
    }),
    vscode.workspace.onDidCloseTextDocument((doc) => {
      if (doc.languageId === 'vexil' && client) client.didClose(doc);
    }),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration('vexil.serverPath') && client) {
        client.start();
      }
    })
  );

  const selector = { language: 'vexil', scheme: 'file' };

  context.subscriptions.push(
    vscode.languages.registerHoverProvider(selector, {
      async provideHover(doc, pos) {
        if (!client || !client.ready) return null;
        try {
          const res = await client.sendRequest('textDocument/hover', {
            textDocument: { uri: doc.uri.toString() },
            position: { line: pos.line, character: pos.character }
          });
          if (!res || !res.contents) return null;
          const text =
            typeof res.contents === 'string'
              ? res.contents
              : res.contents.value || JSON.stringify(res.contents);
          const md = new vscode.MarkdownString(text);
          return new vscode.Hover(md, res.range ? lspRangeToVscode(res.range) : undefined);
        } catch (_) {
          return null;
        }
      }
    }),
    vscode.languages.registerCompletionItemProvider(selector, {
      async provideCompletionItems(doc, pos) {
        if (!client || !client.ready) return [];
        try {
          const res = await client.sendRequest('textDocument/completion', {
            textDocument: { uri: doc.uri.toString() },
            position: { line: pos.line, character: pos.character }
          });
          const rawItems = Array.isArray(res) ? res : (res && res.items) || [];
          return rawItems.map((it) => {
            const item = new vscode.CompletionItem(it.label);
            if (it.detail) item.detail = it.detail;
            if (it.documentation) {
              item.documentation =
                typeof it.documentation === 'string' ? it.documentation : it.documentation.value;
            }
            return item;
          });
        } catch (_) {
          return [];
        }
      }
    }),
    vscode.languages.registerDocumentSymbolProvider(selector, {
      async provideDocumentSymbols(doc) {
        if (!client || !client.ready) return [];
        try {
          const res = await client.sendRequest('textDocument/documentSymbol', {
            textDocument: { uri: doc.uri.toString() }
          });
          if (!Array.isArray(res)) return [];
          return res.map((sym) => {
            const range = lspRangeToVscode(sym.range || (sym.location && sym.location.range));
            const selRange = sym.selectionRange ? lspRangeToVscode(sym.selectionRange) : range;
            return new vscode.DocumentSymbol(
              sym.name || '<anonymous>',
              sym.detail || '',
              vscode.SymbolKind.Function,
              range,
              selRange
            );
          });
        } catch (_) {
          return [];
        }
      }
    }),
    vscode.languages.registerDefinitionProvider(selector, {
      async provideDefinition(doc, pos) {
        if (!client || !client.ready) return null;
        try {
          const res = await client.sendRequest('textDocument/definition', {
            textDocument: { uri: doc.uri.toString() },
            position: { line: pos.line, character: pos.character }
          });
          if (!res || !res.uri || !res.range) return null;
          return new vscode.Location(vscode.Uri.parse(res.uri), lspRangeToVscode(res.range));
        } catch (_) {
          return null;
        }
      }
    }),
    vscode.languages.registerCodeActionsProvider(selector, {
      async provideCodeActions(doc, range, context) {
        if (!client || !client.ready) return [];
        try {
          const res = await client.sendRequest('textDocument/codeAction', {
            textDocument: { uri: doc.uri.toString() },
            range: {
              start: { line: range.start.line, character: range.start.character },
              end: { line: range.end.line, character: range.end.character }
            },
            context: { diagnostics: [] }
          });
          if (!Array.isArray(res)) return [];
          return res.map((ca) => {
            const action = new vscode.CodeAction(
              ca.title || 'Apply Vexil fix',
              vscode.CodeActionKind.QuickFix
            );
            if (ca.edit && ca.edit.changes) {
              const wsEdit = new vscode.WorkspaceEdit();
              for (const [uriStr, edits] of Object.entries(ca.edit.changes)) {
                const targetUri = vscode.Uri.parse(uriStr);
                for (const ed of edits) {
                  wsEdit.replace(targetUri, lspRangeToVscode(ed.range), ed.newText || '');
                }
              }
              action.edit = wsEdit;
            }
            return action;
          });
        } catch (_) {
          return [];
        }
      }
    }),
    vscode.languages.registerDocumentFormattingEditProvider(selector, {
      async provideDocumentFormattingEdits(doc, options) {
        if (!client || !client.ready) return [];
        try {
          const res = await client.sendRequest('textDocument/formatting', {
            textDocument: { uri: doc.uri.toString() },
            options: {
              tabSize: options.tabSize,
              insertSpaces: options.insertSpaces
            }
          });
          if (!Array.isArray(res)) return [];
          return res.map((edit) =>
            vscode.TextEdit.replace(lspRangeToVscode(edit.range), edit.newText || '')
          );
        } catch (_) {
          return [];
        }
      }
    })
  );

  context.subscriptions.push(
    vscode.commands.registerCommand('vexil.checkOracleJson', async () => {
      const doc = getActiveVexilDocument();
      if (!doc) return;

      oracleChannel.clear();
      oracleChannel.show(true);

      if (client && client.ready) {
        try {
          const res = await client.sendRequest('vexil/oracleCheck', {
            textDocument: { uri: doc.uri.toString() }
          });
          oracleChannel.appendLine(JSON.stringify(res, null, 2));
          return;
        } catch (err) {
          oracleChannel.appendLine(`// vexild oracleCheck fallback: ${err.message}`);
        }
      }

      try {
        const result = await runCli(['check', doc.fileName, '--json'], path.dirname(doc.fileName));
        const output = (result.stdout || result.stderr || '').trim();
        oracleChannel.appendLine(output || '{"status":"ok","diagnostics":[]}');
      } catch (err) {
        vscode.window.showErrorMessage(`Vexil Oracle Check failed: ${err.message}`);
      }
    }),

    vscode.commands.registerCommand('vexil.uiRenderDiff', async () => {
      const doc = getActiveVexilDocument();
      if (!doc) return;

      oracleChannel.clear();
      oracleChannel.show(true);
      oracleChannel.appendLine(`// vexil ui ${path.basename(doc.fileName)} --diff-json`);

      try {
        const result = await runCli(
          ['ui', doc.fileName, '--diff-json'],
          path.dirname(doc.fileName)
        );
        const output = (result.stdout || result.stderr || '').trim();
        oracleChannel.appendLine(output || '(no output)');
      } catch (err) {
        vscode.window.showErrorMessage(`Vexil UI Render Diff failed: ${err.message}`);
      }
    }),

    vscode.commands.registerCommand('vexil.restartServer', async () => {
      if (!client) return;
      const ok = await client.start();
      if (ok) {
        vscode.window.showInformationMessage('Vexil language server restarted.');
      }
    })
  );
}

async function deactivate() {
  if (client) {
    await client.stop();
    client = null;
  }
}

module.exports = {
  activate,
  deactivate
};
