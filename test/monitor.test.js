'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { setImmediate: nextTurn } = require('node:timers/promises');
const { Monitor } = require('../monitor');

function setup(values = { a: 10, b: 20, c: 30 }, options = {}) {
  const calls = [];
  const selected = [];
  const states = [];
  const monitor = new Monitor({
    ids: Object.keys(values),
    intervalMs: 0,
    probe: async (id) => {
      calls.push(id);
      const n = Array.isArray(values[id]) ? values[id].shift() : values[id];
      if (n === -1) throw new Error('test failure');
      return n;
    },
    select: async (id) => selected.push(id),
    onChange: (state) => states.push(state),
    ...options,
  });
  return { monitor, calls, selected, states, values };
}

test('median and two successes required, with deterministic tie breaking', async () => {
  const { monitor, selected } = setup({
    unstable: [1, -1, -1],
    spike: [30, 1, 200],
    first: [25, 300, 22],
    second: [25, 20, -1],
    invalid: [NaN, Infinity],
  });
  const result = await monitor.start();
  assert.equal(result.phase, 'online');
  assert.deepEqual(result.pings, { unstable: -1, spike: 30, first: 25, second: 25, invalid: -1 });
  assert.deepEqual(selected, ['first']);
  assert.equal((await monitor.start()).activeId, 'first');
  assert.deepEqual(selected, ['first']);
});

test('one missed check does not switch, two consecutive misses trigger the second fastest', async () => {
  const { monitor, values, selected, states, calls } = setup({ c: 30, b: 20, a: 10 });
  await monitor.start();
  values.a = [-1, 20, -1, -1];
  for (const phase of ['degraded', 'online', 'degraded', 'online']) {
    assert.equal((await monitor.tick()).phase, phase);
  }
  assert.ok(states.some((s) => s.phase === 'switching'));
  assert.equal(calls.at(-1), 'b');
  assert.deepEqual(selected, ['a', 'b']);
  values.a = 3;
  await monitor.testAll();
  await monitor.tick();
  assert.deepEqual(selected, ['a', 'b']);
  assert.equal(states[1].pings.a, 10); // snapshots never change
});

test('rechecks backup before selection, skips failed switches and recovers after complete outage', async () => {
  const attempts = [];
  const { monitor, values } = setup(
    { a: 11, b: 22, c: 33, d: -1 },
    {
      select: async (id) => {
        attempts.push(id);
        if (id === 'c') throw Error('unavailable selector');
      },
    },
  );
  await monitor.start();
  Object.assign(values, { a: -1, b: -1, d: 60 });
  await monitor.tick();
  assert.equal((await monitor.tick()).activeId, 'd');
  assert.deepEqual(attempts, ['a', 'c', 'd']);
  Object.assign(values, { c: -1, d: -1 });
  await monitor.tick();
  const down = await monitor.tick();
  assert.equal(down.phase, 'offline');
  assert.equal(down.activeId, null);
  Object.assign(values, { a: 50, c: 10, d: 30 });
  assert.equal((await monitor.tick()).activeId, 'd');
  assert.deepEqual(attempts, ['a', 'c', 'd', 'c', 'd']);
});

test('initially offline, then network restored', async () => {
  const { monitor, values } = setup({ a: -1 });
  assert.equal((await monitor.start()).phase, 'offline');
  values.a = 15;
  assert.equal((await monitor.tick()).activeId, 'a');
});

test('manual selection does not turn off automatic failover, rejected choice preserves active server', async () => {
  const { monitor, selected, values } = setup();
  await monitor.start();
  values.b = -1;
  await assert.rejects(monitor.manual('b'), /недоступен/);
  await assert.rejects(monitor.manual('x'), /не найден/);
  assert.equal(monitor.snapshot().activeId, 'a');
  await monitor.manual('c');
  values.c = -1;
  await monitor.tick();
  await monitor.tick();
  assert.deepEqual(selected, ['a', 'c', 'a']);
});

test('manual-only mode stays pinned, recovers in place and never selects failed choice', async () => {
  const { monitor, selected, values } = setup({ a: -1, b: 20 }, { auto: false });
  await assert.rejects(monitor.manual('a'), /недоступен/);
  await monitor.tick();
  assert.deepEqual(selected, []);
  await monitor.manual('b');
  Object.assign(values, { a: 10, b: -1 });
  await monitor.tick();
  assert.equal((await monitor.tick()).phase, 'offline');
  values.b = 45;
  assert.equal((await monitor.tick()).phase, 'online');
  assert.deepEqual(selected, ['b']);
});

test('offline test does not connect and parallelism is bounded across operations', async () => {
  let count = 0,
    peak = 0;
  const { monitor, selected } = setup(undefined, {
    concurrency: 2,
    probe: async () => {
      peak = Math.max(peak, ++count);
      await nextTurn();
      --count;
      return 12;
    },
  });
  const [delays] = await Promise.all([monitor.testAll(), monitor.testAll()]);
  assert.deepEqual(delays, { a: 12, b: 12, c: 12 });
  assert.equal(peak, 2);
  assert.deepEqual(selected, []);
  assert.equal(monitor.snapshot().phase, 'stopped');
});

