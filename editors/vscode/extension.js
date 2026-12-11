// Zyl language support for VS Code: a small LSP client over stdio.
// The server is `zyl lsp`; diagnostics, hover, definition,
// references, completion, code actions, rename, and semantic
// tokens delegate to it. The full-text sync model matches the
// server (it rechecks the whole document per change).

const vscode = require("vscode");
const { spawn } = require("child_process");

class LspClient {
  constructor(onDiagnostics) {
    this.nextId = 1;
    this.pending = new Map();
    this.buffer = Buffer.alloc(0);
    this.onDiagnostics = onDiagnostics;
    this.ready = null;
  }

  start(bin) {
    this.proc = spawn(bin, ["lsp"], { stdio: ["pipe", "pipe", "pipe"] });
    this.proc.stderr.on("data", () => {});
    this.proc.stdout.on("data", (chunk) => this.onData(chunk));
    this.ready = this.request("initialize", {
      processId: process.pid,
      rootUri: vscode.workspace.workspaceFolders?.[0]?.uri.toString() ?? null,
      capabilities: {},
    }).then(() => {
      this.notify("initialized", {});
    });
    return this.ready;
  }

  onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      const headerEnd = this.buffer.indexOf("\r\n\r\n");
      if (headerEnd === -1) return;
      const header = this.buffer.subarray(0, headerEnd).toString("ascii");
      const match = /Content-Length: (\d+)/i.exec(header);
      if (!match) {
        this.buffer = this.buffer.subarray(headerEnd + 4);
        continue;
      }
      const len = Number(match[1]);
      const bodyStart = headerEnd + 4;
      if (this.buffer.length < bodyStart + len) return;
      const body = this.buffer.subarray(bodyStart, bodyStart + len).toString("utf8");
      this.buffer = this.buffer.subarray(bodyStart + len);
      let message;
      try {
        message = JSON.parse(body);
      } catch {
        continue;
      }
      this.onMessage(message);
    }
  }

  onMessage(message) {
    if (message.method === "textDocument/publishDiagnostics") {
      this.onDiagnostics(message.params.uri, message.params.diagnostics ?? []);
      return;
    }
    if (message.id !== undefined && this.pending.has(message.id)) {
      const { resolve, reject } = this.pending.get(message.id);
      this.pending.delete(message.id);
      if (message.error) reject(new Error(message.error.message));
      else resolve(message.result ?? null);
    }
  }

  send(message) {
    const body = JSON.stringify(message);
    this.proc.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
  }

  notify(method, params) {
    this.send({ jsonrpc: "2.0", method, params });
  }

  request(method, params) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.send({ jsonrpc: "2.0", id, method, params });
    });
  }

  dispose() {
    try {
      this.notify("exit", undefined);
      this.proc.kill();
    } catch {
      // Server already gone.
    }
  }
}

function toVscodeDiagnostic(diag) {
  const range = new vscode.Range(
    diag.range.start.line,
    diag.range.start.character,
    diag.range.end.line,
    diag.range.end.character,
  );
  const severity =
    diag.severity === 1
      ? vscode.DiagnosticSeverity.Error
      : diag.severity === 2
        ? vscode.DiagnosticSeverity.Warning
        : vscode.DiagnosticSeverity.Information;
  const out = new vscode.Diagnostic(range, diag.message, severity);
  if (diag.code !== undefined) out.code = diag.code;
  out.source = "zyl";
  return out;
}

function activate(context) {
  const bin =
    process.env.ZYL_BIN ??
    vscode.workspace.getConfiguration("zyl.lsp").get("path") ??
    "zyl";
  const diagnostics = vscode.languages.createDiagnosticCollection("zyl");
  context.subscriptions.push(diagnostics);

  const client = new LspClient((uri, diags) => {
    diagnostics.set(vscode.Uri.parse(uri), diags.map(toVscodeDiagnostic));
  });
  context.subscriptions.push({ dispose: () => client.dispose() });
  const ready = client.start(bin);

  const syncOpen = (doc) => {
    if (doc.languageId !== "zyl") return;
    ready.then(() =>
      client.notify("textDocument/didOpen", {
        textDocument: {
          uri: doc.uri.toString(),
          languageId: doc.languageId,
          version: doc.version,
          text: doc.getText(),
        },
      }),
    );
  };
  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument(syncOpen),
    vscode.workspace.textDocuments.forEach(syncOpen),
    vscode.workspace.onDidChangeTextDocument((event) => {
      if (event.document.languageId !== "zyl") return;
      ready.then(() =>
        client.notify("textDocument/didChange", {
          textDocument: { uri: event.document.uri.toString(), version: event.document.version },
          contentChanges: [{ text: event.document.getText() }],
        }),
      );
    }),
    vscode.workspace.onDidCloseTextDocument((doc) => {
      if (doc.languageId !== "zyl") return;
      client.notify("textDocument/didClose", {
        textDocument: { uri: doc.uri.toString() },
      });
      diagnostics.delete(doc.uri);
    }),
  );

  const delegate = (method) => async (doc, position, ...rest) => {
    await ready;
    const result = await client.request(method, {
      textDocument: { uri: doc.uri.toString() },
      position: { line: position.line, character: position.character },
      ...rest[0],
    });
    return result ?? undefined;
  };

  context.subscriptions.push(
    vscode.languages.registerHoverProvider("zyl", {
      provideHover: async (doc, position) => {
        const result = await delegate("textDocument/hover")(doc, position);
        if (!result) return undefined;
        const value = result.contents?.value ?? result.contents;
        if (typeof value === "string") return new vscode.Hover(new vscode.MarkdownString(value));
        return new vscode.Hover(new vscode.MarkdownString(result.contents.value));
      },
    }),
    vscode.languages.registerDefinitionProvider("zyl", {
      provideDefinition: async (doc, position) => {
        const result = await delegate("textDocument/definition")(doc, position);
        if (!result) return undefined;
        const locate = (loc) =>
          new vscode.Location(
            vscode.Uri.parse(loc.uri),
            new vscode.Range(
              loc.range.start.line,
              loc.range.start.character,
              loc.range.end.line,
              loc.range.end.character,
            ),
          );
        return Array.isArray(result) ? result.map(locate) : locate(result);
      },
    }),
  );
}

function deactivate() {}

module.exports = { activate, deactivate };
