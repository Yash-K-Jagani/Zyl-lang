// VS Code conformance harness for the Zyl extension.
// Runs the installed VS Code (or $VSCODE_PATH) headlessly with the
// extension under development and executes test/suite/index.js
// inside it. Set ZYL_BIN to the zyl binary under test; defaults to
// the workspace debug build.
const path = require("path");
const fs = require("fs");
const { runTests } = require("@vscode/test-electron");

const extensionDevelopmentPath = path.resolve(__dirname, "..");
const repoRoot = path.resolve(__dirname, "..", "..", "..");

if (!process.env.ZYL_BIN) {
  const candidate = path.join(repoRoot, "target", "debug", process.platform === "win32" ? "zyl.exe" : "zyl");
  if (fs.existsSync(candidate)) process.env.ZYL_BIN = candidate;
}

async function main() {
  const vscodeExecutablePath =
    process.env.VSCODE_PATH ??
    "C:\\Users\\gamer\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe";
  await runTests({
    vscodeExecutablePath,
    extensionDevelopmentPath,
    extensionTestsPath: path.resolve(__dirname, "./suite/index.js"),
    launchArgs: ["--disable-extensions", "--disable-gpu", "--new-window"],
  });
}

main().catch((error) => {
  console.error(`vscode-conformance: FAIL: ${error}`);
  process.exit(1);
});
