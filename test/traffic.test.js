'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { setImmediate: nextTurn } = require('node:timers/promises');
const { Traffic } = require('../traffic');

async function fixture(t) {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'], now: 4000000 });
  const state = {
    rows: [
      { id: 'nic-a', down: 500, up: 100 },
      { id: 'nic-b', down: 900, up: 200 },
    ],
    totals: { downloadTotal: 5000, uploadTotal: 300 },
    mode: 'vpn',
    defaultRoute: 'vpn',
    rules: [],
    engine: { connections: async () => state.totals },
  };
  const traffic = new Traffic({ read: () => state.rows, stop: () => {} });
  const signals = [];
  traffic.start(
    () => (state.engine ? state : null),
    (engine, source) => signals.push({ engine, source }),
  );
  t.after(() => traffic.stop());
  await nextTurn();
  const next = async () => {
    t.mock.timers.tick(2000);
    await nextTurn();
    return traffic.snapshot().samples.at(-1);
  };
  return { state, traffic, next, signals };
}

test('general traffic counts adapter bytes across interfaces and ignores reset spikes', async (t) => {
  const { state, traffic, next } = await fixture(t);
  assert.deepEqual(traffic.snapshot().samples[0], {
    time: 4000000,
    down: null,
    up: null,
    vpnDown: null,
    vpnUp: null,
  });
  state.rows = [
    { id: 'nic-a', down: 530, up: 180 },
    { id: 'nic-b', down: 901, up: 201 },
  ];
  state.totals = { downloadTotal: 5011, uploadTotal: 306 };
  assert.deepEqual(await next(), { time: 4002000, down: 31, up: 81, vpnDown: 11, vpnUp: 6 });
  state.rows = [{ id: 'nic-a', down: 531, up: 180 }];
  assert.equal((await next()).down, 1);
  state.rows = [{ id: 'nic-a', down: 2, up: 1 }];
  assert.equal((await next()).down, null);
  state.rows = [{ id: 'nic-new', down: 10000000, up: 10000 }];
  assert.equal((await next()).up, null);
  state.rows = [];
  assert.equal((await next()).down, null);
});

test('split routes count VPN chains only and no host, process or address data leaves the sampler', async (t) => {
  const { state, traffic, next } = await fixture(t);
  state.mode = 'mixed';
  state.rules = [{ action: 'direct' }];
  const vpn = (id, download, upload) => ({
    id,
    chains: ['s1', 'VPN'],
    download,
    upload,
    metadata: { host: 'secret.example', processPath: 'C:/Apps/Secret.exe' },
  });
  state.totals = { connections: [vpn('a', 100, 70), vpn('b', 1000, 3)] };
  assert.equal((await next()).vpnUp, null);
  state.totals = {
    connections: [
      vpn('a', 102, 79),
      vpn('c', 32, 40),
      { id: 'd', chains: ['direct'], download: 9999, upload: 6000 },
      { id: 'e', chains: ['WAIT', 'VPN'], download: 99, upload: 80 },
    ],
  };
  assert.deepEqual(await next(), { time: 4004000, down: 0, up: 0, vpnDown: 34, vpnUp: 49 });
  state.totals = { connections: null };
  assert.equal((await next()).vpnDown, 0);
  assert.doesNotMatch(JSON.stringify(traffic.snapshot()), /secret|nic-a|processPath|chains/i);
});

test('VPN counters reset on session and API changes, direct and disabled modes show zero', async (t) => {
  const { state, next } = await fixture(t);
  state.mode = 'mixed';
  state.totals = { downloadTotal: 5010, uploadTotal: 303 };
  assert.equal((await next()).vpnDown, 10);
  state.totals = { downloadTotal: 0, uploadTotal: 1 };
  assert.equal((await next()).vpnDown, null);
  state.engine = { connections: async () => state.totals };
  state.totals = { downloadTotal: 666666, uploadTotal: 666666 };
  assert.equal((await next()).vpnUp, null);
  state.totals = { downloadTotal: 666667, uploadTotal: 666669 };
  assert.equal((await next()).vpnUp, 3);
  state.engine.connections = async () => {
    throw Error('API unavailable');
  };
  assert.equal((await next()).vpnDown, null);
  state.mode = 'direct';
  assert.equal((await next()).vpnDown, 0);
  state.mode = 'mixed';
  state.defaultRoute = 'direct';
  assert.equal((await next()).vpnUp, 0);
  state.engine = null;
  assert.equal((await next()).vpnDown, 0);
});

test('switches recorded between ticks survive short downtime; history expires and cannot be mutated', async (t) => {
  const { traffic } = await fixture(t);
  traffic.mark('Sweden');
  t.mock.timers.tick(20);
  traffic.mark(null);
  t.mock.timers.tick(5);
  traffic.mark('Germany');
  const copy = traffic.snapshot();
  assert.deepEqual(copy.events, [
    { time: 4000000, name: 'Sweden' },
    { time: 4000020, name: null },
    { time: 4000025, name: 'Germany' },
  ]);
  copy.events[0].name = 'Changed';
  assert.equal(traffic.snapshot().events[0].name, 'Sweden');
  for (let i = 0; i < 2000; i++) traffic.mark('Germany');
  assert.equal(traffic.snapshot().events.length, 1024);
  traffic.stop();
  t.mock.timers.tick(3600001);
  assert.deepEqual(traffic.snapshot(), { samples: [], events: [] });
});

test('stale connections cannot cross a session change or stop', async (t) => {
  const { state, traffic } = await fixture(t);
  let finish;
  state.engine.connections = () =>
    new Promise((resolve) => {
      finish = resolve;
    });
  t.mock.timers.tick(2000);
  state.engine = null;
  finish({ downloadTotal: 55555, uploadTotal: 66666 });
  await nextTurn();
  assert.equal(traffic.snapshot().samples.at(-1).vpnDown, null);
  t.mock.timers.tick(2000);
  traffic.stop();
  await nextTurn();
  assert.equal(traffic.snapshot().samples.length, 2);
});

test('analytics distinguishes idle time, one-way VPN activity, network changes and stale samples', async (t) => {
  const { state, next, signals } = await fixture(t);
  const send = () => {
    state.totals.uploadTotal += 250;
    return next();
  };
  for (let i = 0; i < 5; i++) await next();
  await send();
  await send();
  state.totals.downloadTotal++;
  await send();
  await send();
  await send();
  assert.deepEqual(signals, []);
  await send();
  await send();
  assert.deepEqual(signals, [{ engine: state.engine, source: 'stall' }]);
  state.rows = [];
  await next();
  state.rows = [{ id: 'new NIC', down: 1, up: 2 }];
  await next();
  await next();
  assert.deepEqual(
    signals.map((s) => s.source),
    ['stall', 'network', 'network'],
  );
  state.mode = 'direct';
  state.rows = [];
  await next();
  await send();
  await send();
  await send();
  assert.equal(signals.length, 3);
});
