'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const { buildConfig, normalizeRule, sortedRules } = require('../config');

const servers = ['s1', 's2'].map((id) => ({
  id,
  outbound: {
    type: 'vless',
    server: id + '.invalid',
    server_port: 443,
    uuid: '10000000-0000-4000-8000-000000000001',
  },
}));
const base = { servers, selectedId: 's2', port: 38347, secret: 'example-secret' };
const folder = { kind: 'folder', path: 'C:/Apps/SampleApp', action: 'direct' };
const file = { kind: 'file', path: 'C:/Apps/SampleApp/Update.exe', action: 'vpn' };

// Equivalent JS matching for the literal, anchored subset of RE2 in config.js.
function routeFor(config, path) {
  for (const rule of config.route.rules) {
    if (!rule.process_path_regex) continue;
    const [regex] = rule.process_path_regex;
    assert.ok(regex.startsWith('(?i)^') && regex.endsWith('$'));
    if (new RegExp(regex.slice(4), 'iu').test(path)) return rule.outbound;
  }
  return config.route.final;
}

test('SampleApp updates match the folder, adjacent applications remain separate', () => {
  const config = buildConfig({ ...base, rules: [folder] });
  assert.equal(routeFor(config, 'C:\\Apps\\SampleApp\\app-1.0.5\\SampleApp.exe'), 'direct');
  assert.equal(routeFor(config, 'c:\\APPS\\sampleapp\\app-2.0.0\\win64\\SampleApp.exe'), 'direct');
  assert.equal(routeFor(config, 'C:\\Apps\\SampleAppCanary\\SampleApp.exe'), 'VPN');
  assert.equal(routeFor(config, 'D:\\Apps\\SampleApp\\SampleApp.exe'), 'VPN');
});

test('VPN inclusion, exclusions, and nested overrides work in both directions', () => {
  const parent = { ...folder, path: 'C:/Apps', action: 'vpn' };
  const config = buildConfig({ ...base, defaultRoute: 'direct', rules: [parent, folder, file] });
  assert.equal(routeFor(config, 'C:\\Apps\\SampleApp\\update.EXE'), 'VPN');
  assert.equal(routeFor(config, 'C:\\Apps\\SampleApp\\update.exe.old'), 'direct');
  assert.equal(routeFor(config, 'C:\\Apps\\SampleApp\\other\\Update.exe'), 'direct');
  assert.equal(routeFor(config, 'C:\\Apps\\NewApp\\new.exe'), 'VPN');
  assert.equal(routeFor(config, 'C:\\Other\\app.exe'), 'direct');
});

test('regex punctuation, Unicode, UNC paths and drive roots are literal', () => {
  const path = '//host/диск/Прог (x86) [1]+.$';
  const config = buildConfig({
    ...base,
    rules: [
      { ...folder, path },
      { ...folder, path: 'D:/' },
    ],
  });
  assert.equal(routeFor(config, '\\\\host\\ДИСК\\Прог (x86) [1]+.$\\app.exe'), 'direct');
  assert.equal(routeFor(config, '\\\\host\\диск\\Прог (x86) [1]+x$\\app.exe'), 'VPN');
  assert.equal(routeFor(config, 'd:\\folder\\app.exe'), 'direct');
});

test('Windows environment folder is resolved once before storing', () => {
  const old = process.env.LOCALAPPDATA;
  process.env.LOCALAPPDATA = 'C:\\Users\\Пётр\\AppData\\Local';
  try {
    const rule = normalizeRule({ ...folder, path: '"%LocalAppData%\\SampleApp\\"' });
    assert.equal(rule.path, process.env.LOCALAPPDATA + '\\SampleApp');
    assert.deepEqual(normalizeRule(rule), rule);
  } finally {
    if (old === undefined) delete process.env.LOCALAPPDATA;
    else process.env.LOCALAPPDATA = old;
  }
});

