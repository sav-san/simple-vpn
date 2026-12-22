'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { join } = require('node:path');
const { tmpdir } = require('node:os');
const { setImmediate: nextTurn } = require('node:timers/promises');
const { Service } = require('../service');
const { atomic, request, serve } = require('../channel');

const profiles = [
  'trojan://credential-red@slow.example:443#slow',
  'trojan://credential-blue@fast.example:443#fast',
].join('\n');
const folder = { kind: 'folder', path: 'C:/Apps/Discord', action: 'vpn' };
const exe = { kind: 'file', path: 'C:/Apps/Discord/Update.exe', action: 'direct' };
const options = { auto: true, mode: 'mixed', defaultRoute: 'direct', rules: [folder, exe] };

function fixture(t) {
  const dir = fs.mkdtempSync(join(tmpdir(), 'vpn-tester-service-'));
  const file = join(dir, 'settings.json');
  const runners = [];
  const delays = { slow: 65, fast: 11 };
  const services = [];
  class Runner {
    constructor(binary, onExit) {
      this.onExit = onExit;
      this.selected = [];
      this.stopped = false;
      runners.push(this);
    }
    async start(opts) {
      this.opts = opts;
    }
    async probe(id) {
      return delays[this.opts.servers.find((s) => s.id === id).name];
    }
    async select(id) {
      this.selected.push(id);
    }
    async stop() {
      this.stopped = true;
    }
  }
  function load() {
    const service = new Service(file, 'stub', Runner);
    services.push(service);
    return service;
  }
  t.after(async () => {
    for (const service of services) await service.halt();
    fs.rmSync(dir, { recursive: true, force: true });
  });
  return { dir, file, runners, delays, load };
}

test('boot uses persisted automation and selects the fastest server over the saved manual choice', async (t) => {
  const { load, runners, delays } = fixture(t);
  const service = load();
  service.boot();
  const imported = await service.command('import', profiles);
  const [slow, fast] = imported.groups[0].servers;
  assert.equal(imported.selectedId, slow.id);
  assert.equal(runners.length, 0);
  await service.command('options', options);
  await nextTurn();
  assert.equal(service.state().activeId, fast.id);
  await service.command('pick', slow.id);
  assert.equal(service.state().activeId, slow.id);
  await service.halt();

  const restarted = load();
  restarted.boot();
  await nextTurn();
  const state = restarted.state();
  assert.equal(state.wanted, true);
  assert.equal(state.phase, 'online');
  assert.ok(state.started > 0);
  assert.equal(state.activeId, fast.id);
  assert.deepEqual(runners[1].selected, [fast.id]);
  assert.equal(runners[1].opts.defaultRoute, 'direct');
  assert.deepEqual(runners[1].opts.rules, [
    { ...exe, path: 'C:\\Apps\\Discord\\Update.exe' },
    { ...folder, path: 'C:\\Apps\\Discord' },
  ]);
  delays.fast = -1;
  await restarted.session.monitor.tick();
  assert.equal(restarted.state().phase, 'degraded');
  await restarted.session.monitor.tick();
  assert.equal(restarted.state().activeId, slow.id);
  assert.deepEqual(runners[1].selected, [fast.id, slow.id]);
});

test('reconfiguring mixed routing retains the active choice when disabling automation', async (t) => {
  const { load, runners } = fixture(t);
  const service = load();
  await service.command('options', options);
  assert.equal(runners.length, 0);
  const imported = await service.command('import', profiles);
  const [, fast] = imported.groups[0].servers;
  await nextTurn();
  await service.command('options', {
    ...options,
    auto: false,
    defaultRoute: 'vpn',
    rules: [{ ...folder, action: 'direct' }],
  });
  await nextTurn();
  assert.equal(runners[0].stopped, true);
  assert.equal(runners[1].opts.rules[0].action, 'direct');
  assert.equal(runners[1].opts.defaultRoute, 'vpn');
  assert.equal(service.state().selectedId, fast.id);
  assert.equal(service.state().activeId, fast.id);
  await service.command('delete', imported.groups[0].id);
  assert.equal(runners[1].stopped, true);
  assert.equal(service.state().selectedId, null);
  assert.equal(service.state().wanted, false);
  assert.equal(service.state().phase, 'stopped');
});

