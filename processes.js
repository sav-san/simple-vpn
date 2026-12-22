'use strict';

const childProcess = require('node:child_process');
const windows = require('node:path').win32;
const { normalizeRule } = require('./config');

// Run in the desktop user's session. Never request elevation, inspect arguments
// or interpolate renderer input. Some Windows processes have no accessible path.
const query = `
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$rows = @(Get-Process | ForEach-Object {
  try {
    $file = $_.Path
    if ($file -and $file.EndsWith('.exe', [StringComparison]::OrdinalIgnoreCase)) {
      [PSCustomObject]@{ path = $file; pid = $_.Id }
    }
  } catch {
    # Protected process or process that exited during enumeration.
  }
})
ConvertTo-Json -InputObject $rows -Compress
`;

function parseProcesses(stdout) {
  const rows = JSON.parse(stdout.replace(/^\uFEFF/, ''));
  if (!Array.isArray(rows)) throw Error('Invalid process list');
  const files = new Map();
  for (const row of rows) {
    if (typeof row?.path !== 'string' || !Number.isSafeInteger(row.pid) || row.pid <= 0) continue;
    const source = row.path.replace(/^\\\\\?\\UNC\\/i, '\\\\').replace(/^\\\\\?\\(?=[a-z]:\\)/i, '');
    if (!windows.isAbsolute(source)) continue;
    try {
      const { path } = normalizeRule({ kind: 'file', action: 'vpn', path: source });
      const key = path.toLowerCase();
      if (!files.has(key) || row.pid < files.get(key).pid) {
        files.set(key, { name: windows.basename(path), path, pid: row.pid });
      }
    } catch {
      // Only offer paths the routing engine can use.
    }
  }
  const compare = new Intl.Collator('ru', { sensitivity: 'base', numeric: true }).compare;
  return [...files.values()].sort((a, b) => compare(a.name, b.name) || compare(a.path, b.path));
}

async function listProcesses() {
  const exe = windows.join(
    process.env.SystemRoot || 'C:\\Windows',
    'System32',
    'WindowsPowerShell',
    'v1.0',
    'powershell.exe',
  );
  const error = 'Не удалось получить список процессов. Выберите файл .exe через «Обзор».';
  return new Promise((resolve, reject) => {
    childProcess.execFile(
      exe,
      ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', query],
      { windowsHide: true, shell: false, encoding: 'utf8', timeout: 10000, maxBuffer: 8 * 1024 * 1024 },
      (err, stdout) => {
        if (err) return reject(new Error(error));
        try {
          resolve(parseProcesses(stdout));
        } catch {
          reject(new Error(error));
        }
      },
    );
  });
}

module.exports = { listProcesses };
