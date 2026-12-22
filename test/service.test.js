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
  'trojan://credential-red@slow.example:443#Germany',
  'trojan://credential-blue@fast.example:443#Latvia',
].join('\n');
const excludedNames = ['Россия', 'Казахстан', '[Обход LTE] Europe', 'Unknown'];
const excluded = excludedNames
  .map((name, i) => 'trojan://credential@node' + i + '.example:443#' + encodeURIComponent(name))
  .join('\n');
const folder = { kind: 'folder', path: 'C:/Apps/SampleApp', action: 'vpn' };
const exe = { kind: 'file', path: 'C:/Apps/SampleApp/Update.exe', action: 'direct' };
const options = { auto: true, mode: 'mixed', defaultRoute: 'direct', rules: [folder, exe] };

function fixture(t) {
  const dir = fs.mkdtempSync(join(tmpdir(), 'simplevpn-service-'));
  const file = join(dir, 'settings.json');
  const runners = [];
  const delays = { Germany: 65, Latvia: 11 };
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
    { ...exe, path: 'C:\\Apps\\SampleApp\\Update.exe' },
    { ...folder, path: 'C:\\Apps\\SampleApp' },
  ]);
  delays.Latvia = -1;
  await restarted.session.monitor.tick();
  assert.equal(restarted.state().phase, 'degraded');
  await restarted.session.monitor.tick();
  assert.equal(restarted.state().activeId, slow.id);
  assert.deepEqual(runners[1].selected, [fast.id, slow.id]);
});

test('automation limits startup and failover to eligible servers even after a full list test', async (t) => {
  const { load, runners, delays } = fixture(t);
  const service = load();
  for (const name of excludedNames) delays[name] = 1;
  const imported = await service.command('import', excluded + '\n' + profiles);
  const servers = imported.groups[0].servers;
  const blocked = servers.slice(0, excludedNames.length);
  const [backup, fast] = servers.slice(excludedNames.length);
  assert.deepEqual(
    blocked.map((s) => s.name),
    excludedNames,
  );
  assert.ok(blocked.every((s) => !s.eligible));
  assert.equal(imported.selectedId, blocked[0].id);
  await service.command('options', options);
  await nextTurn();
  assert.deepEqual(runners[0].opts.selectionIds, [backup.id, fast.id]);
  assert.ok(runners[0].opts.selectionIds.includes(runners[0].opts.selectedId));
  assert.equal(service.state().activeId, fast.id);
  assert.equal(service.state().check.total, 2);
  for (const s of blocked) await assert.rejects(service.command('pick', s.id), /исключён/);

  await service.command('test');
  await nextTurn();
  for (const s of blocked) assert.equal(service.state().pings[s.id], 1);
  delays.Latvia = -1;
  await service.session.monitor.tick();
  await service.session.monitor.tick();
  assert.equal(service.state().activeId, backup.id);
  delays.Germany = -1;
  await service.session.monitor.tick();
  await service.session.monitor.tick();
  await service.session.monitor.tick(); // Retry from offline must apply the same filter.
  assert.equal(service.state().phase, 'offline');
  assert.equal(service.state().activeId, null);
  assert.deepEqual(runners[0].selected, [fast.id, backup.id]);
  const { events } = await service.command('analytics');
  assert.deepEqual(
    events.map((e) => e.name),
    ['Latvia', 'Germany', null],
  );
});

test('no eligible server leaves automation idle until import and manual mode permits excluded nodes', async (t) => {
  const { load, runners, delays } = fixture(t);
  const service = load();
  delays['Россия'] = 1;
  await service.command('options', options);
  const state = await service.command('import', excluded);
  const [blocked] = state.groups[0].servers;
  assert.equal(state.phase, 'offline');
  assert.equal(state.activeId, null);
  assert.equal(state.selectedId, null);
  assert.equal(runners.length, 0);
  await assert.rejects(service.command('pick', blocked.id), /исключён/);
  await service.command('import', profiles);
  await nextTurn();
  assert.equal(service.state().activeId, service.state().groups[1].servers[1].id);
  await service.command('options', { ...options, auto: false });
  await nextTurn();
  const picked = await service.command('pick', blocked.id);
  assert.equal(picked.activeId, blocked.id);
});

test('on-demand ping updates measurements without reselection or changing the health deadline', async (t) => {
  const { load, runners, delays } = fixture(t);
  const service = load();
  await service.command('import', profiles);
  await service.command('options', options);
  await nextTurn();
  const { activeId, started, check } = service.state();
  const session = service.session;
  const expectedCheck = { ...check };
  assert.ok(check.nextAt > check.finished);
  delays.Germany = 2;
  await service.command('test');
  await nextTurn();
  const state = service.state();
  assert.equal(state.test.done, 2);
  assert.equal(state.test.total, 2);
  assert.ok(state.test.finished >= state.test.started);
  assert.equal(state.pings[state.groups[0].servers[0].id], 2);
  assert.equal(state.activeId, activeId);
  assert.equal(state.started, started);
  assert.equal(service.session, session);
  assert.deepEqual(state.check, expectedCheck);
  assert.deepEqual(runners[0].selected, [activeId]);
});

test('power can connect while an independent probe-only list test is pending', async (t) => {
  const { load, runners, delays } = fixture(t);
  const service = load();
  const imported = await service.command('import', profiles);
  const [manual] = imported.groups[0].servers;
  let release;
  delays.Germany = new Promise((resolve) => {
    release = resolve;
  });
  await service.command('test');
  await nextTurn();
  assert.equal(service.state().test.done, 1);
  assert.equal(service.state().phase, 'stopped');
  assert.equal(runners[0].opts.probeOnly, true);
  delays.Germany = 65;
  await service.command('connect');
  await nextTurn();
  assert.equal(service.state().activeId, manual.id);
  assert.equal(service.state().test.finished, undefined);
  assert.equal(runners[1].opts.probeOnly, false);
  release(65);
  await nextTurn();
  assert.ok(service.state().test.finished);
  assert.equal(runners[0].stopped, true);
  assert.equal(runners[1].stopped, false);
  assert.equal(service.state().activeId, manual.id);
  assert.deepEqual(runners[1].selected, [manual.id]);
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
  delays.Germany = -1;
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

test('a retired engine or direct route cannot trigger a hybrid check on the new tunnel', async (t) => {
  const { load, runners } = fixture(t);
  const service = load();
  await service.command('import', profiles);
  await service.command('options', options);
  await nextTurn();
  await service.command('options', { ...options, mode: 'direct' });
  await nextTurn();
  const direct = service.check;
  await service.incident(runners[1], 'network');
  assert.equal(service.check, direct);
  await service.command('options', options);
  await nextTurn();
  const current = service.check;
  await service.incident(runners[0], 'dial');
  assert.equal(service.check, current);
  await service.incident(runners[2], 'dial');
  assert.equal(service.check.kind, 'incident');
  assert.equal(service.check.nextAt - service.check.finished, 300000);
});
