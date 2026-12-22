'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');
const https = require('node:https');
const { execFileSync } = require('node:child_process');
const { mkdtempSync, readFileSync, rmSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const net = require('node:net');
const { once } = require('node:events');
const { Engine } = require('../engine');
const { Monitor } = require('../monitor');

const loopback = '127.0.0.1';

async function listen(t, server) {
  const sockets = new Set();
  server.on('connection', (socket) => {
    sockets.add(socket);
    socket.on('error', () => socket.destroy());
    socket.once('close', () => sockets.delete(socket));
  });
  server.listen(0, loopback);
  await once(server, 'listening');
  t.after(async () => {
    for (const socket of sockets) socket.destroy();
    await new Promise((resolve) => server.close(resolve));
  });
  return server.address().port;
}

// Forward CONNECT only to the loopback origin, never to an arbitrary host.
async function proxy(t, id, origin, delay) {
  const server = http.createServer();
  const endpoint = { up: true, requests: 0 };
  server.on('connect', (req, downstream, head) => {
    if (req.url !== loopback + ':' + origin) return downstream.destroy();
    endpoint.requests++;
    if (!endpoint.up) return downstream.destroy();
    const upstream = net.connect(origin, loopback);
    downstream.once('close', () => upstream.destroy());
    upstream.once('error', () => downstream.destroy());
    upstream.once('connect', () => {
      setTimeout(() => {
        if (downstream.destroyed) return;
        downstream.write('HTTP/1.1 200 Connection Established\r\n\r\n');
        if (head.length) upstream.write(head);
        upstream.pipe(downstream).pipe(upstream);
      }, delay);
    });
  });
  const port = await listen(t, server);
  endpoint.profile = { id, outbound: { type: 'http', server: loopback, server_port: port } };
  return endpoint;
}

test(
  'live sing-box: probe through local peers, switch selector, survive outage and recover',
  {
    skip:
      !process.env.SING_BOX && 'Set SING_BOX to the path of a sing-box executable with Clash API support',
    timeout: 30000,
  },
  async (t) => {
    // The Clash API requires HTTPS. Trust a one-use localhost certificate
    // for the core process without touching the machine's trust store.
    const dir = mkdtempSync(join(tmpdir(), 'simplevpn-'));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const keyFile = join(dir, 'key.pem');
    const certFile = join(dir, 'cert.pem');
    execFileSync(
      'openssl',
      [
        'req',
        '-new',
        '-x509',
        '-nodes',
        '-days',
        '1',
        '-newkey',
        'ec',
        '-pkeyopt',
        'ec_paramgen_curve:prime256v1',
        '-keyout',
        keyFile,
        '-out',
        certFile,
        '-subj',
        '/CN=localhost',
        '-addext',
        'subjectAltName=IP:127.0.0.1',
      ],
      { stdio: 'pipe' },
    );
    let hits = 0;
    const origin = await listen(
      t,
      https.createServer(
        {
          key: readFileSync(keyFile),
          cert: readFileSync(certFile),
        },
        (req, res) => {
          hits++;
          res.writeHead(req.url === '/generate_204' ? 204 : 404, { Connection: 'close' });
          res.end();
        },
      ),
    );
    const slow = await proxy(t, 'slow', origin, 180);
    const backup = await proxy(t, 'backup', origin, 85);
    const fast = await proxy(t, 'fast', origin, 5);
    const peers = [slow, backup, fast];
    const servers = peers.map((peer) => peer.profile);

    // Replace TUN with a loopback-only inbound and retarget the probe destination.
    // Keep the real selector, proxy data path, error stream and controller.
    const temp = net.createServer().listen(0, loopback);
    await once(temp, 'listening');
    const inbound = temp.address().port;
    await new Promise((resolve) => temp.close(resolve));
    class LocalEngine extends Engine {
      configuration(opts) {
        const config = super.configuration(opts);
        config.inbounds = [{ type: 'http', listen: loopback, listen_port: inbound }];
        return config;
      }
      api(route, ...args) {
        if (route.includes('/delay?')) {
          const [path, query] = route.split('?');
          const params = new URLSearchParams(query);
          params.set('url', 'https://' + loopback + ':' + origin + '/generate_204');
          route = path + '?' + params;
        }
        return super.api(route, ...args);
      }
    }

    const incident = Promise.withResolvers();
    const switched = Promise.withResolvers();
    const engine = new LocalEngine(
      process.env.SING_BOX,
      () => assert.fail('Unexpected exit'),
      (source) => incident.resolve(monitor.incident(source)),
    );
    t.after(() => engine.stop());
    const oldCert = process.env.SSL_CERT_FILE;
    try {
      process.env.SSL_CERT_FILE = certFile;
      await engine.start({
        servers: [{ ...fast.profile, id: 'excluded' }, ...servers],
        selectionIds: servers.map((server) => server.id),
        selectedId: 'fast',
        probeOnly: true,
      });
    } finally {
      if (oldCert === undefined) delete process.env.SSL_CERT_FILE;
      else process.env.SSL_CERT_FILE = oldCert;
    }
    const selection = async () => (await engine.api('VPN', 2000)).now;
    const totals = await engine.connections();
    assert.equal(totals.downloadTotal, 0);
    assert.equal(totals.uploadTotal, 0);
    await assert.rejects(engine.select('excluded'));
    assert.ok((await engine.probe('excluded')) >= 0);
    assert.equal(await selection(), 'WAIT');
    const monitor = new Monitor({
      ids: servers.map((server) => server.id),
      onChange: (state) => {
        if (state.activeId === 'backup') switched.resolve(state);
      },
      probe: (id) => engine.probe(id),
      select: (id) => engine.select(id),
    });
    t.after(() => monitor.stop());

    const initial = await monitor.start();
    assert.equal(initial.phase, 'online');
    assert.equal(initial.activeId, 'fast');
    assert.equal(await selection(), 'fast');
    assert.ok(initial.pings.fast < initial.pings.backup && initial.pings.backup < initial.pings.slow);
    for (const peer of peers) assert.ok(peer.requests >= 3);
    assert.ok(hits >= 9);

    fast.up = false;
    const socket = net.connect(inbound, loopback);
    t.after(() => socket.destroy());
    socket.on('error', () => socket.destroy());
    socket.write(
      'CONNECT ' + loopback + ':' + origin + ' HTTP/1.1\r\nHost: ' + loopback + ':' + origin + '\r\n\r\n',
    );
    assert.equal((await incident.promise).phase, 'degraded');
    assert.equal(await selection(), 'fast');
    assert.equal((await switched.promise).activeId, 'backup');
    assert.equal(await selection(), 'backup');

    backup.up = slow.up = false;
    await monitor.tick();
    assert.equal((await monitor.tick()).phase, 'offline');
    slow.up = true;
    assert.equal((await monitor.tick()).activeId, 'slow');
    assert.equal(await selection(), 'slow');
  },
);

test(
  'core checks full TUN config and rejects invalid candidates before activation',
  { skip: !process.env.SING_BOX },
  async () => {
    const server = { id: 'a', outbound: { type: 'http', server: '127.0.0.1', server_port: 1200 } };
    await Engine.validate(process.env.SING_BOX, { servers: [server] });
    await assert.rejects(
      Engine.validate(process.env.SING_BOX, { servers: [{ ...server, outbound: { type: 'invalid' } }] }),
      /Предыдущие настройки/,
    );
  },
);

test('diagnostics only signal the selected VPN route, without leaking the diagnostic', () => {
  const signals = [];
  const engine = new Engine(
    'unused',
    () => {},
    (...args) => signals.push(args),
  );
  engine.ready = true;
  engine.selected = 'active';
  const failure = (tag) =>
    'ERROR connection: open connection to private.example:443 using outbound/' + tag + ': dial failed';
  engine.diagnostic(failure('direct[direct]'));
  engine.diagnostic(failure('vless[backup]'));
  engine.diagnostic('INFO outbound/vless[active]: outbound connection to private.example:443');
  assert.deepEqual(signals, []);
  engine.diagnostic(failure('vless[active]'));
  engine.diagnostic(failure('selector[VPN]'));
  engine.stopping = true;
  engine.diagnostic(failure('vless[active]'));
  assert.deepEqual(signals, [['dial'], ['dial']]);
});
