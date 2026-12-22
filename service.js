'use strict';
const fs = require('node:fs');
const { join } = require('node:path');
const { randomUUID, createHash } = require('node:crypto');
const { parseDetailed, fetchSubscription } = require('./profiles');
const { Engine } = require('./engine');
const { Monitor } = require('./monitor');
const { sortedRules } = require('./config');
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
    this.status = { phase: 'stopped', activeId: null, pings: {}, reason: '' };
    this.busy = false;
    this.wanted = false;
    this.started = 0;
  }
  get servers() {
    return this.cfg.groups.flatMap((g) => g.servers);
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
        servers: servers.map(({ id, name, outbound: o }) => ({
          id,
          name,
          protocol: o.type,
          transport: o.transport?.type || (o.type === 'hysteria2' ? 'quic' : 'tcp'),
          security: o.tls?.reality ? 'Reality' : o.tls ? 'TLS' : '',
        })),
      }),
    );
    return {
      ...this.cfg,
      groups,
      ...this.status,
      started: this.started,
      wanted: this.wanted,
      busy: this.busy,
      logs: this.logs,
    };
  }
  boot() {
    this.log('Фоновая задача запущена');
    if (this.cfg.auto && this.servers.length) this.run(true);
  }
  async halt() {
    clearTimeout(this.retry);
    const current = this.session;
    this.session = null;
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
    if (status.activeId !== this.status.activeId) {
      this.started = status.activeId ? Date.now() : 0;
    }
    if (status.phase !== this.status.phase || status.activeId !== this.status.activeId) {
      const name = this.servers.find((v) => v.id === status.activeId)?.name;
      this.log(status.reason + (name ? ' · ' + name : ''));
    }
    this.status = status;
  }
  fail(s, message) {
    if (s !== this.session) return;
    this.session = null;
    s.monitor?.stop();
    void s.engine.stop();
    this.started = 0;
    this.wanted = !!(s.connect && this.cfg.auto);
    if (this.wanted) {
      message += ' Повтор через 15 с.';
      this.retry = setTimeout(() => {
        if (this.wanted && !this.session) this.run(true);
      }, 15000);
    }
    this.status = { phase: 'offline', reason: message, pings: this.status.pings, activeId: null };
    this.log(message);
  }
  run(connect) {
    const servers = this.servers;
    if (!servers.length) throw Error('Сначала добавьте сервер.');
    const s = (this.session = { connect });
    this.wanted = connect;
    this.changed(s, {
      phase: 'testing',
      activeId: null,
      pings: this.status.pings,
      reason: 'Запускаем ядро',
    });
    s.engine = new this.Runner(this.binary, () => this.fail(s, 'Ядро неожиданно остановилось.'));
    const selectedId = this.cfg.selectedId || servers[0].id;
    const start = async () => {
      await s.engine.start({ ...this.cfg, servers, selectedId, probeOnly: !connect });
      if (this.session !== s) return;
      s.monitor = new Monitor({
        ids: servers.map((v) => v.id),
        auto: this.cfg.auto,
        probe: (id) => s.engine.probe(id),
        select: (id) => s.engine.select(id),
        onChange: (status) => this.changed(s, status),
      });
      if (connect) {
        if (this.cfg.auto) await s.monitor.start();
        else await s.monitor.manual(selectedId);
      } else {
        await s.monitor.testAll();
        if (this.session !== s) return;
        await this.halt();
        this.log('Проверка серверов завершена');
      }
    };
    start().catch((e) => this.fail(s, /^[А-ЯЁ]/.test(e.message) ? e.message : 'Ошибка запуска VPN.'));
  }
  async save(next, reload, connect = this.wanted) {
    const servers = next.groups.flatMap((g) => g.servers);
    if (servers.length > 256 || next.groups.length > 50)
      throw Error('Лимит клиента — 256 серверов и 50 групп.');
    if (!servers.find((v) => v.id === next.selectedId)) next.selectedId = servers[0]?.id || null;
    if (reload && servers.length && this.Runner.validate)
      await this.Runner.validate(this.binary, { ...next, servers });
    atomic(this.file, next);
    this.cfg = next;
    const known = new Set(servers.map((v) => v.id));
    this.status.pings = Object.fromEntries(
      Object.entries(this.status.pings).filter(([id]) => known.has(id)),
    );
    if (reload) {
      await this.halt();
      if (servers.length && connect) this.run(true);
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
    const changed = group.servers.map((v) => v.id).join() !== old.servers.map((v) => v.id).join();
    await this.save({ ...this.cfg, groups: this.cfg.groups.map((g) => (g === old ? group : g)) }, changed);
    this.log('Обновлена подписка · ' + group.title);
  }
  async command(command, data) {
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
          if (!this.servers.some((v) => v.id === data)) throw Error('Сервер не найден.');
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
            this.run(true);
          }
          break;
        case 'stop':
          await this.halt();
          this.log('Отключено вручную');
          break;
        case 'test':
          if (['testing', 'switching'].includes(this.status.phase)) break;
          if (this.session?.monitor)
            void this.session.monitor.testAll().catch(() => this.log('Проверка прервана'));
          else if (!this.wanted) this.run(false);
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
  process.once('exit', () => service.session?.engine.child?.kill());
  serve(join(base, 'control'), (cmd, data) => service.command(cmd, data)).then(() => {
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