test('stop unblocks pending and queued work and prevents old results overwriting restart', async () => {
  const task = Promise.withResolvers();
  let hang = true;
  const { monitor, selected } = setup(
    { a: 10, b: 20 },
    {
      probe: (id) => (hang ? task.promise : id === 'a' ? 100 : 10),
    },
  );
  const first = monitor.start();
  const queued = monitor.manual('a');
  await nextTurn();
  monitor.stop();
  await Promise.all([first, queued]);
  assert.equal(monitor.snapshot().phase, 'stopped');
  hang = false;
  await monitor.start();
  task.resolve(55);
  await nextTurn();
  assert.deepEqual(selected, ['b']);
  assert.equal(monitor.snapshot().activeId, 'b');
  assert.equal(monitor.snapshot().pings.a, 100);
});

test('stop during selection never reports a late connection', async () => {
  const task = Promise.withResolvers();
  const { monitor, states } = setup(undefined, { select: () => task.promise });
  const running = monitor.start();
  await nextTurn();
  monitor.stop();
  await running;
  task.resolve();
  await nextTurn();
  assert.ok(!states.some((s) => s.phase === 'online'));
  assert.equal(monitor.snapshot().activeId, null);
});

test('automatic checks run without user action and stop cancels the timer', async () => {
  const recovered = Promise.withResolvers();
  const { monitor, calls, values } = setup(
    { a: 10, b: 20 },
    {
      intervalMs: 2,
      onChange: (state) => {
        if (state.activeId === 'b') recovered.resolve();
      },
    },
  );
  const timeout = setTimeout(() => recovered.reject(new Error('failover timeout')), 1500);
  try {
    await monitor.start();
    values.a = -1;
    await recovered.promise;
  } finally {
    clearTimeout(timeout);
    monitor.stop();
  }
  const total = calls.length;
  await new Promise((resolve) => setTimeout(resolve, 15));
  assert.equal(calls.length, total);
});

test('manual start with auto enabled measures unranked candidates after loss', async () => {
  const { monitor, values, selected } = setup({ first: 20, slower: 15, fastest: 10 });
  await monitor.manual('first');
  values.first = -1;
  await monitor.tick();
  await monitor.tick();
  assert.deepEqual(selected, ['first', 'fastest']);
});

test('healthy VPN stays silent for five minutes and an incident resets the deadline', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1000000 });
  const checks = [];
  const { monitor, calls, selected } = setup(
    { a: 5, b: 10 },
    { intervalMs: undefined, onCheck: (c) => checks.push(c) },
  );
  t.after(() => monitor.stop());
  await monitor.start();
  assert.equal(checks.at(-1).nextAt - Date.now(), 300000);
  calls.length = 0;
  t.mock.timers.tick(299999);
  await nextTurn();
  assert.deepEqual(calls, []);
  t.mock.timers.tick(1);
  await nextTurn();
  assert.deepEqual(calls, ['a']);
  t.mock.timers.tick(180000);
  await Promise.all([monitor.incident('dial'), monitor.incident('dial'), monitor.incident('stall')]);
  assert.equal(checks.at(-1).kind, 'incident');
  assert.equal(checks.at(-1).nextAt - Date.now(), 300000);
  await monitor.incident('dial');
  assert.deepEqual(calls, ['a', 'a']);
  t.mock.timers.tick(120000);
  await nextTurn();
  assert.deepEqual(calls, ['a', 'a']);
  assert.deepEqual(selected, ['a']);
  monitor.stop();
  await monitor.incident('network');
  t.mock.timers.tick(900000);
  await nextTurn();
  assert.equal(calls.length, 2);
});

test('a passive signal triggers rapid confirmation and fresh measurements of every alternative', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1000000 });
  const { monitor, values, selected, calls } = setup(
    { a: 5, b: 15, c: 30, d: -1 },
    { intervalMs: undefined },
  );
  t.after(() => monitor.stop());
  await monitor.start();
  Object.assign(values, { a: -1, b: 20, c: 15, d: 8 });
  calls.length = 0;
  await monitor.incident('stall');
  assert.equal(monitor.snapshot().phase, 'degraded');
  await monitor.incident('network');
  assert.deepEqual(calls, ['a']);
  t.mock.timers.tick(999);
  await nextTurn();
  assert.deepEqual(selected, ['a']);
  t.mock.timers.tick(1);
  await nextTurn();
  assert.deepEqual(selected, ['a', 'd']);
  assert.deepEqual(calls, ['a', 'a', 'b', 'c', 'd']);
  assert.equal(monitor.snapshot().phase, 'online');
});

test('transient failure stays on the same server and network restoration bypasses offline backoff', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1000000 });
  const checks = [];
  const { monitor, values, selected } = setup(
    { a: 5, b: 10 },
    { intervalMs: undefined, onCheck: (c) => checks.push(c) },
  );
  t.after(() => monitor.stop());
  await monitor.start();
  values.a = [-1, 8];
  await monitor.incident('dial');
  t.mock.timers.tick(1000);
  await nextTurn();
  assert.equal(monitor.snapshot().phase, 'online');
  assert.deepEqual(selected, ['a']);
  values.a = values.b = -1;
  await monitor.incident('network');
  t.mock.timers.tick(1000);
  await nextTurn();
  assert.equal(monitor.snapshot().phase, 'offline');
  for (const ms of [5000, 10000, 20000]) {
    assert.equal(checks.at(-1).nextAt - Date.now(), ms);
    t.mock.timers.tick(ms);
    await nextTurn();
  }
  values.b = 17;
  await monitor.incident('network');
  assert.deepEqual(selected, ['a', 'b']);
  assert.equal(checks.at(-1).nextAt - Date.now(), 300000);
});
