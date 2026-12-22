'use strict';
const { spawn } = require('node:child_process');
const net = require('node:net');
const { randomBytes } = require('node:crypto');
const { setTimeout: sleep } = require('node:timers/promises');
const { buildConfig } = require('./config');
const { createInterface } = require('node:readline');
const { stripVTControlCharacters } = require('node:util');

async function availablePort() {
  const listener = net.createServer();
  await new Promise((ok, fail) => listener.once('error', fail).listen(0, '127.0.0.1', ok));
  const { port } = listener.address();
  await new Promise((ok) => listener.close(ok));
  return port;
}

class Engine {
  // Check the whole prospective configuration before replacing a working
  // subscription. The check command reads stdin and does not create a TUN.
  static async validate(binary, opts) {
    const config = buildConfig({ ...opts, port: 33421, secret: 'check-only', blockUntilSelected: true });
    const valid = await new Promise((resolve) => {
      const check = spawn(binary, ['check', '-c', 'stdin'], {
        windowsHide: true,
        stdio: ['pipe', 'ignore', 'ignore'],
        timeout: 10000,
      });
      check.once('error', () => resolve(false));
      check.once('close', (code) => resolve(code === 0));
      check.stdin.on('error', () => {});
      check.stdin.end(JSON.stringify(config));
    });
    if (!valid) throw Error('Ядро не приняло конфигурацию. Предыдущие настройки сохранены.');
  }
  constructor(binary, onExit, onIncident = () => {}) {
    this.binary = binary;
    this.onExit = onExit;
    this.onIncident = onIncident;
    this.stopping = false;
  }

  // sing-box can report either the selector or its resolved outbound. Ignore
  // direct traffic and unrelated server tags. Never forward the original line.
  diagnostic(line) {
    if (this.exited || this.stopping) return;
    if (!this.ready && /access is denied|permission denied/i.test(line))
      this.error = 'Нет прав для запуска сетевого адаптера.';
    if (!this.ready || !this.selected) return;
    const text = stripVTControlCharacters(line);
    const tag = text.match(/using outbound\/[\w-]+\[([^\]]+)\]/)?.[1];
    if (tag !== 'VPN' && tag !== this.selected) return;
    if (!/open (?:packet )?connection to |listen packet connection using /.test(text)) return;
    this.onIncident('dial');
  }
  configuration(opts) {
    return buildConfig({ ...opts, port: this.port, secret: this.secret, blockUntilSelected: true });
  }
  async start(opts) {
    this.secret = randomBytes(32).toString('hex');
    this.port = await availablePort();
    if (this.stopping) return;
    const config = this.configuration(opts);
    const child = (this.child = spawn(this.binary, ['run', '-c', 'stdin'], {
      windowsHide: true,
      stdio: ['pipe', 'ignore', 'pipe'],
    }));
    this.closed = new Promise((resolve) => {
      child.once('error', () => {
        this.error = 'Не удалось запустить ядро sing-box.';
      });
      child.once('close', () => {
        this.exited = true;
        resolve();
        if (this.ready && !this.stopping) this.onExit();
      });
    });
    // Never log raw diagnostics: they may include endpoint addresses or credentials.
    createInterface({ input: child.stderr })
      .on('line', (line) => this.diagnostic(line))
      .on('error', () => {});
    child.stdin.on('error', () => {});
    child.stdin.end(JSON.stringify(config));
    const deadline = Date.now() + 18000;
    while (!this.exited && !this.stopping && Date.now() < deadline) {
      try {
        const result = await this.api('VPN', 1000);
        if (result.all?.includes(opts.selectionIds?.[0] ?? opts.servers[0].id) && !this.exited) {
          this.ready = true;
          return;
        }
      } catch {}
      await sleep(120);
    }
    await this.stop();
    throw new Error(this.error || 'Ядро не запустилось. Проверьте профили, сеть и другие VPN.');
  }
  async api(route, timeout, id) {
    if (this.exited || this.stopping) throw new Error('Ядро остановлено.');
    const res = await fetch('http://127.0.0.1:' + this.port + '/proxies/' + route, {
      method: id ? 'PUT' : 'GET',
      headers: { Authorization: 'Bearer ' + this.secret, 'Content-Type': 'application/json' },
      body: id ? JSON.stringify({ name: id }) : undefined,
      signal: AbortSignal.timeout(timeout),
      redirect: 'error',
    });
    if (!res.ok) throw new Error('Нет ответа от сервера.');
    if (res.status !== 204) return res.json();
  }
  async connections() {
    const res = await fetch('http://127.0.0.1:' + this.port + '/connections', {
      headers: { Authorization: 'Bearer ' + this.secret },
      signal: AbortSignal.timeout(1400),
      redirect: 'error',
    });
    if (!res.ok) throw Error('Нет данных о трафике.');
    return res.json();
  }
  async probe(id) {
    const url = encodeURIComponent('https://www.gstatic.com/generate_204');
    const { delay } = await this.api(encodeURIComponent(id) + '/delay?timeout=4200&url=' + url, 5000);
    if (!Number.isFinite(delay)) throw new Error('Сервер не отвечает.');
    return delay;
  }
  async select(id) {
    await this.api('VPN', 3000, id);
    this.selected = id;
  }
  async stop() {
    this.stopping = true;
    if (this.child && !this.exited) {
      this.child.kill();
      await this.closed;
    }
  }
}
module.exports = { Engine };
