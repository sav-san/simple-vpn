'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const https = require('node:https');
const dns = require('node:dns');
const { Readable } = require('node:stream');
const { EventEmitter } = require('node:events');
const { parse, parseDetailed, fetchSubscription } = require('../profiles');

const id = 'bf000d23-0752-40b4-affe-68f7707a9661';
const key = 'jNXHt1yRo0vDuchQlIP6Z0ZvjT3KtzVI-T4E7RoLJS0';
const endpoint = 'vless://' + id + '@example.org:443';
const reality =
  endpoint +
  '?type=tcp&security=reality&flow=xtls-rprx-vision&sni=example.net&fp=chrome&pbk=' +
  key +
  '&sid=0123#%F0%9F%87%B1%F0%9F%87%BB%20Latvia';
const b64 = (s) => Buffer.from(s).toString('base64');
const vmess =
  'vmess://' +
  b64(
    JSON.stringify({
      id,
      v: '2',
      ps: 'Стокгольм',
      add: 'example.org',
      port: '443',
      net: 'ws',
      type: 'none',
      tls: 'tls',
      host: 'example.net',
      path: '/app?ed=2048',
      aid: '0',
      detour: 'direct',
      tag: 'vpn',
      certificate_path: 'secret',
    }),
  );
const trojan = 'trojan://p%40ss%3Aword@[2001:db8::1]:443?type=grpc&serviceName=tunnel&sni=example.com#Test';
const hy2 = 'hy2://user:pass@example.com?obfs=salamander&obfs-password=secret';
const modern = 'ss://' + b64('aes-128-gcm:x:y') + '@example.com:8388#Test';
const legacy = 'ss://' + b64('aes-128-gcm:x:y@example.com:8388') + '#Test';

test('VLESS Reality maps into sing-box TLS + uTLS fields', () => {
  const [profile] = parse(reality);
  assert.deepEqual(profile, {
    name: '🇱🇻 Latvia',
    outbound: {
      type: 'vless',
      server: 'example.org',
      server_port: 443,
      uuid: id,
      flow: 'xtls-rprx-vision',
      tls: {
        enabled: true,
        server_name: 'example.net',
        reality: { enabled: true, public_key: key, short_id: '0123' },
        utls: { enabled: true, fingerprint: 'chrome' },
      },
    },
  });
});

test('base64 subscriptions, line wrapping, explicit fields only, mixed supported and unsupported entries', () => {
  const text = ['# title', vmess, endpoint + '?type=xhttp', 'garbage', trojan, hy2].join('\r\n');
  const { servers, skipped } = parseDetailed(
    b64(text)
      .match(/.{1,76}/g)
      .join('\n'),
  );
  assert.equal(servers.length, 3);
  assert.equal(skipped, 2);
  assert.equal(servers[0].name, 'Стокгольм');
  assert.deepEqual(servers[0].outbound, {
    type: 'vmess',
    server: 'example.org',
    server_port: 443,
    uuid: id,
    security: 'auto',
    alter_id: 0,
    tls: { enabled: true, server_name: 'example.net' },
    transport: {
      type: 'ws',
      path: '/app',
      headers: { Host: 'example.net' },
      max_early_data: 2048,
      early_data_header_name: 'Sec-WebSocket-Protocol',
    },
  });
  assert.equal(servers[1].outbound.password, 'p@ss:word');
  assert.equal(servers[1].outbound.server, '2001:db8::1');
  assert.deepEqual(servers[1].outbound.transport, { type: 'grpc', service_name: 'tunnel' });
  assert.equal(servers[2].outbound.password, 'user:pass');
  assert.equal(servers[2].outbound.server_port, 443);
  assert.equal(servers[2].outbound.obfs.type, 'salamander');
});

test('Shadowsocks SIP002 and legacy format preserve password', () => {
  assert.deepEqual(parse(modern), parse(legacy));
  assert.equal(parse(modern)[0].outbound.password, 'x:y');
});

function xray() {
  return {
    remarks: '🇱🇻 Latvia',
    log: { access: 'some-path' },
    dns: { servers: ['malicious.example'] },
    inbounds: [{ listen: '0.0.0.0', protocol: 'socks' }],
    routing: { rules: [{ network: 'tcp', outboundTag: 'direct' }] },
    outbounds: [
      {
        tag: 'proxy',
        protocol: 'vless',
        mux: { enabled: false },
        settings: {
          vnext: [
            {
              address: 'example.org',
              port: 443,
              users: [{ id, flow: 'xtls-rprx-vision', encryption: 'none' }],
            },
          ],
        },
        streamSettings: {
          network: 'tcp',
          security: 'reality',
          tcpSettings: { header: { type: 'none' } },
          realitySettings: {
            fingerprint: 'chrome',
            publicKey: key,
            serverName: 'example.net',
            shortId: '0123',
          },
        },
      },
      { tag: 'direct', protocol: 'freedom' },
    ],
  };
}

