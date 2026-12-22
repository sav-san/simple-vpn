'use strict';

const { domainToASCII } = require('node:url');
const dns = require('node:dns');
const net = require('node:net');
const https = require('node:https');

const MAX_BYTES = 2 * 1024 * 1024;
const MAX_SERVERS = 256;
const MAX_LINK = 16384;

// Only construct known outbound fields. Never splice subscription JSON into the core config.
function requireValid(value) {
  if (!value) throw new Error('Неподдерживаемый профиль');
}

function base64(text) {
  requireValid(/^[A-Za-z0-9+/_-]+={0,2}$/.test(text));
  return new TextDecoder('utf-8', { fatal: true }).decode(Buffer.from(text, 'base64'));
}

function label(value) {
  return Array.from(
    String(value || '')
      .replace(/[\p{Cc}\u202A-\u202E\u2066-\u2069]/gu, '')
      .trim(),
  )
    .slice(0, 120)
    .join('');
}

function field(value) {
  requireValid(typeof value === 'string' && !/[\p{Cc}\uFFFD]/u.test(value));
  return value;
}

function host(value) {
  const name = field(value).replace(/^\[(.+)\]$/, '$1');
  if (net.isIP(name) && !name.includes('%')) return name;
  requireValid(!/[\s/\\@?#:]/u.test(name));
  const result = domainToASCII(name).replace(/\.$/, '');
  requireValid(result && result.length <= 253 && result.split('.').every((p) => /^[\w-]{1,63}$/.test(p)));
  return result;
}

function integer(value, max) {
  requireValid(/^\d+$/.test(String(value)) && Number(value) <= max);
  return Number(value);
}

function endpoint(type, address, port) {
  const server_port = integer(port, 65535);
  requireValid(server_port > 0);
  return { type, server: host(address), server_port };
}

function uuid(value) {
  const raw = field(value);
  requireValid(/^(?:[a-f\d]{32}|[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12})$/i.test(raw));
  return raw;
}

function tlsOptions(mode, q, type) {
  requireValid(['tls', 'reality'].includes(mode));
  const tls = { enabled: true };
  const sni = q.sni || q.peer || q.serverName;
  if (sni) tls.server_name = host(sni);
  if (q.alpn) {
    tls.alpn = field(q.alpn)
      .split(',')
      .map((s) => s.trim());
    requireValid(tls.alpn.every((item) => item && Buffer.byteLength(item) <= 255));
  }
  if (mode === 'reality') {
    const key = field(q.pbk || q.publicKey);
    const short = field(q.sid || q.shortId || '');
    requireValid(
      type === 'vless' && sni && /^[a-z\d_-]{43}=?$/i.test(key) && /^(?:[a-f\d]{2}){0,8}$/i.test(short),
    );
    tls.reality = { enabled: true, public_key: key.slice(0, 43), short_id: short };
  }
  if ((q.fp && q.fp !== 'none') || mode === 'reality') {
    const fingerprint = q.fp || 'chrome';
    requireValid(
      type !== 'hysteria2' &&
        [
          'chrome',
          'firefox',
          'edge',
          'safari',
          '360',
          'qq',
          'ios',
          'android',
          'random',
          'randomized',
        ].includes(fingerprint),
    );
    tls.utls = { enabled: true, fingerprint };
  }
  return tls;
}

function configure(out, q, mode) {
  for (const flag of [q.insecure, q.allowInsecure, q.skipCertVerify]) {
    requireValid(!flag || ['false', '0'].includes(String(flag).toLowerCase()));
  }
  requireValid(!q.pinSHA256 && !q.pcs && !q.pinnedPeerCertificateChainSha256 && !q.ech);
  if (mode && mode !== 'none') out.tls = tlsOptions(mode, q, out.type);
  else requireValid(!q.pbk && !q.publicKey && out.type !== 'hysteria2' && out.type !== 'trojan');

  if (out.type === 'hysteria2') {
    if (q.obfs) {
      requireValid(q.obfs === 'salamander' && q['obfs-password']);
      out.obfs = { type: 'salamander', password: field(q['obfs-password']) };
    }
    return;
  }
  const type = q.type || 'tcp';
  if (type === 'tcp' || type === 'raw') {
    requireValid(!q.headerType || q.headerType === 'none');
    return;
  }
  requireValid(!out.flow);
  const path = field(q.path || '/');
  const authority = field(q.host || '');
  if (type === 'ws') {
    const early = path.match(/\?ed=(\d+)$/);
    out.transport = { type, path };
    if (authority) out.transport.headers = { Host: authority };
    if (early) {
      out.transport.path = path.slice(0, early.index) || '/';
      out.transport.max_early_data = integer(early[1], 65535);
      out.transport.early_data_header_name = 'Sec-WebSocket-Protocol';
    }
  } else if (type === 'grpc') {
    requireValid(!q.mode || q.mode === 'gun');
    out.transport = { type, service_name: field(q.serviceName || '') };
  } else if (type === 'httpupgrade') {
    out.transport = { type, path, host: authority };
  } else if (type === 'http' || type === 'h2') {
    out.transport = { type: 'http', path };
    if (authority) out.transport.host = authority.split(',').map((name) => host(name.trim()));
  } else {
    throw new Error('Транспорт не поддерживается');
  }
}

function vmess(payload) {
  const p = JSON.parse(base64(payload));
  const out = endpoint('vmess', p.add, p.port);
  out.uuid = uuid(p.id);
  out.security = p.scy || 'auto';
  requireValid(['auto', 'none', 'zero', 'aes-128-gcm', 'chacha20-poly1305'].includes(out.security));
  out.alter_id = integer(p.aid || 0, 65535);
  configure(
    out,
    {
      type: p.net,
      headerType: p.type,
      host: p.host,
      path: p.path,
      serviceName: p.path,
      sni: p.sni || p.host?.split(',')[0],
      alpn: p.alpn,
      fp: p.fp,
      allowInsecure: p.allowInsecure,
      insecure: p.insecure,
      skipCertVerify: p.skipCertVerify,
    },
    p.tls,
  );
  return { name: label(p.ps) || out.server, outbound: out };
}

function shadowsocks(payload) {
  const part = payload.split('?')[0]; // SIP002 or legacy base64(method:pass@host:port)
  requireValid(
    !payload.includes('?') || !new URLSearchParams(payload.slice(part.length + 1)).has('plugin'),
  );
  const decoded = part.includes('@') ? part : base64(part);
  const at = decoded.lastIndexOf('@');
  requireValid(at > 0);
  const location = new URL('ss://' + decoded.slice(at + 1));
  requireValid(['', '/'].includes(location.pathname));
  const out = endpoint('shadowsocks', decodeURIComponent(location.hostname), location.port);
  let auth = decoded.slice(0, at);
  if (part.includes('@')) {
    auth = decodeURIComponent(auth);
    if (!auth.includes(':')) auth = base64(auth);
  }
  const split = auth.indexOf(':');
  requireValid(split > 0 && split < auth.length - 1);
  out.method = auth.slice(0, split);
  out.password = field(auth.slice(split + 1));
  requireValid(
    [
      'aes-128-gcm',
      'aes-192-gcm',
      'aes-256-gcm',
      'chacha20-ietf-poly1305',
      'xchacha20-ietf-poly1305',
      '2022-blake3-aes-128-gcm',
      '2022-blake3-aes-256-gcm',
      '2022-blake3-chacha20-poly1305',
    ].includes(out.method),
  );
  if (out.method.startsWith('2022-')) {
    const size = out.method.includes('128') ? 16 : 32;
    const keys = out.password.split(':');
    requireValid(
      keys.every((key) => {
        const bytes = Buffer.from(key, 'base64');
        return bytes.length === size && bytes.toString('base64') === key;
      }),
    );
    requireValid(keys.length === 1 || !out.method.includes('chacha20'));
  }
  return out;
}

function vless(out, id, q) {
  requireValid(!q.encryption || q.encryption === 'none');
  out.uuid = uuid(id);
  if (q.flow) {
    requireValid(q.flow === 'xtls-rprx-vision' && ['tls', 'reality'].includes(q.security));
    out.flow = q.flow;
  }
}

function onlyFields(obj, allowed) {
  requireValid(obj && typeof obj === 'object' && !Array.isArray(obj));
  requireValid(Object.keys(obj).every((k) => allowed.includes(k)));
}

function one(items) {
  requireValid(Array.isArray(items) && items.length === 1);
  return items[0];
}

// Extract one independent VLESS endpoint per Xray profile. Discard the whole
// surrounding config (DNS, listeners, logs and routes). Do not flatten chains.
function xrayProfile(profile) {
  const entries = profile.protocol ? [profile] : profile.outbounds;
  requireValid(Array.isArray(entries));
  const proxy = one(entries.filter((o) => !['freedom', 'blackhole', 'dns'].includes(o.protocol)));
  requireValid(proxy.protocol === 'vless');
  onlyFields(proxy, ['protocol', 'tag', 'remarks', 'settings', 'streamSettings', 'mux']);
  if (proxy.mux) requireValid(proxy.mux.enabled === false);
  onlyFields(proxy.settings, ['vnext']);
  const target = one(proxy.settings.vnext);
  onlyFields(target, ['address', 'port', 'users']);
  const user = one(target.users);
  onlyFields(user, ['id', 'encryption', 'flow', 'email', 'level', 'security']);
  requireValid(!user.security || ['auto', 'none'].includes(user.security));
  const stream = proxy.streamSettings;
  const security = stream.security;
  const transport = stream.network || 'tcp';
  requireValid(['reality', 'tls'].includes(security) && ['tcp', 'raw'].includes(transport));
  const tlsKey = security + 'Settings';
  onlyFields(stream, ['network', 'security', tlsKey, 'tcpSettings', 'rawSettings']);
  for (const tcp of [stream.tcpSettings, stream.rawSettings]) {
    if (!tcp) continue;
    onlyFields(tcp, ['header', 'acceptProxyProtocol']);
    requireValid(!tcp.acceptProxyProtocol && (!tcp.header || tcp.header.type === 'none'));
  }
  const tls = stream[tlsKey];
  const fields = ['serverName', 'fingerprint', 'alpn', 'allowInsecure'];
  if (security === 'reality') {
    fields.push('publicKey', 'password', 'shortId', 'spiderX', 'show');
    requireValid(!tls.spiderX || tls.spiderX === '/');
    requireValid(!tls.password || !tls.publicKey || tls.password === tls.publicKey);
  }
  onlyFields(tls, fields);
  const alpn = tls.alpn ? tls.alpn.map(field).join(',') : '';
  const out = endpoint('vless', target.address, target.port);
  vless(out, user.id, { encryption: user.encryption, flow: user.flow, security });
  configure(
    out,
    {
      type: transport,
      sni: tls.serverName,
      fp: tls.fingerprint,
      allowInsecure: tls.allowInsecure,
      pbk: tls.publicKey || tls.password,
      sid: tls.shortId,
      alpn,
    },
    security,
  );
  return { name: label(profile.remarks || proxy.remarks) || out.server, outbound: out };
}

function parseLink(line) {
  requireValid(line.length <= MAX_LINK);
  const [uri, ...fragments] = line.split('#');
  const name = label(decodeURIComponent(fragments.join('#')));
  const scheme = uri.split('://', 1)[0].toLowerCase();
  const payload = uri.slice(scheme.length + 3);
  if (scheme === 'vmess') return vmess(payload);
  if (scheme === 'ss') {
    const out = shadowsocks(payload);
    return { name: name || out.server, outbound: out };
  }
  const type = scheme === 'hy2' ? 'hysteria2' : scheme;
  requireValid(['vless', 'trojan', 'hysteria2'].includes(type));
  const url = new URL(uri);
  requireValid(url.username && ['', '/'].includes(url.pathname));
  const q = Object.fromEntries(url.searchParams);
  const out = endpoint(
    type,
    decodeURIComponent(url.hostname),
    url.port || (type === 'hysteria2' ? 443 : ''),
  );
  const user = decodeURIComponent(url.username);
  if (type === 'vless') {
    requireValid(!url.password);
    vless(out, user, q);
  } else {
    out.password = field(user + (url.password ? ':' + decodeURIComponent(url.password) : ''));
  }
  configure(out, q, q.security || (type === 'vless' ? 'none' : 'tls'));
  return { name: name || out.server, outbound: out };
}

function parseDetailed(text) {
  if (typeof text !== 'string' || Buffer.byteLength(text) > MAX_BYTES) {
    throw new Error('Ожидается текстовая подписка размером до 2 МБ.');
  }
  let body = text.trim();
  const looksLikeJson = (value) => value.startsWith('{') || value.startsWith('[');
  if (!body.includes('://') && !looksLikeJson(body)) {
    try {
      body = base64(body.replace(/\s/g, '')).trim();
    } catch {
      body = '';
    }
  }
  const servers = [];
  let skipped = 0;
  if (looksLikeJson(body)) {
    let data;
    try {
      data = JSON.parse(body);
    } catch {
      throw new Error('Не удалось прочитать JSON подписки.');
    }
    const items = Array.isArray(data) ? data : [data];
    if (items.length > 4096) throw new Error('В подписке слишком много записей.');
    for (const item of items) {
      if (servers.length >= MAX_SERVERS) {
        skipped++;
        continue;
      }
      try {
        servers.push(xrayProfile(item));
      } catch {
        skipped++;
      }
    }
    if (!servers.length)
      throw new Error(
        'Поддерживается извлечение отдельных серверов VLESS TCP с REALITY или TLS из JSON Xray.',
      );
    return { servers, skipped, extracted: servers.length };
  }
  for (const item of body.split(/[\r\n]+/)) {
    const line = item.trim();
    if (!line || line.startsWith('#')) continue;
    if (servers.length >= MAX_SERVERS || !/^(?:vless|vmess|trojan|ss|hy2|hysteria2):\/\//i.test(line)) {
      skipped++;
      continue;
    }
    try {
      servers.push(parseLink(line));
    } catch {
      skipped++;
    } // Never include a share URL or a parser exception in a user-facing error.
  }
  if (!servers.length)
    throw new Error(
      'Поддерживаемых серверов нет. Нужны ссылки VLESS, VMess, Trojan, Shadowsocks или Hysteria 2, по одной в строке, либо список Base64.',
    );
  return { servers, skipped };
}

function parse(text) {
  return parseDetailed(text).servers;
}

// Resolve and check at connection time, including on each redirect. The HTTPS client uses
// the checked addresses directly so there is no second lookup between validation and use.
const reserved = new net.BlockList();
for (const subnet of [
  '0.0.0.0/8',
  '10.0.0.0/8',
  '100.64.0.0/10',
  '127.0.0.0/8',
  '169.254.0.0/16',
  '172.16.0.0/12',
  '192.0.0.0/24',
  '192.0.2.0/24',
  '192.88.99.0/24',
  '192.168.0.0/16',
  '198.18.0.0/15',
  '198.51.100.0/24',
  '203.0.113.0/24',
  '224.0.0.0/3',
  '2001::/23',
  '2001:db8::/32',
  '2002::/16',
  '3fff::/20',
]) {
  const [addr, bits] = subnet.split('/');
  reserved.addSubnet(addr, Number(bits), net.isIPv6(addr) ? 'ipv6' : 'ipv4');
}
const globalV6 = new net.BlockList();
globalV6.addSubnet('2000::', 3, 'ipv6');

function isPublicIP(address) {
  if (net.isIPv4(address)) return !reserved.check(address, 'ipv4');
  return net.isIPv6(address) && globalV6.check(address, 'ipv6') && !reserved.check(address, 'ipv6');
}

function publicLookup(name, options, done) {
  dns.lookup(name, { ...options, all: true }, (error, records) => {
    if (error || !records.length || records.some((r) => !isPublicIP(r.address))) {
      return done(new Error('Адрес недоступен'));
    }
    if (options.all) done(null, records);
    else done(null, records[0].address, records[0].family);
  });
}

function download(url, signal) {
  const address = url.hostname.replace(/^\[|\]$/g, '');
  requireValid(url.protocol === 'https:' && !url.username && !url.password && url.href.length <= MAX_LINK);
  if (net.isIP(address)) requireValid(isPublicIP(address)); // Literal IPs bypass lookup.
  return new Promise((resolve, reject) => {
    const req = https.get(
      url,
      {
        signal,
        agent: false,
        lookup: publicLookup,
        headers: { 'User-Agent': 'SimpleVPN/0.1.2', 'Accept-Encoding': 'identity' },
      },
      (res) => {
        res.on('error', reject);
        if ([301, 302, 303, 307, 308].includes(res.statusCode) && res.headers.location) {
          resolve({ redirect: res.headers.location });
          res.destroy();
          return;
        }
        const chunks = [];
        let size = 0;
        if (res.statusCode !== 200 || Number(res.headers['content-length']) > MAX_BYTES) {
          reject(new Error('Подписка недоступна'));
          res.destroy();
          return;
        }
        res.on('data', (chunk) => {
          size += chunk.length;
          if (size > MAX_BYTES) {
            reject(new Error('Превышен размер подписки'));
            res.destroy();
          } else chunks.push(chunk);
        });
        res.on('end', () =>
          resolve({ body: Buffer.concat(chunks).toString('utf8'), headers: res.headers }),
        );
      },
    );
    req.on('error', reject);
  });
}

function subscriptionInfo(headers) {
  let title = headers['profile-title'] || '';
  try {
    if (/^base64:/i.test(title)) title = base64(title.slice(7));
    else title = new TextDecoder('utf-8', { fatal: true }).decode(Buffer.from(title, 'latin1'));
  } catch {
    title = '';
  }
  const usage = { upload: 0, download: 0, total: 0, expire: 0 };
  for (const part of (headers['subscription-userinfo'] || '').split(';')) {
    const m = /^(upload|download|total|expire)\s*=\s*(\d+)$/.exec(part.trim().toLowerCase());
    if (m && Number.isSafeInteger(Number(m[2]))) usage[m[1]] = Number(m[2]);
  }
  if (usage.expire > 8640000000000) usage.expire = 0;
  return { title: label(title), usage };
}

async function fetchSubscription(url) {
  const signal = AbortSignal.timeout(15000);
  let result;
  try {
    requireValid(typeof url === 'string' && url.length <= MAX_LINK);
    let next = new URL(url);
    for (let count = 0; count <= 3; count++) {
      result = await download(next, signal);
      if (!result.redirect) break;
      next = new URL(result.redirect, next);
    }
    requireValid(!result.redirect);
  } catch {
    throw new Error(
      signal.aborted
        ? 'Время ожидания подписки истекло.'
        : 'Не удалось получить подписку. Проверьте публичную HTTPS-ссылку и доступ к сети. Допустимый размер файла до 2 МБ.',
    );
  }
  return { ...parseDetailed(result.body), ...subscriptionInfo(result.headers) };
}

module.exports = { parse, parseDetailed, fetchSubscription };
