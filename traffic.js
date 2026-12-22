'use strict';

const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');
const { join } = require('node:path');

const PERIOD = 2000;
const HOUR = 3600000;

// Each empty line on stdin requests one snapshot. EOF (including termination
// of the parent process) ends the worker. Only interface IDs and counters
// cross the pipe; addresses and names stay inside PowerShell.
const interfaceReader = String.raw`
$ErrorActionPreference = 'Stop'
while ($null -ne [Console]::ReadLine()) {
    try {
        $rows = @(foreach ($nic in [Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces()) {
            try {
                if ($nic.OperationalStatus -ne 'Up' -or
                    $nic.NetworkInterfaceType -in @('Loopback','Tunnel') -or
                    $nic.Name -eq 'SimpleVPN' -or $nic.Description -like '*Wintun*' -or
                    $nic.GetIPProperties().GatewayAddresses.Count -eq 0) { continue }
                try { $stats = $nic.GetIPStatistics() }
                catch { $stats = $nic.GetIPv4Statistics() }
                [PSCustomObject]@{ id = $nic.Id; down = $stats.BytesReceived; up = $stats.BytesSent }
            } catch { continue }
        })
        [Console]::WriteLine((ConvertTo-Json -Compress -InputObject $rows))
    } catch { [Console]::WriteLine('[]') }
}`;

class WindowsCounters {
  child = null;
  nextAttempt = 0;

  open() {
    const exe = join(process.env.SystemRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
    const child = spawn(exe, ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', interfaceReader], {
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
    });
    this.child = child;
    const failed = () => {
      if (this.child === child) this.stop();
    };
    child.on('error', failed);
    child.once('close', failed);
    child.stdin.on('error', failed);
    child.stdout.on('error', failed);
    createInterface({ input: child.stdout })
      .on('error', failed)
      .on('line', (line) => {
        if (this.child !== child) return;
        try {
          const rows = JSON.parse(line);
          this.pending?.(Array.isArray(rows) ? rows : []);
        } catch {
          this.pending?.([]);
        }
      });
  }

  read() {
    if (process.platform !== 'win32' || this.pending || Date.now() < this.nextAttempt) return [];
    if (!this.child) this.open();
    return new Promise((resolve) => {
      const timer = setTimeout(() => this.stop(), 5000);
      this.pending = (rows) => {
        clearTimeout(timer);
        this.pending = null;
        resolve(rows);
      };
      this.child.stdin.write('\n');
    });
  }

  stop() {
    this.nextAttempt = Date.now() + 60000;
    this.pending?.([]);
    const child = this.child;
    this.child = null;
    child?.kill();
  }
}

const valid = (value) => Number.isSafeInteger(value) && value >= 0;
const missing = { down: null, up: null };
const zero = { down: 0, up: 0 };

// Map individual monotonically increasing counters, rather than subtracting
// their sums. Adapters or proxy connections can disappear between samples.
function difference(current, previous, includeNew) {
  if (!previous) return missing;
  let down = 0,
    up = 0;
  for (const [id, value] of current) {
    const old = previous.get(id) ?? (includeNew ? zero : null);
    if (!old || value.down < old.down || value.up < old.up) return missing;
    down += value.down - old.down;
    up += value.up - old.up;
  }
  return { down, up };
}

function vpnStrategy(session) {
  if (!session || session.mode === 'direct') return 'off';
  if (session.mode === 'vpn') return 'all';
  const fallback = session.defaultRoute || 'vpn';
  if (session.rules?.some((rule) => rule.action !== fallback)) return 'split';
  return fallback === 'vpn' ? 'all' : 'off';
}

async function vpnCounters(session, strategy) {
  const snapshot = await session.engine.connections();
  if (strategy === 'all') {
    const { downloadTotal: down, uploadTotal: up } = snapshot;
    if (!valid(down) || !valid(up)) return null;
    return new Map([['total', { down, up }]]);
  }
  // Clash totals include direct routes. In split mode only count chains
  // going through our selector. Short-lived flows may close between polls.
  const values = new Map();
  for (const { id, chains, download: down, upload: up } of snapshot.connections ?? []) {
    if (Array.isArray(chains) && chains.includes('VPN') && !chains.includes('WAIT')) {
      if (!id || !valid(down) || !valid(up)) return null;
      values.set(id, { down, up });
    }
  }
  return values;
}

