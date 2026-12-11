// In-editor conformance: diagnostics, hover, and malformed-input
// recovery through the extension's LSP client, mirroring the
// Neovim scenario in tests/lsp/nvim_conformance.lua.
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const vscode = require("vscode");

function waitFor(predicate, what, timeoutMs = 15000) {
  return new Promise((resolve, reject) => {
    const start = Date.now();
    const tick = () => {
      let ok = false;
      try {
        ok = predicate();
      } catch {
        ok = false;
      }
      if (ok) return resolve();
      if (Date.now() - start > timeoutMs) return reject(new Error(`timed out waiting for ${what}`));
      setTimeout(tick, 100);
    };
    tick();
  });
}

async function run() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "zyl-vscode-conformance-"));
  const file = path.join(root, "main.zyl");
  fs.writeFileSync(
    file,
    [
      "fn f() -> int {",
      "    let x = 1;",
      "    x;",
      "}",
      "fn main() -> () { print(f()); }",
      "",
    ].join("\n"),
  );

  const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(file));
  await vscode.window.showTextDocument(doc);
  const uri = doc.uri;
  const codes = () => vscode.languages.getDiagnostics(uri).map((d) => String(d.code));
  const hasCode = (wanted) => codes().includes(wanted);

  await waitFor(() => hasCode("E2003"), "E2003 diagnostic");
  console.log("vscode-conformance: diagnostics ok");

  const hovers = await vscode.commands.executeCommand(
    "vscode.executeHoverProvider",
    uri,
    new vscode.Position(0, 3),
  );
  const hoverText = (hovers ?? [])
    .flatMap((h) => (Array.isArray(h.contents) ? h.contents : [h.contents]))
    .map((c) => (typeof c === "string" ? c : (c?.value ?? String(c))))
    .join("\n");
  assert.ok(hoverText.includes("fn f()"), `hover did not report fn f(): ${hoverText}`);
  console.log("vscode-conformance: hover ok");

  async function replaceAll(text) {
    const edit = new vscode.WorkspaceEdit();
    edit.replace(uri, new vscode.Range(0, 0, doc.lineCount, 0), text);
    const applied = await vscode.workspace.applyEdit(edit);
    assert.ok(applied, "workspace edit applied");
  }

  await replaceAll("fn main( -> () {\n");
  await waitFor(() => hasCode("E0001"), "E0001 diagnostic after malformed change");
  console.log("vscode-conformance: malformed-input recovery ok");

  await replaceAll("fn parse() -> int { 3 }\nfn main() -> () { print(parse()); }\n");
  await waitFor(() => vscode.languages.getDiagnostics(uri).length === 0, "diagnostics to clear");
  console.log("vscode-conformance: diagnostics clear ok");
  console.log("vscode-conformance: ok");
}

module.exports = { run };
