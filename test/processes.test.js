'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const childProcess = require('node:child_process');
const { listProcesses } = require('../processes');

function stub(t, output, error = null) {
  return t.mock.method(childProcess, 'execFile', (binary, args, opts, callback) => {
    callback(error, output);
  });
}

test('multiple instances of each executable are shown once; paths distinguish installations', async (t) => {
  const rows = [
    { path: 'D:/SampleApp/SampleApp.exe', pid: 72 },
    { path: 'C:/Apps/SampleApp/sampleapp.exe', pid: 15 },
    { path: 'C:/apps/SampleApp/SampleApp.EXE', pid: 180 },
    { path: 'C:/Apps/Steam.exe', pid: 87, commandLine: 'private' },
    { path: 'C:/Apps/App 10.exe', pid: 31 },
    { path: 'C:/Apps/App 2.exe', pid: 42 },
  ];
  const call = stub(t, JSON.stringify(rows));
  assert.deepEqual(await listProcesses(), [
    { name: 'App 2.exe', path: 'C:\\Apps\\App 2.exe', pid: 42 },
    { name: 'App 10.exe', path: 'C:\\Apps\\App 10.exe', pid: 31 },
    { name: 'sampleapp.exe', path: 'C:\\Apps\\SampleApp\\sampleapp.exe', pid: 15 },
    { name: 'SampleApp.exe', path: 'D:\\SampleApp\\SampleApp.exe', pid: 72 },
    { name: 'Steam.exe', path: 'C:\\Apps\\Steam.exe', pid: 87 },
  ]);
  const [binary, args, opts] = call.mock.calls[0].arguments;
  assert.match(binary, /^[a-z]:\\.*\\System32\\WindowsPowerShell\\v1\.0\\powershell\.exe$/i);
  assert.deepEqual(args.slice(0, -1), ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command']);
  assert.doesNotMatch(args.at(-1), /CommandLine|RunAs|Start-Process/i);
  assert.equal(opts.shell, false);
  assert.equal(opts.windowsHide, true);
  assert.equal(opts.encoding, 'utf8');
  assert.ok(opts.timeout > 0);
});

test('Unicode names, extended paths and UNC shares survive UTF-8 output', async (t) => {
  const local = String.raw`C:\Users\Пётр\Аудио & видео\Плеер.exe`;
  const network = String.raw`\\Сервер\Apps\Работа.exe`;
  const rows = [
    { path: '\\\\?\\' + local, pid: 10 },
    { path: '\\\\?\\UNC' + network.slice(1), pid: 11 },
  ];
  stub(t, '\uFEFF' + JSON.stringify(rows) + '\r\n');
  assert.deepEqual(await listProcesses(), [
    { name: 'Плеер.exe', path: local, pid: 10 },
    { name: 'Работа.exe', path: network, pid: 11 },
  ]);
});

test('protected processes and paths unusable for routing are ignored', async (t) => {
  const rows = [
    null,
    {},
    ...[
      null,
      'app.exe',
      'C:/tmp/*/a.exe',
      'C:/a.cmd',
      'C:/a.exe --key value',
      'C:/one/../two.exe',
      '%APPDATA%/a.exe',
    ].map((path) => ({ path, pid: 21 })),
    { path: 'C:/tmp/test.exe', pid: -1 },
  ];
  stub(t, JSON.stringify(rows));
  assert.deepEqual(await listProcesses(), []);
});

test('PowerShell and decoding failures produce a safe message and manual fallback', async (t) => {
  const call = stub(t, 'bad data');
  await assert.rejects(listProcesses(), /список процессов.*Обзор/);
  call.mock.mockImplementation((exe, args, opts, callback) => callback(Error('private diagnostics')));
  await assert.rejects(
    listProcesses(),
    (err) => !err.message.includes('private') && /Обзор/.test(err.message),
  );
});
