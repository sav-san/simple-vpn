'use strict';
const fs = require('node:fs');
const { join } = require('node:path');
const { randomUUID, createHash } = require('node:crypto');
const { parseDetailed, fetchSubscription } = require('./profiles');
const { Engine } = require('./engine');
const { Monitor } = require('./monitor');
const { sortedRules } = require('./config');
const { eligible } = require('./eligibility');
const { Traffic } = require('./traffic');
const { serve, atomic } = require('./channel');

function serverId(group, outbound) {
  return createHash('sha256')
    .update(group + JSON.stringify(outbound))
    .digest('hex')
    .slice(0, 20);
}
function list(group, servers) {
  return [
    ...new Map(
      servers.map(({ name, outbound }) => {
        const id = serverId(group, outbound);
        return [id, { id, name, outbound }];
      }),
    ).values(),
  ];
}
class Service {
  constructor(file, binary, Runner = Engine) {
    this.file = file;
    this.binary = binary;
    this.Runner = Runner;
    this.cfg = fs.existsSync(file)
      ? JSON.parse(fs.readFileSync(file, 'utf8'))
      : { groups: [], rules: [], auto: false, defaultRoute: 'vpn', mode: 'mixed', selectedId: null };
    this.logs = [];
    this.traffic = new Traffic();
    this.locations = new WeakMap();
    this.status = { phase: 'stopped', activeId: null, pings: {}, reason: '' };
    this.busy = false;
    this.wanted = false;
    this.started = 0;
    this.restartDelay = 2000;
  }
  get servers() {
    return this.cfg.groups.flatMap((g) => g.servers);
  }
  allowed(server) {
    if (!this.locations.has(server)) this.locations.set(server, eligible(server));
    return this.locations.get(server);
  }
  log(text) {
    this.logs.unshift({ time: Date.now(), text });
    this.logs.length = Math.min(100, this.logs.length);
  }
  state() {
    const groups = this.cfg.groups.map(
      ({ id, title, url, updated, usage, skipped, extracted, servers }) => ({
        id,
        title,
        remote: !!url,
        updated,
        usage,
        skipped,
        extracted,
        servers: servers.map((server) => ({
          id: server.id,
          name: server.name,
          eligible: this.allowed(server),
          protocol: server.outbound.type,
          transport:
            server.outbound.transport?.type || (server.outbound.type === 'hysteria2' ? 'quic' : 'tcp'),
          security: server.outbound.tls?.reality ? 'Reality' : server.outbound.tls ? 'TLS' : '',
        })),
      }),
    );
    return {
      ...this.cfg,
      groups,
      ...this.status,
      selectedId: this.cfg.auto && !this.status.activeId ? null : this.cfg.selectedId,
      check: this.check,
      test: this.testStatus,
      started: this.started,
      wanted: this.wanted,
      busy: this.busy,
      logs: this.logs,
    };
  }
  boot() {
    this.log('Фоновая задача запущена');
    if (this.cfg.auto && this.servers.length) this.run();
  }
  async halt() {
    clearTimeout(this.retry);
    this.restartDelay = 2000;
    const current = this.session;
    this.session = null;
    this.check = null;
    if (current?.tunnels && this.status.activeId) this.traffic.mark(null);
    this.wanted = false;
    this.started = 0;
    this.status = { phase: 'stopped', activeId: null, pings: this.status.pings, reason: 'Отключено' };
    if (current) {
      current.monitor?.stop();
      await current.engine.stop();
    }
  }
  changed(s, status) {
    if (this.session !== s) return;
    if (status.phase === 'online') this.restartDelay = 2000;
    if (status.activeId !== this.status.activeId) {
      this.started = status.activeId ? Date.now() : 0;
      if (s.tunnels) this.traffic.mark(this.servers.find((v) => v.id === status.activeId)?.name ?? null);
    }
    if (
      status.activeId !== this.status.activeId ||
      (status.phase !== this.status.phase && ['starting', 'offline'].includes(status.phase))
    ) {
      const name = this.servers.find((v) => v.id === status.activeId)?.name;
      this.log(status.reason + (name ? ' · ' + name : ''));
    }
    this.status = { ...status, pings: { ...this.status.pings, ...status.pings } };
  }
  fail(s, message) {
    if (s !== this.session) return;
    this.session = null;
    s.monitor?.stop();
    void s.engine.stop();
    this.started = 0;
    if (s.tunnels && this.status.activeId) this.traffic.mark(null);
    this.wanted = this.cfg.auto;
    const delay = this.restartDelay;
    this.check = this.wanted ? { kind: 'retry', nextAt: Date.now() + delay } : null;
    if (this.wanted) {
      message += ' Повтор запуска запланирован.';
      this.restartDelay = Math.min(delay * 2, 60000);
      this.retry = setTimeout(() => {
        if (this.wanted && !this.session) this.run();
      }, delay);
    }
    this.status = { phase: 'offline', reason: message, pings: this.status.pings, activeId: null };
    this.log(message);
  }
  incident(engine, source) {
    const s = this.session;
    if (s?.tunnels && s.engine === engine) return s.monitor?.incident(source);
  }
  run() {
    const servers = this.servers;
    if (!servers.length) throw Error('Сначала добавьте сервер.');
    const routes = this.cfg.auto ? servers.filter((v) => this.allowed(v)) : servers;
    if (!routes.length) {
      this.wanted = false;
      const reason = 'Нет подходящих зарубежных серверов. Проверьте названия или отключите автоматизацию.';
      this.status = {
        phase: 'offline',
        reason,
        noEligible: true,
        activeId: null,
        pings: this.status.pings,
      };
      this.log(reason);
      return;
    }
    const s = (this.session = { tunnels: this.cfg.mode !== 'direct' });
    this.check = null;
    this.wanted = true;
    this.changed(s, {
      phase: 'starting',
      activeId: null,
      pings: this.status.pings,
      reason: 'Запускаем VPN',
    });
    s.engine = new this.Runner(
      this.binary,
      () => this.fail(s, 'Ядро неожиданно остановилось.'),
      (source) => this.incident(s.engine, source),
    );
    const selectionIds = routes.map((v) => v.id);
    const selectedId = selectionIds.includes(this.cfg.selectedId) ? this.cfg.selectedId : selectionIds[0];
    const start = async () => {
      await s.engine.start({ ...this.cfg, servers, selectedId, selectionIds, probeOnly: false });
      if (this.session !== s) return;
      s.monitor = new Monitor({
        ids: selectionIds,
        auto: this.cfg.auto,
        probe: (id) => s.engine.probe(id),
        select: (id) => s.engine.select(id),
        onChange: (status) => this.changed(s, status),
        onCheck: (check) => {
          if (this.session === s) this.check = check;
        },
      });
      if (this.cfg.auto) await s.monitor.start();
      else await s.monitor.manual(selectedId);
    };
    start().catch((e) => this.fail(s, /^[А-ЯЁ]/.test(e.message) ? e.message : 'Ошибка запуска VPN.'));
  }