test('JSON extracts only a VLESS endpoint and flags ignored routing and incompatible profiles', () => {
  assert.deepEqual(parse(JSON.stringify(xray())), parse(reality));
  const tls = xray();
  tls.outbounds[0].streamSettings = {
    network: 'raw',
    security: 'tls',
    tlsSettings: { serverName: 'example.net', alpn: ['h2', 'http/1.1'] },
  };
  const invalid = [
    (proxy) => {
      proxy.proxySettings = { tag: 'other' };
    },
    (proxy) => {
      proxy.streamSettings.sockopt = { dialerProxy: 'other' };
    },
    (proxy) => {
      proxy.streamSettings.network = 'xhttp';
    },
    (proxy) => {
      proxy.streamSettings.realitySettings.allowInsecure = true;
    },
    (proxy) => {
      proxy.streamSettings.realitySettings.certificate_path = '/secret';
    },
    (proxy) => {
      proxy.mux.enabled = true;
    },
    (proxy) => {
      proxy.settings.vnext.push({});
    },
    (proxy) => {
      proxy.settings.vnext[0].users[0].encryption = 'unknown';
    },
    (proxy) => {
      proxy.settings.vnext[0].users[0].flow = 'unknown';
    },
  ].map((edit) => {
    const data = xray();
    edit(data.outbounds[0]);
    return data;
  });
  const mixed = xray();
  mixed.outbounds.push(xray().outbounds[0]);
  const result = parseDetailed(b64(JSON.stringify([xray(), tls, mixed, ...invalid])));
  assert.equal(result.extracted, 2);
  assert.equal(result.skipped, invalid.length + 1);
  assert.deepEqual(result.servers[0], parse(reality)[0]);
  assert.deepEqual(result.servers[1].outbound.tls, {
    enabled: true,
    server_name: 'example.net',
    alpn: ['h2', 'http/1.1'],
  });
});

test('rejects unknown configs, invalid addresses, insecure TLS settings, unsupported transports and oversized input', () => {
  for (const text of [
    '{"outbounds":[{"type":"direct"}]}',
    'vmess://wrong',
    'vless://secret@example.com:0',
    'vmess://' + b64(JSON.stringify({ id, add: 'example.com', port: 443, scy: 'aes-128-ctr' })),
    endpoint + '?type=kcp',
    endpoint + '?security=tls&allowInsecure=true',
    endpoint + '?type=ws&host=%0D%0A',
    reality.replace(key, 'invalid'),
    reality.replace('0123', '123'),
    endpoint + '?security=unknown',
    modern.replace('#Test', '/?plugin=command'),
    'trojan://xx@bad%2Fhost:33',
    'x'.repeat(2 * 1024 * 1024 + 1),
  ])
    assert.throws(
      () => parse(text),
      (error) => !/secret|@|:33/.test(error.message),
    );
  const result = parseDetailed(Array(257).fill(endpoint).join('\n'));
  assert.equal(result.servers.length, 256);
  assert.equal(result.skipped, 1);
});

function mockDownload(t, handler) {
  t.mock.method(https, 'get', (url, opts, cb) => {
    const { body = '', headers = {}, status = 200 } = handler(url, opts);
    cb(Object.assign(Readable.from([Buffer.from(body)]), { statusCode: status, headers }));
    return new EventEmitter();
  });
}

test('fetch follows HTTPS redirect and parses metadata and base64 title', async (t) => {
  mockDownload(t, (url) =>
    url.pathname === '/start'
      ? { status: 302, headers: { location: '/list' } }
      : {
          body: b64(reality),
          headers: {
            'profile-title': 'base64:' + b64('Серверы'),
            'subscription-userinfo': 'upload=8; download=22; total=1000; expire=1795000000; bogus=1',
          },
        },
  );
  const result = await fetchSubscription('https://example.com/start');
  assert.deepEqual(result, {
    servers: parse(reality),
    skipped: 0,
    title: 'Серверы',
    usage: { upload: 8, download: 22, total: 1000, expire: 1795000000 },
  });
});

test('HTTPS only, public IPs, checked DNS, no secrets in errors, limited redirects and payload', async (t) => {
  let count = 0,
    lookup;
  mockDownload(t, (url, opts) => {
    count++;
    lookup = opts.lookup;
    if (url.pathname === '/large') return { body: Buffer.alloc(2 * 1024 * 1024 + 1) };
    return {
      status: 302,
      headers: { location: url.pathname === '/loop' ? '/loop' : 'https://127.0.0.1/secret' },
    };
  });
  for (const url of [
    'http://example.org',
    'https://user:pass@example.org',
    'https://[::1]',
    'https://0x7f000001',
    'https://192.168.3.5',
    'https://[::ffff:127.0.0.1]',
  ]) {
    await assert.rejects(fetchSubscription(url + '/secret'), (e) => !/secret|pass/.test(e.message));
  }
  assert.equal(count, 0);
  await assert.rejects(
    fetchSubscription('https://example.org/secret'),
    (e) => !e.message.includes('secret'),
  );
  assert.equal(count, 1);
  await assert.rejects(fetchSubscription('https://example.org/loop'));
  assert.equal(count, 5);
  await assert.rejects(fetchSubscription('https://example.org/large'), /HTTPS/);
  const records = [{ address: '1.1.1.1', family: 4 }];
  t.mock.method(dns, 'lookup', (name, opts, cb) => cb(null, records));
  lookup('example.org', { all: true }, (err, got) => {
    assert.ifError(err);
    assert.deepEqual(got, records);
  });
  records.push({ address: '10.0.0.1', family: 4 });
  lookup('example.org', { all: true }, (err) => assert.ok(err));
});

if (process.env.SING_BOX)
  test('sing-box accepts each supported outbound', () => {
    const links = [
      reality,
      vmess,
      modern,
      trojan,
      hy2,
      endpoint + '?type=httpupgrade&security=tls',
      endpoint + '?type=http&host=example.com&path=%2F',
      endpoint + '?type=ws&security=tls',
    ];
    const outbounds = links.map((uri, i) => ({ ...parse(uri)[0].outbound, tag: 'test-' + i }));
    const result = spawnSync(process.env.SING_BOX, ['check', '-c', 'stdin'], {
      input: JSON.stringify({ outbounds }),
      encoding: 'utf8',
    });
    assert.equal(result.status, 0, result.stderr + result.stdout);
  });