class Traffic {
  #samples = [];
  #events = [];
  #previous = {};
  #timer;
  #source;

  constructor(source = new WindowsCounters()) {
    this.#source = source;
  }

  start(getEngine, onIncident = () => {}) {
    if (this.#timer) return;
    let busy = false;
    const tick = async () => {
      if (busy) return;
      busy = true;
      try {
        const session = getEngine();
        const strategy = vpnStrategy(session);
        const engine = session?.engine;
        const selected = engine?.selected;
        const [rows, counters] = await Promise.all([
          Promise.resolve()
            .then(() => this.#source.read())
            .catch(() => []),
          strategy === 'off' ? null : vpnCounters(session, strategy).catch(() => null),
        ]);
        if (timer !== this.#timer) return;
        const adapters = new Map();
        for (const { id, down, up } of rows) {
          if (id && valid(down) && valid(up)) adapters.set(id, { down, up });
        }
        const now = Date.now();
        const last = this.#previous;
        const continuous = now > last.time && now - last.time < PERIOD * 3;
        const pc = adapters.size && continuous ? difference(adapters, last.adapters, false) : missing;
        const current = getEngine();
        const stable =
          engine === current?.engine &&
          selected === current?.engine?.selected &&
          strategy === vpnStrategy(current);
        let vpn = missing;
        if (stable && strategy === 'off') vpn = zero;
        else if (
          stable &&
          continuous &&
          counters &&
          last.engine === engine &&
          last.selected === selected &&
          last.strategy === strategy
        )
          vpn = difference(counters, last.counters, strategy === 'split');
        // Reuse the local analytics poll. Silent or unavailable counters are not
        // evidence of an outage. Only sustained VPN sends with no reply qualify.
        const sameSession =
          stable &&
          strategy !== 'off' &&
          last.engine === engine &&
          last.strategy === strategy &&
          last.selected === selected;
        const unanswered = sameSession && vpn.up > 0 && vpn.down === 0 ? (last.unanswered || 0) + 1 : 0;
        const adapterSet = Array.from(adapters.keys()).sort().join(',');
        const networkChanged = sameSession && (last.adapterSet !== adapterSet || now - last.time > 10000);
        this.#previous = {
          time: now,
          selected,
          unanswered,
          adapterSet,
          adapters: adapters.size ? adapters : null,
          engine,
          strategy,
          counters: stable ? counters : null,
        };
        this.#samples.push({ time: now, ...pc, vpnDown: vpn.down, vpnUp: vpn.up });
        this.#trim(now);
        if (networkChanged) onIncident(engine, 'network');
        else if (unanswered === 3) onIncident(engine, 'stall');
      } catch {
        // Analytics must not interrupt the network task if a source malfunctions.
        if (timer !== this.#timer) return;
        this.#previous = {};
        const time = Date.now();
        this.#samples.push({ time, ...missing, vpnDown: null, vpnUp: null });
        this.#trim(time);
      } finally {
        busy = false;
      }
    };
    const timer = (this.#timer = setInterval(tick, PERIOD));
    timer.unref?.();
    void tick();
  }

  stop() {
    clearInterval(this.#timer);
    this.#timer = undefined;
    this.#source.stop();
    this.#previous = {};
  }

  mark(name) {
    const time = Date.now();
    this.#events.push({ time, name: name == null ? null : String(name).slice(0, 120) });
    this.#trim(time);
  }

  #trim(now) {
    const cutoff = now - HOUR;
    while (this.#samples.length > HOUR / PERIOD + 1 || this.#samples[0]?.time < cutoff)
      this.#samples.shift();
    while (this.#events.length > 1024 || this.#events[0]?.time < cutoff) this.#events.shift();
  }

  snapshot() {
    this.#trim(Date.now());
    return { samples: this.#samples.map((s) => ({ ...s })), events: this.#events.map((e) => ({ ...e })) };
  }
}

module.exports = { Traffic };