test('invalid, relative, wildcard and conflicting paths are rejected', () => {
  for (const path of ['C:Apps', 'foo', '/partial', 'C:/a/../b', 'C:/b*', 'C:/x:y', '%PATH%/app']) {
    assert.throws(() => normalizeRule({ ...folder, path }));
  }
  assert.throws(() => normalizeRule({ ...file, path: 'C:/Apps/SampleApp.exe.bat' }));
  assert.throws(() => normalizeRule({ ...file, action: 'proxy' }));
  assert.throws(() => sortedRules([folder, { ...folder, path: 'c:\\apps\\SAMPLEAPP\\', action: 'vpn' }]));
});

test('TUN and selector provide strict routes and authenticated local control', () => {
  const config = buildConfig(base);
  const [tun] = config.inbounds;
  assert.equal(tun.type, 'tun');
  assert.equal(tun.auto_route && tun.strict_route && config.route.auto_detect_interface, true);
  assert.equal(config.route.find_process, true);
  assert.deepEqual(config.outbounds[0], {
    type: 'selector',
    tag: 'VPN',
    default: 's2',
    outbounds: ['s1', 's2'],
    interrupt_exist_connections: true,
  });
  assert.equal(config.experimental.clash_api.external_controller, '127.0.0.1:38347');
  assert.equal(config.experimental.clash_api.secret, base.secret);
  for (const invalid of [
    { port: 65536 },
    { secret: '' },
    { selectedId: 'bad' },
    { servers: [servers[0], servers[0]] },
  ]) {
    assert.throws(() => buildConfig({ ...base, ...invalid }));
  }
});

test('exclusive modes ignore process rules, mixed DNS stays inside VPN even with direct fallback', () => {
  for (const mode of ['vpn', 'mixed', 'direct']) {
    const config = buildConfig({ ...base, mode, defaultRoute: 'direct', rules: [folder, file] });
    assert.equal(config.route.final, mode === 'vpn' ? 'VPN' : 'direct');
    assert.equal(config.route.rules[0].action, 'hijack-dns');
    assert.equal(config.route.rules.length, mode === 'mixed' ? 3 : 1);
    const dns = config.dns.servers.find((d) => d.tag === config.dns.final);
    assert.equal(dns.detour, mode === 'direct' ? undefined : 'VPN');
    assert.ok(config.dns.servers.some((d) => d.tag === config.route.default_domain_resolver && !d.detour));
  }
});

test('standalone ping checks create no TUN and do not capture system traffic', () => {
  const config = buildConfig({ ...base, probeOnly: true });
  assert.deepEqual(config.inbounds, []);
  assert.deepEqual(config.route.rules, []);
  assert.deepEqual(config.outbounds[0].outbounds, ['s1', 's2']);
});

test('startup can block VPN-bound traffic while probes use individual server tags', () => {
  const config = buildConfig({ ...base, blockUntilSelected: true });
  const [selector, block] = config.outbounds;
  assert.equal(config.route.final, 'VPN');
  assert.equal(selector.default, 'WAIT');
  assert.deepEqual(selector.outbounds, ['WAIT', 's1', 's2']);
  assert.deepEqual(block, { type: 'block', tag: 'WAIT' });
  assert.throws(() => buildConfig({ ...base, servers: [...servers, { id: 'WAIT' }] }));
});

test('sing-box accepts the generated configurations', { skip: !process.env.SING_BOX }, () => {
  for (const options of [
    { mode: 'direct' },
    { mode: 'vpn' },
    { mode: 'mixed' },
    { probeOnly: true },
    { blockUntilSelected: true },
  ]) {
    const config = buildConfig({
      ...base,
      ...options,
      rules: [folder, file, { ...folder, path: 'C:/App+ (x86) [1].$' }],
    });
    const { status, stderr, error } = spawnSync(process.env.SING_BOX, ['check', '-c', 'stdin'], {
      input: JSON.stringify(config),
      encoding: 'utf8',
      timeout: 10000,
    });
    assert.ifError(error);
    assert.equal(status, 0, stderr);
  }
});
