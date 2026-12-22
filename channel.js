'use strict';
const { randomBytes, createCipheriv, createDecipheriv } = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const { join } = require('node:path');
const { once } = require('node:events');

// Per-launch key, shared only via the installer-protected directory. Bind each
// response to the original request. The client never accepts plaintext errors.
function seal(key, context, value) {
  const iv = randomBytes(12);
  const cipher = createCipheriv('aes-256-gcm', key, iv);
  cipher.setAAD(Buffer.from(context));
  const data = Buffer.concat([cipher.update(JSON.stringify(value), 'utf8'), cipher.final()]);
  return Buffer.concat([iv, cipher.getAuthTag(), data]);
}
function open(key, context, buf) {
  const dec = createDecipheriv('aes-256-gcm', key, buf.subarray(0, 12));
  dec.setAuthTag(buf.subarray(12, 28));
  dec.setAAD(Buffer.from(context));
  return JSON.parse(Buffer.concat([dec.update(buf.subarray(28)), dec.final()]));
}
function atomic(file, value) {
  const tmp = file + '.tmp';
  fs.writeFileSync(tmp, JSON.stringify(value), { mode: 0o600, flush: true });
  fs.renameSync(tmp, file);
}
async function serve(dir, handle) {
  const key = randomBytes(32);
  const seen = new Map();
  const server = http.createServer({ requestTimeout: 10000, headersTimeout: 5000 }, async (req, res) => {
    try {
      if (
        req.url !== '/rpc' ||
        req.method !== 'POST' ||
        req.headers.origin ||
        !(Number(req.headers['content-length']) <= 3000000)
      )
        throw Error();
      const parts = [];
      for await (const chunk of req) parts.push(chunk);
      const packet = Buffer.concat(parts);
      const nonce = packet.subarray(0, 12).toString('hex');
      const { time, command, data } = open(key, 'request', packet);
      const now = Date.now();
      for (const [id, expires] of seen) if (expires < now) seen.delete(id);
      if (!Number.isFinite(time) || Math.abs(time - now) > 30000 || seen.has(nonce) || seen.size > 1000)
        throw Error();
      seen.set(nonce, time + 30000);
      let result;
      try {
        result = { value: await handle(command, data) };
      } catch (err) {
        result = { error: /^[А-ЯЁ]/.test(err.message) ? err.message : 'Ошибка фонового процесса.' };
      }
      res.setHeader('Content-Type', 'application/octet-stream');
      res.end(seal(key, nonce, result));
    } catch {
      res.writeHead(403);
      res.end();
    }
  });
  server.maxConnections = 32;
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  atomic(join(dir, 'session.json'), { port: server.address().port, key: key.toString('hex') });
  return server;
}
async function request(dir, command, data) {
  let result;
  try {
    const info = JSON.parse(fs.readFileSync(join(dir, 'session.json'), 'utf8'));
    const key = Buffer.from(info.key, 'hex');
    const packet = seal(key, 'request', { time: Date.now(), command, data });
    const response = await fetch('http://127.0.0.1:' + Number(info.port) + '/rpc', {
      method: 'POST',
      body: packet,
      redirect: 'error',
      signal: AbortSignal.timeout(command === 'state' ? 3500 : 45000),
    });
    result = open(key, packet.subarray(0, 12).toString('hex'), Buffer.from(await response.arrayBuffer()));
  } catch {
    throw new Error('Нет связи с фоновой задачей VPN Tester. Проверьте установку и права пользователя.');
  }
  if (result.error) throw new Error(result.error);
  return result.value;
}
module.exports = { serve, request, atomic };