  // A list test has its own lifecycle. It cannot change the VPN selection,
  // refresh the health-check deadline or block the power button.
  async testServers() {
    const servers = this.servers;
    if (this.tester || !servers.length) return;
    const shared = this.session?.monitor ? this.session : null;
    const test = (this.tester = {});
    const started = Date.now();
    this.testStatus = { started, total: servers.length, done: 0 };
    try {
      const engine =
        shared?.engine ??
        (test.engine = new this.Runner(this.binary, () => {
          test.failed = true;
        }));
      if (!shared) await engine.start({ ...this.cfg, servers, probeOnly: true });
      if (test !== this.tester) return;
      test.monitor = new Monitor({
        ids: servers.map((v) => v.id),
        intervalMs: 0,
        probe: (id) => engine.probe(id),
        onCheck: ({ done }) => {
          if (test === this.tester) this.testStatus.done = done;
        },
      });
      const pings = await test.monitor.testAll();
      if (test !== this.tester) return;
      if (test.failed || (shared && this.session !== shared)) throw Error();
      this.status.pings = { ...this.status.pings, ...pings };
      this.session?.monitor?.useMeasurements(pings);
    } catch {
      if (test === this.tester) this.testStatus.error = 'Проверка прервана';
    } finally {
      if (test === this.tester) {
        this.testStatus.finished = Date.now();
        this.tester = null;
      }
      await test.engine?.stop();
    }
  }

