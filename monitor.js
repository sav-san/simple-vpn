'use strict';

// Each probe must exercise the specified outbound, regardless of the current
// selection. The transport supplies its own network timeouts.
class Monitor {
  #controller = new AbortController();
  #queue = Promise.resolve();
  #running = false;
  #timer;
  #failures = 0;
  #state = { activeId: null, phase: 'stopped', pings: {}, reason: '' };

  constructor({
    ids,
    probe,
    select,
    onChange = () => {},
    onCheck = () => {},
    intervalMs = 15000,
    concurrency = 8,
    auto = true,
  }) {
    if (!Array.isArray(ids) || !ids.length || ids.some((id) => typeof id !== 'string' || !id)) {
      throw new Error('Нужен список серверов.');
    }
    if (
      !Number.isInteger(concurrency) ||
      concurrency < 1 ||
      !Number.isFinite(intervalMs) ||
      intervalMs < 0
    ) {
      throw new Error('Неверные параметры проверки.');
    }
    this.ids = [...new Set(ids)];
    this.probe = probe;
    this.select = select;
    this.onChange = onChange;
    this.onCheck = onCheck;
    this.intervalMs = intervalMs;
    this.concurrency = concurrency;
    this.auto = auto;
  }

  snapshot() {
    return { ...this.#state, pings: { ...this.#state.pings } };
  }

  #update(phase, reason, activeId = this.#state.activeId) {
    Object.assign(this.#state, { phase, reason, activeId });
    this.onChange(this.snapshot());
  }

  // Serialise user actions with scheduled health checks. Stop releases the
  // caller immediately, even when a transport is still awaiting a timeout.
  #run(kind, action) {
    const { signal } = this.#controller;
    const job = this.#queue.then(async () => {
      if (signal.aborted) return;
      clearTimeout(this.#timer);
      const started = Date.now();
      this.check = { kind, started, done: 0, total: 0 };
      this.onCheck({ ...this.check });
      let cancel;
      const stopped = new Promise((resolve) => {
        cancel = () => resolve();
      });
      signal.addEventListener('abort', cancel, { once: true });
      try {
        return await Promise.race([stopped, action(signal)]);
      } finally {
        signal.removeEventListener('abort', cancel);
        if (!signal.aborted) {
          const finished = Date.now();
          const nextAt = this.#running && this.intervalMs > 0 ? finished + this.intervalMs : 0;
          this.onCheck({ ...this.check, finished, nextAt });
        }
        if (!signal.aborted && this.#running && this.intervalMs > 0) {
          this.#timer = setTimeout(() => this.tick(), this.intervalMs);
          this.#timer.unref?.();
        }
      }
    });
    this.#queue = job.catch(() => {});
    return job;
  }

  stop() {
    this.#running = false;
    this.#controller.abort();
    this.#controller = new AbortController();
    this.#queue = Promise.resolve();
    clearTimeout(this.#timer);
    this.#failures = 0;
    this.#update('stopped', 'Отключено', null);
  }

  async #ping(id, signal) {
    signal.throwIfAborted();
    let value;
    try {
      value = await this.probe(id);
    } catch {
      value = -1;
    }
    signal.throwIfAborted();
    return Number.isFinite(value) && value >= 0 ? Math.round(value) : -1;
  }

  async #measure(signal, ids = this.ids, attempts = 3) {
    this.check.total = ids.length;
    this.onCheck({ ...this.check });
    const pending = ids.values();
    const results = new Map();
    const worker = async () => {
      for (const id of pending) {
        const samples = [];
        for (let i = 0; i < attempts; i++) {
          const delay = await this.#ping(id, signal);
          if (delay >= 0) samples.push(delay);
          if (i === 1 && samples.length === 0) break;
        }
        // Median of three, or the slower result if one attempt failed.
        this.check.done++;
        this.onCheck({ ...this.check });
        results.set(id, samples.sort((a, b) => a - b)[Math.floor(attempts / 2)] ?? -1);
      }
    };
    await Promise.all(Array.from({ length: Math.min(this.concurrency, ids.length) }, worker));
    signal.throwIfAborted();
    this.#state.pings = { ...this.#state.pings, ...Object.fromEntries(results) };
  }

  // A separate on-demand check can refresh the backup ranking without
  // queuing behind or resetting the health-check timer.
  useMeasurements(pings) {
    for (const id of this.ids) if (Number.isFinite(pings[id])) this.#state.pings[id] = pings[id];
  }

  testAll() {
    return this.#run('all', async (signal) => {
      const { phase, reason } = this.#state;
      this.#update('testing', 'Проверяем задержку серверов');
      await this.#measure(signal);
      signal.throwIfAborted();
      this.#update(phase, reason);
      return this.snapshot().pings;
    });
  }

  async #activate(id, signal, reason) {
    signal.throwIfAborted();
    try {
      await this.select(id);
    } catch {
      signal.throwIfAborted();
      return false;
    }
    signal.throwIfAborted();
    this.#failures = 0;
    this.#running = true;
    this.#update('online', reason, id);
    return true;
  }

  manual(id) {
    return this.#run('manual', async (signal) => {
      if (!this.ids.includes(id)) throw new Error('Сервер не найден.');
      const { activeId, phase, reason } = this.#state;
      this.#update('switching', 'Проверяем выбранный сервер');
      const delay = await this.#ping(id, signal);
      signal.throwIfAborted();
      this.#state.pings[id] = delay;
      if (delay >= 0 && (await this.#activate(id, signal, 'Сервер выбран вручную'))) return this.snapshot();
      signal.throwIfAborted();
      const message = delay < 0 ? 'Выбранный сервер недоступен.' : 'Не удалось переключить сервер.';
      if (activeId) this.#update(phase, reason);
      else this.#update('offline', message);
      throw new Error(message);
    });
  }

  async #choose(signal, failedId = null) {
    const switching = failedId !== null;
    const reason = switching ? 'Подключён резервный сервер' : 'Сервер выбран автоматически';
    const rank = (ids) => {
      const { pings } = this.#state;
      return ids.filter((id) => pings[id] >= 0).sort((a, b) => pings[a] - pings[b]);
    };
    let candidates = this.ids.filter((id) => id !== failedId);
    if (switching) {
      this.#update('switching', 'Проверяем резервный сервер');
      const next = rank(candidates)[0];
      if (next) {
        const delay = await this.#ping(next, signal);
        signal.throwIfAborted();
        this.#state.pings[next] = delay;
        if (delay >= 0 && (await this.#activate(next, signal, reason))) return;
        candidates = candidates.filter((id) => id !== next);
      }
      // When the best backup also fails, refresh the rest in parallel,
      // including any previously unreachable servers.
      await this.#measure(signal, candidates, 1);
    } else {
      this.#update('testing', 'Выбираем самый быстрый сервер');
      await this.#measure(signal);
    }
    signal.throwIfAborted();
    for (const id of rank(candidates)) {
      if (await this.#activate(id, signal, reason)) return;
      signal.throwIfAborted();
    }
    this.#update('offline', 'Нет доступных серверов.', null);
  }

  start() {
    return this.#run('startup', async (signal) => {
      if (!this.#running) {
        this.#running = true;
        await this.#choose(signal);
      }
      return this.snapshot();
    });
  }

  tick() {
    return this.#run('health', async (signal) => {
      if (!this.#running) return this.snapshot();
      const { activeId } = this.#state;
      if (!activeId) {
        await this.#choose(signal);
      } else {
        const delay = await this.#ping(activeId, signal);
        signal.throwIfAborted();
        this.#state.pings[activeId] = delay;
        if (delay >= 0) {
          this.#failures = 0;
          this.#update('online', 'Подключено');
        } else if (++this.#failures < 2) {
          this.#update('degraded', 'Сервер не отвечает. Проверим ещё раз');
        } else if (this.auto) {
          await this.#choose(signal, activeId);
        } else {
          this.#update('offline', 'Сервер недоступен.');
        }
      }
      return this.snapshot();
    });
  }
}

module.exports = { Monitor };
