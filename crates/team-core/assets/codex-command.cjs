'use strict';
const fs = require('node:fs');
const path = require('node:path');

/** The native Codex CLI the hook tests and the hook build script start. */
function codexCommand() {
  const configured = process.env.LUNIMA_CODEX_EXECUTABLE || process.env.CODEX_CLI_PATH;
  if (configured) return [configured];
  if (process.platform !== 'win32') return ['codex'];
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    const exe = path.join(dir, 'codex.exe');
    if (fs.existsSync(exe)) return [exe];
    const js = path.join(dir, 'node_modules', '@openai', 'codex', 'bin', 'codex.js');
    if (fs.existsSync(js)) return [process.execPath, js];
  }
  throw Error('Codex executable not found; set LUNIMA_CODEX_EXECUTABLE to the native executable');
}

module.exports = { codexCommand };