  async save(next, reload, connect = this.wanted) {
    const servers = next.groups.flatMap((g) => g.servers);
    if (servers.length > 256 || next.groups.length > 50)
      throw Error('Лимит клиента — 256 серверов и 50 групп.');
    if (!servers.find((v) => v.id === next.selectedId)) next.selectedId = servers[0]?.id || null;
    if (reload && servers.length && this.Runner.validate)
      await this.Runner.validate(this.binary, { ...next, servers });
    const updatedList = next.groups !== this.cfg.groups;
    const resumeAuto = next.auto && this.status.noEligible;
    atomic(this.file, next);
    if (updatedList && reload) {
      this.tester?.monitor?.stop();
      void this.tester?.engine?.stop();
      this.tester = null;
      this.testStatus = null;
    }
    this.cfg = next;
    const known = new Set(servers.map((v) => v.id));
    this.status.pings = Object.fromEntries(
      Object.entries(this.status.pings).filter(([id]) => known.has(id)),
    );
    if (reload) {
      await this.halt();
      if (servers.length && (connect || resumeAuto)) this.run();
    }
  }
  async refresh(id) {
    const old = this.cfg.groups.find((g) => g.id === id);
    if (!old?.url) throw Error('У группы нет ссылки подписки.');
    const fetched = await fetchSubscription(old.url);
    const group = {
      ...old,
      ...fetched,
      title: fetched.title || old.title,
      updated: Date.now(),
      servers: list(id, fetched.servers),
    };
    const changed =
      group.servers.map((v) => v.id + this.allowed(v)).join() !==
      old.servers.map((v) => v.id + this.allowed(v)).join();
    await this.save({ ...this.cfg, groups: this.cfg.groups.map((g) => (g === old ? group : g)) }, changed);
    this.log('Обновлена подписка · ' + group.title);
  }
  async command(command, data) {
    if (command === 'analytics') return this.traffic.snapshot();
    if (command === 'state') return this.state();
    if (this.busy) throw Error('Дождитесь завершения операции.');
    this.busy = true;
    try {
      const cfg = this.cfg;
      switch (command) {
        case 'import': {
          if (typeof data !== 'string') throw Error('Нужна ссылка или текст подписки.');
          const text = data.trim();
          const url = /^https:\/\//i.test(text) ? text : '';
          if (url && cfg.groups.some((g) => g.url === url)) throw Error('Подписка уже добавлена.');
          const { title, usage, servers, skipped, extracted } = url
            ? await fetchSubscription(url)
            : parseDetailed(text);
          const id = randomUUID();
          const group = {
            id,
            url,
            usage,
            title: title || (url ? new URL(url).hostname : 'Мои серверы'),
            updated: Date.now(),
            servers: list(id, servers),
            skipped,
            extracted,
          };
          const first = !this.servers.length;
          await this.save(
            { ...cfg, groups: [...cfg.groups, group] },
            true,
            this.wanted || (first && cfg.auto),
          );
          this.log('Добавлено серверов · ' + group.servers.length);
          break;
        }
        case 'refresh':
          await this.refresh(data);
          break;
        case 'delete': {
          const groups = cfg.groups.filter((g) => g.id !== data);
          if (groups.length === cfg.groups.length) throw Error('Группа не найдена.');
          await this.save({ ...cfg, groups }, true);
          this.log('Группа удалена');
          break;
        }
        case 'options': {
          const { mode, auto, defaultRoute, rules } = data;
          if (
            !['mixed', 'vpn', 'direct'].includes(mode) ||
            !['vpn', 'direct'].includes(defaultRoute) ||
            typeof auto !== 'boolean' ||
            !Array.isArray(rules) ||
            rules.length > 300
          )
            throw Error('Неверные параметры подключения.');
          const turningOn = auto && !cfg.auto;
          const wasActive = this.status.activeId;
          const next = { ...cfg, mode, auto, defaultRoute, rules: sortedRules(rules) };
          if (!auto && wasActive) next.selectedId = wasActive;
          await this.save(next, true, this.wanted || turningOn);
          this.log('Настройки сохранены');
          break;
        }
        case 'pick': {
          const chosen = this.servers.find((v) => v.id === data);
          if (!chosen) throw Error('Сервер не найден.');
          if (cfg.auto && !this.allowed(chosen))
            throw Error('Этот сервер исключён из автоматизации. Для ручного выбора отключите её.');
          if (this.wanted) {
            if (!this.session?.monitor || ['testing', 'switching'].includes(this.status.phase))
              throw Error('Идёт выбор сервера.');
            await this.session.monitor.manual(data);
          }
          await this.save({ ...cfg, selectedId: data }, false);
          break;
        }
        case 'connect':
          if (!this.wanted) {
            await this.halt();
            this.run();
          }
          break;
        case 'stop':
          await this.halt();
          this.log('Отключено вручную');
          break;
        case 'test':
          if (!this.servers.length) throw Error('Сначала добавьте сервер.');
          void this.testServers();
          break;
        default:
          throw Error('Неизвестная команда.');
      }
    } finally {
      this.busy = false;
    }
    return this.state();
  }
}

if (require.main === module) {
  const base = __dirname;
  const service = new Service(join(base, 'private', 'settings.json'), join(base, 'core', 'sing-box.exe'));
  process.once('exit', () => {
    service.traffic.stop();
    service.session?.engine.child?.kill();
    service.tester?.engine?.child?.kill();
  });
  serve(join(base, 'control'), (cmd, data) => service.command(cmd, data)).then(() => {
    service.traffic.start(
      () => {
        const engine = service.session?.engine;
        if (!engine?.ready) return null;
        const { mode, defaultRoute, rules } = service.cfg;
        return { engine, mode, defaultRoute, rules };
      },
      (engine, source) => service.incident(engine, source),
    );
    service.boot();
    const attempts = new Map();
    setInterval(async () => {
      if (service.busy || service.status.phase === 'testing') return;
      const group = service.cfg.groups.find(
        (g) =>
          g.url && Date.now() - g.updated >= 3600000 && Date.now() - (attempts.get(g.id) || 0) > 300000,
      );
      if (!group) return;
      attempts.set(group.id, Date.now());
      try {
        await service.command('refresh', group.id);
      } catch {
        service.log('Не удалось обновить подписку · ' + group.title);
      }
    }, 60000);
  });
}
module.exports = { Service };