test('manual stop, idle test without TUN, and reconnect use separate sessions', async (t) => {
  const { load, runners, delays } = fixture(t);
  const service = load();
  const imported = await service.command('import', profiles);
  const [slow, fast] = imported.groups[0].servers;
  await service.command('pick', fast.id);
  assert.equal(runners.length, 0);
  await service.command('connect');
  await nextTurn();
  assert.equal(service.state().activeId, fast.id);
  assert.equal(runners[0].opts.probeOnly, false);
  delays.slow = -1;
  await assert.rejects(service.command('pick', slow.id), /недоступен/);
  assert.equal(service.state().activeId, fast.id);
  assert.equal(service.state().selectedId, fast.id);
  const stopped = await service.command('stop');
  assert.equal(stopped.activeId, null);
  assert.equal(stopped.started, 0);
  assert.equal(stopped.wanted, false);
  await service.command('test');
  await nextTurn();
  assert.equal(runners[1].opts.probeOnly, true);
  assert.equal(runners[1].stopped, true);
  assert.deepEqual(runners[1].selected, []);
  assert.deepEqual(service.state().pings, { [slow.id]: -1, [fast.id]: 11 });
  assert.equal(service.state().phase, 'stopped');
  await service.command('connect');
  await nextTurn();
  runners[0].onExit(); // A stale event from an earlier process must not stop this session.
  assert.equal(service.state().activeId, fast.id);
  assert.equal(runners[2].stopped, false);
});

test('automatic restart after a core exit can be cancelled by manual stop', async (t) => {
  const { load, runners } = fixture(t);
  const service = load();
  await service.command('import', profiles);
  await service.command('options', options);
  await nextTurn();
  runners[0].onExit();
  const pending = service.state();
  assert.equal(pending.phase, 'offline');
  assert.equal(pending.wanted, true);
  assert.equal(pending.activeId, null);
  assert.match(pending.reason, /Повтор/);
  const stopped = await service.command('stop');
  assert.equal(stopped.wanted, false);
  assert.equal(stopped.phase, 'stopped');
  assert.equal(stopped.auto, true);
});

test('invalid input leaves persisted settings unchanged and releases the command lock', async (t) => {
  const { file, load, runners } = fixture(t);
  const service = load();
  await assert.rejects(service.command('connect'), /добавьте сервер/);
  const state = await service.command('import', profiles);
  const before = fs.readFileSync(file, 'utf8');
  for (const [command, data] of [
    ['import', 42],
    ['import', 'bad input'],
    ['pick', 'unknown'],
    ['delete', 'unknown'],
    ['refresh', state.groups[0].id],
    ['options', { ...options, auto: 'on' }],
    ['options', { ...options, mode: 'wrong' }],
    ['options', { ...options, rules: [folder, folder] }],
    ['options', { ...options, rules: [{ ...exe, path: 'relative.exe' }] }],
    ['invalid-command'],
  ]) {
    await assert.rejects(service.command(command, data));
    assert.equal(service.state().busy, false);
    assert.equal(fs.readFileSync(file, 'utf8'), before);
  }
  assert.equal(runners.length, 0);
});

test('local channel returns only public profile fields and handles invalid requests', async (t) => {
  const { dir, file, load } = fixture(t);
  await assert.rejects(request(dir, 'state'), /Нет связи/);
  await load().command('import', profiles);
  const saved = JSON.parse(fs.readFileSync(file, 'utf8'));
  const subscription = 'https://provider.example/private-token';
  saved.groups[0].url = subscription;
  atomic(file, saved);
  const service = load();
  const server = await serve(dir, (cmd, data) => service.command(cmd, data));
  t.after(() => new Promise((resolve) => server.close(resolve)));
  assert.equal(server.address().address, '127.0.0.1');

  const state = await request(dir, 'state');
  assert.equal(state.groups[0].remote, true);
  assert.equal(state.groups[0].servers[0].protocol, 'trojan');
  assert.doesNotMatch(JSON.stringify(state), /credential-|password|private-token|outbound|\.example/);
  await assert.rejects(request(dir, 'import', subscription), /уже добавлена/);
  await assert.rejects(request(dir, 'pick', 'missing'), /не найден/);
  await assert.rejects(request(dir, 'unknown'), /Неизвестная команда/);
  const res = await fetch('http://127.0.0.1:' + server.address().port + '/rpc', {
    method: 'POST',
    body: JSON.stringify({ command: 'delete', data: state.groups[0].id }),
  });
  assert.equal(res.status, 403);
  assert.equal((await request(dir, 'state')).groups.length, 1);
  assert.deepEqual((await request(dir, 'delete', state.groups[0].id)).groups, []);
});
