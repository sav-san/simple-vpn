'use strict';
const $ = (s) => document.querySelector(s);
const esc = (value) =>
  String(value ?? '').replace(
    /[<>"'&]/g,
    (c) => ({ '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;', '&': '&amp;' })[c],
  );
const glyphs = {
  min: 'M4 12h16',
  max: 'M5 5h14v14H5Z',
  hide: 'M5 5l14 14M19 5 5 19',
  expand: 'M4 5h16M4 12h16M4 19h11',
  collapse: 'M19 12H5m6-6-6 6 6 6',
  add: 'M7 3h10a4 4 0 0 1 4 4v10a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4V7a4 4 0 0 1 4-4ZM8 12h8m-4-4v8',
  servers:
    'M21.5 12a9.5 9.5 0 1 1-19 0 9.5 9.5 0 1 1 19 0ZM2.5 12h19M12 2.5c-5.3 5.2-5.3 13.8 0 19 5.3-5.2 5.3-13.8 0-19Z',
  settings:
    'M10 2h4l.6 2.4 1.8.8 2.2-1.3 2.8 2.9-1.2 2.1.7 1.7 2.1.6v3.6l-2.1.6-.7 1.7 1.2 2.1-2.8 2.9-2.2-1.3-1.8.8L14 24h-4l-.6-2.4-1.8-.8-2.2 1.3-2.8-2.9 1.2-2.1-.7-1.7-2.1-.6v-3.6l2.1-.6.7-1.7-1.2-2.1 2.8-2.9 2.2 1.3 1.8-.8ZM15.6 13a3.6 3.6 0 1 1-7.2 0 3.6 3.6 0 1 1 7.2 0Z',
  analytics: 'M3 3v15a3 3 0 0 0 3 3h15M8 16v-5m5 5V5m5 11V8',
  process:
    'M4 3.5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-10a2 2 0 0 1 2-2ZM8 21h8m-4-3v3M5 11h3l2-4 3.5 7 2-3H19',
  blocked: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM6 6l12 12',
  auto: 'M2 12h4.5l3.3-9 4.5 18 3.1-9H22',
  logs: 'M6 3.5h12a3 3 0 0 1 3 3v11a3 3 0 0 1-3 3H6a3 3 0 0 1-3-3v-11a3 3 0 0 1 3-3ZM7 9l3 3-3 3m6 0h4',
  about: 'M21.5 12a9.5 9.5 0 1 1-19 0 9.5 9.5 0 1 1 19 0ZM12 11v5m0-8v.1',
  close: 'M6 6l12 12M6 18 18 6',
  search: 'M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0Zm-2.1 5.4 5 5',
  test: 'M3.3 18a10 10 0 1 1 17.4 0M12 14l4.4-5.2M12 13a1 1 0 1 1 0 2 1 1 0 1 1 0-2Z',
  more: 'M5 12h.05M12 12h.05M19 12h.05',
  down: 'M6 9l6 6 6-6',
  next: 'M9 6l6 6-6 6',
  trash: 'M3 6h18M9 6V3h6v3m-10 0 1.1 13a2 2 0 0 0 2 2h7.8a2 2 0 0 0 2-2L19 6M10 10v7m4-7v7',
  refresh: 'M21 5v5h-5M3 19v-5h5M21 10a9.2 9.2 0 0 0-16.5-3.2M3 14a9.2 9.2 0 0 0 16.5 3.2',
  power: 'M12 2.5v9M6.5 5.6a8.8 8.8 0 1 0 11 0',
  route:
    'M4 19h2c5 0 7-14 12-14h3m-3-3 3 3-3 3M4 5h2c1.7 0 3 1.6 4.1 3.2M14 16c1.2 1.7 2.5 3 4 3h3m-3-3 3 3-3 3',
  folder:
    'M4.5 4.5H10L12.5 7H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2.5 2.5 0 0 1 2.5-2.5ZM2 10h20',
  file: 'M6.5 2.5H14l5.5 5.6v11.4a2 2 0 0 1-2 2h-11a2 2 0 0 1-2-2v-15a2 2 0 0 1 2-2ZM14 2.5v6h5.5M9 13h6m-6 4h4',
};
function icon(name, size = 20) {
  const stroke = name === 'more' ? 3.3 : size > 24 ? 1.7 : 1.85;
  const view = name === 'settings' ? '-1 0 26 26' : '0 0 24 24';
  return `<svg aria-hidden="true" class="i" width="${size}" height="${size}" viewBox="${view}" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="${stroke}"><path d="${glyphs[name]}"/></svg>`;
}
const btn = (a, label, cls = 'secondary', id = '') =>
  '<button class="' + cls + '" data-a="' + a + '" data-id="' + esc(id) + '">' + label + '</button>';
const smallBtn = (a, title, glyph, id = '') =>
  '<button title="' +
  title +
  '" data-a="' +
  a +
  '" data-id="' +
  esc(id) +
  '">' +
  icon(glyph, 18) +
  '</button>';
const call = window.desktop.call;
const dlg = $('dialog');
let page = 'servers',
  expanded = false,
  state = {
    phase: 'stopped',
    groups: [],
    pings: {},
    rules: [],
    logs: [],
    defaultRoute: 'vpn',
    mode: 'mixed',
  };
let pending = false,
  disconnected = '',
  toastTimeout,
  sorted = false,
  seq = 0;
const folded = new Set();
function toast(message) {
  clearTimeout(toastTimeout);
  if (dlg.open) {
    $('#error').textContent = message;
    return;
  }
  $('#toast').hidden = false;
  $('#toast').textContent = message;
  toastTimeout = setTimeout(() => ($('#toast').hidden = true), 4500);
}
function modal(title, body, actions = '') {
  dlg.innerHTML =
    '<h2>' +
    esc(title) +
    smallBtn('close', 'Закрыть', 'close') +
    '</h2>' +
    body +
    '<div class="alert" id="error"></div>' +
    (actions ? '<div class="actions">' + actions + '</div>' : '');
  if (!dlg.open) dlg.showModal();
}
async function send(cmd, data) {
  if (pending) throw Error('Дождитесь завершения операции.');
  pending = cmd;
  seq++;
  try {
    state = await call(cmd, data);
    disconnected = '';
    seq++;
    dlg.close();
  } finally {
    pending = false;
    render();
  }
}
async function poll() {
  if (!pending || pending === 'pick') {
    const version = seq;
    try {
      const fresh = await call('state');
      if (version === seq) {
        const changed = disconnected || JSON.stringify(fresh) !== JSON.stringify(state);
        state = fresh;
        disconnected = '';
        if (changed) render();
      }
    } catch (e) {
      if (version === seq) {
        disconnected = e.message;
        render();
      }
    }
  }
  const measuring = (state.test && !state.test.finished) || (state.check?.started && !state.check.finished);
  const nearDeadline = state.check?.nextAt && state.check.nextAt - Date.now() < 1300;
  setTimeout(poll, measuring || nearDeadline ? 300 : 1000);
}
function options(patch) {
  const { mode, auto, defaultRoute, rules } = state;
  return send('options', { mode, auto, defaultRoute, rules, ...patch });
}
function stripFlag(name) {
  return name.replace(/[\u{1f1e6}-\u{1f1ff}]{2}/gu, '').trim() || name;
}
function flag(name = '', size = 16) {
  const emoji = name.match(/[\u{1f1e6}-\u{1f1ff}]{2}/u);
  let code = emoji
    ? Array.from(emoji[0], (x) => String.fromCharCode(x.codePointAt(0) - 127365)).join('')
    : '';
  if (!code || !countries[code]) {
    const lower = ' ' + name.toLowerCase().replace(/[^\p{L}]+/gu, ' ') + ' ';
    code = Object.keys(countries).find((k) => countries[k].some((v) => lower.includes(' ' + v + ' ')));
  }
  return (
    '<span class="flag">' +
    (code && countries[code] ? '<img alt="" src="flags/' + code + '.svg">' : icon('servers', size)) +
    '</span>'
  );
}
function nav() {
  const items = [
    ['expand', 'Меню'],
    ['add', 'Добавить'],
    ['servers', 'Серверы'],
    ['settings', 'Настройки'],
    ['auto', 'Автоматизация'],
    ['analytics', 'Аналитика'],
    ['logs', 'Журнал'],
    ['about', 'О приложении'],
  ];
  $('nav').classList.toggle('expand', expanded);
  $('nav').innerHTML = items
    .map(
      ([a, t]) =>
        '<button class="' +
        (page === a ? 'active' : '') +
        '" title="' +
        t +
        '" data-a="' +
        a +
        '">' +
        icon(a === 'expand' && expanded ? 'collapse' : a, a === 'about' ? 18 : 21) +
        '<span>' +
        t +
        '</span>' +
        '</button>',
    )
    .join('');
}
function fmt(v) {
  return (v / 1073741824).toLocaleString('ru', { maximumFractionDigits: 1 }) + ' ГБ';
}
function rtt(value) {
  return value < 0 ? '—' : Number.isFinite(value) ? value + ' мс' : '';
}
const all = () => state.groups.flatMap((g) => g.servers);
function renderGroups() {
  const query = $('#search').value.toLowerCase().trim();
  const html = state.groups
    .map((g) => {
      const ss = g.servers.filter((v) =>
        (v.name + ' ' + v.protocol + ' ' + v.transport + ' ' + v.security + ' ' + g.title)
          .toLowerCase()
          .includes(query),
      );
      if (!ss.length) return '';
      if (sorted) ss.sort((a, b) => score(a) - score(b));
      function score(s) {
        return state.pings[s.id] >= 0 ? state.pings[s.id] : Infinity;
      }
      const closed = folded.has(g.id) && !query;
      const usage = g.usage || {},
        used = usage.upload + usage.download;
      const quota = usage.total
        ? '<div class="quota">' +
          icon('about', 16) +
          '<div class="meter" style="--fill:' +
          Math.min(100, (100 * used) / usage.total) +
          '%">' +
          fmt(used) +
          ' / ' +
          fmt(usage.total) +
          '</div>' +
          (usage.expire ? 'До ' + new Date(usage.expire * 1000).toLocaleDateString('ru') : '') +
          '</div>'
        : '';
      const date = new Date(g.updated).toLocaleString('ru', {
        day: '2-digit',
        month: '2-digit',
        year: 'numeric',
        hour: '2-digit',
        minute: '2-digit',
      });
      return (
        '<div class="group"><div class="groupHead">' +
        btn(
          'fold',
          icon(closed ? 'next' : 'down', 16) +
            '<span><b>' +
            esc(g.title) +
            '</b><small>' +
            date +
            (g.remote ? ' | Автообновление раз в час' : ' · ' + ss.length) +
            '</small></span>',
          'groupTitle',
          g.id,
        ) +
        (g.remote ? smallBtn('refresh', 'Обновить подписку', 'refresh', g.id) : '') +
        smallBtn('group', 'О группе', 'more', g.id) +
        '</div>' +
        (closed
          ? ''
          : quota +
            ss
              .map((s) => {
                const excluded = state.auto && s.eligible === false;
                const chosen = (state.activeId || state.selectedId) === s.id;
                return btn(
                  'pick',
                  flag(s.name) +
                    '<span class="label"><span class="name">' +
                    esc(stripFlag(s.name)) +
                    '</span><span class="meta">' +
                    esc([s.protocol, s.transport, s.security].filter(Boolean).join(' / ')) +
                    '</span></span><span class="rtt ' +
                    (!disconnected &&
                    s.id === state.activeId &&
                    state.phase === 'online' &&
                    state.mode !== 'direct'
                      ? 'current'
                      : '') +
                    '">' +
                    rtt(state.pings[s.id]) +
                    '</span>' +
                    (excluded
                      ? '<span class="blocked" title="Исключён из автоматизации">' +
                        icon('blocked', 15) +
                        '</span>'
                      : icon('next', 15)),
                  'server' + (chosen ? ' selected' : '') + (excluded ? ' excluded' : ''),
                  s.id,
                );
              })
              .join('')) +
        '</div>'
      );
    })
    .join('');
  const box = $('#groups');
  const prev = box.scrollTop;
  box.innerHTML =
    html ||
    (state.groups.length
      ? '<div class="empty">Серверы не найдены</div>'
      : '<div class="empty">' +
        icon('servers', 44) +
        '<strong>Добавьте первый сервер</strong><p>Вставьте ссылку на подписку или откройте QR-код с настройками.</p>' +
        btn('add', 'Добавить сервер', 'primary') +
        '</div>');
  box.scrollTop = prev;
}
let clockInterval;
function renderClock(phase) {
  const timer = $('#timer');
  const connected =
    state.activeId &&
    state.started > 0 &&
    state.mode !== 'direct' &&
    ['online', 'testing', 'switching', 'degraded'].includes(phase);
  timer.hidden = !connected;
  if (!connected) {
    clearInterval(clockInterval);
    clockInterval = undefined;
    timer.textContent = '';
    return;
  }
  updateClock();
  clockInterval ??= setInterval(updateClock, 1000);
}
function updateClock() {
  const seconds = Math.max(0, Math.floor((Date.now() - state.started) / 1000));
  $('#timer').textContent = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
    .map((n) => String(n).padStart(2, '0'))
    .join(':');
}
function renderPing() {
  const button = $('#ping');
  const { check, test } = state;
  const now = Date.now();
  const runningTest = test && !test.finished;
  const runningCheck = check?.started && !check.finished;
  const running = runningTest ? test : runningCheck ? check : null;
  const last = (test?.finished || 0) > (check?.finished || 0) ? test : check;
  const auto = (job) => ['startup', 'health', 'incident'].includes(job?.kind);
  const elapsed = (ms) =>
    ms > 0 && ms < 100 ? ms + ' мс' : (Math.max(0, ms) / 1000).toFixed(1).replace('.', ',') + ' с';
  let label = 'Тест пинга';
  const details = [];
  if (running) {
    label = auto(running) ? 'Автопроверка' : 'Проверка пинга';
    if (running.total) label += ' · ' + running.done + ' / ' + running.total;
    details.push(elapsed(now - running.started));
    if (runningTest && runningCheck) details.push(auto(check) ? 'Идёт автопроверка' : 'Выбор сервера');
  } else if (last?.finished) {
    if (last.error) label = last.error;
    else if (auto(last) && now - last.finished < 2200) label = 'Автопроверка завершена';
    details.push(
      new Date(last.finished).toLocaleTimeString('ru-RU'),
      elapsed(last.finished - last.started),
    );
  }
  if (check?.nextAt && !runningCheck) {
    const secs = Math.max(0, Math.ceil((check.nextAt - now) / 1000));
    const countdown = Math.floor(secs / 60) + ':' + String(secs % 60).padStart(2, '0');
    if (check.kind === 'retry') details.unshift(secs ? 'Перезапуск через ' + countdown : 'Перезапуск');
    else details.unshift(secs ? 'Авто через ' + countdown : 'Автопроверка');
  }
  button.disabled = !!running || !!disconnected;
  button.classList.toggle('measuring', !!running && !disconnected);
  const heading = button.querySelector('strong'),
    detail = button.querySelector('small');
  if (disconnected) label = 'Тест пинга';
  const description = disconnected ? 'Нет связи' : details.join(' · ');
  if (heading.textContent !== label) heading.textContent = label;
  if (detail.textContent !== description) detail.textContent = description;
}

function renderRight() {
  const s = all().find((v) => v.id === (state.activeId || state.selectedId));
  const phase = disconnected ? 'offline' : state.phase;
  const active = state.wanted && state.activeId && !['offline', 'stopped'].includes(phase);
  const direct = active && state.mode === 'direct';
  const connecting = state.wanted && !active && phase !== 'offline';
  $('#mode').value = state.mode;
  $('#dial').className = direct
    ? 'direct'
    : active
      ? 'online'
      : phase === 'offline'
        ? 'offline'
        : 'stopped';
  $('#status').textContent = disconnected
    ? 'Нет связи'
    : phase === 'offline'
      ? 'Нет соединения'
      : direct
        ? 'Напрямую'
        : active
          ? 'Подключён'
          : connecting
            ? 'Подключение'
            : 'Отключён';
  $('#power').title = state.wanted ? 'Отключить' : 'Подключить';
  $('#power').setAttribute('aria-pressed', String(!!active && !direct));
  $('#note').textContent =
    disconnected ||
    (phase === 'offline'
      ? state.reason || 'Сервер недоступен'
      : state.mode === 'direct'
        ? 'Трафик приложений идёт напрямую'
        : '');
  const target = s
    ? stripFlag(s.name)
    : state.auto && all().length
      ? 'Автовыбор сервера'
      : 'Сервер не выбран';
  $('#target').innerHTML = flag(s?.name, 24) + '<span class="name">' + esc(target) + '</span>';
  renderPing();
  renderClock(phase);
}
const toggle = (a, on) =>
  '<button data-a="' +
  a +
  '" role="switch" aria-label="' +
  (a === 'theme' ? 'Светлая тема' : 'Полная автоматизация') +
  '" aria-checked="' +
  !!on +
  '" class="toggle ' +
  (on ? 'on' : '') +
  '"></button>';
function choose(a, v, index = '') {
  return (
    '<select aria-label="Направление трафика" data-change="' +
    a +
    '" data-index="' +
    index +
    '"><option value="vpn" ' +
    (v === 'vpn' ? 'selected' : '') +
    '>Через VPN</option><option value="direct" ' +
    (v === 'direct' ? 'selected' : '') +
    '>Напрямую</option></select>'
  );
}
function renderPage() {
  let title, html;
  if (page === 'analytics') {
    analytics.mount($('#page'), call);
    return;
  }
  if (page === 'settings') {
    title = 'Настройки';
    html =
      '<div class="row setting"><div>Полная автоматизация</div>' +
      toggle('toggleAuto', state.auto) +
      '</div><div class="row setting"><div>Светлая тема</div>' +
      toggle('theme', document.body.classList.contains('light')) +
      '</div>' +
      '<h2>Маршрутизация приложений</h2><p>Правила действуют в смешанном режиме. Папка включает все вложенные папки. У файла высший приоритет, затем у самой глубокой папки.</p>' +
      (state.mode !== 'mixed' ? btn('mixed', 'Включить смешанный режим', 'primary') : '') +
      '<div class="row setting"><div>Остальной трафик</div>' +
      choose('default', state.defaultRoute) +
      '</div>' +
      '<div class="rule-add">' +
      btn('rule', icon('file', 16) + 'Файл .exe', 'secondary', 'file') +
      btn('processes', icon('process', 17) + 'Из процессов', 'primary') +
      btn('rule', icon('folder', 17) + 'Папка', 'secondary', 'folder') +
      '</div>' +
      state.rules
        .map(
          (r, i) =>
            '<div class="rule"><div class="row"><strong class="name">' +
            esc(r.path.split('\\').filter(Boolean).pop()) +
            '</strong>' +
            choose('rule', r.action, i) +
            smallBtn('remove', 'Удалить правило', 'close', i) +
            '</div><span class="meta">' +
            esc(r.path) +
            '</span></div>',
        )
        .join('') +
      '<p>При изменении правил туннель перезапустится.</p>';
  } else if (page === 'auto') {
    title = 'Автоматизация';
    html =
      '<div class="row setting"><div>Полная автоматизация</div>' +
      toggle('toggleAuto', state.auto) +
      '</div>' +
      '<p>При включении и при загрузке Windows SimpleVPN подключает доступный сервер с наименьшей задержкой. Вход в систему не требуется.</p>' +
      '<h2>Доступные серверы</h2><p>Автоматизация выбирает зарубежные серверы по названию и адресу узла. Россия, Казахстан, «Обход LTE» и узлы с неизвестной локацией исключены. Фактический выходной IP не проверяется.</p>' +
      '<div class="row setting"><span>Доступно для автовыбора</span><strong>' +
      all().filter((v) => v.eligible).length +
      ' из ' +
      all().length +
      '</strong></div>' +
      '<h2>Смена сервера</h2><p>При признаках сбоя SimpleVPN проверяет соединение. Если обрыв подтвердится, клиент заново измерит задержку доступных резервных серверов и выберет самый быстрый. Плановая проверка проходит раз в 5 минут.</p>' +
      '<p>Отключение кнопкой питания приостанавливает подключение до следующего ручного запуска VPN или перезагрузки ПК.</p>';
  } else if (page === 'logs') {
    title = 'Журнал';
    html =
      state.logs
        .map(
          (v) =>
            '<div class="log"><small>' +
            new Date(v.time).toLocaleTimeString('ru') +
            '</small>' +
            esc(v.text) +
            '</div>',
        )
        .join('') || '<p>Событий пока нет.</p>';
  } else {
    title = 'SimpleVPN';
    html =
      '<p>Версия 0.1.2 · Windows x64 · sing-box 1.13.21</p><h2>Подключение</h2><p>Добавьте профиль через «+». Выберите сервер и нажмите кнопку питания. Включите автоматизацию для запуска вместе с ПК.</p><h2>Важные ограничения</h2><p>VPN меняет маршруты для всех пользователей компьютера. Во время перезапуска или аварийного завершения ядра трафик может идти напрямую. Постоянной блокировки сети нет.</p><p>Проверки задержки выполняются через серверы с помощью HTTPS-запросов к www.gstatic.com. DNS использует Cloudflare. В смешанном режиме DNS приложений по умолчанию идёт через VPN.</p><p>Крестик сворачивает окно в трей. Фоновая задача работает независимо от окна.</p>';
  }
  const prev = $('#content')?.scrollTop || 0;
  $('#page').innerHTML = '<h1>' + title + '</h1><div id="content">' + html + '</div>';
  $('#content').scrollTop = prev;
}
function render() {
  nav();
  renderRight();
  $('#servers').hidden = page !== 'servers';
  $('#page').hidden = page === 'servers';
  if (page === 'servers') renderGroups();
  else renderPage();
}
function go(name) {
  analytics.unmount();
  page = name;
  $('#page').innerHTML = '';
  render();
}
function add(value = '') {
  modal(
    'Добавить сервер',
    '<p>HTTPS-ссылка на подписку, список серверов или профиль VLESS, VMess, Trojan, Shadowsocks, Hysteria 2.</p><textarea id="source" placeholder="https://… или vless://…" spellcheck="false"></textarea><input type="file" id="qr" accept="image/png,image/jpeg,image/webp" hidden>',
    btn('paste', 'Вставить') + btn('qr', 'Файл QR') + btn('import', 'Добавить', 'primary'),
  );
  $('#source').value = value;
  $('#source').focus();
}
function summary(g) {
  return (
    (g.extracted
      ? '<p>Из JSON взяты только серверы VLESS. Для DNS и маршрутов используются настройки SimpleVPN.</p>'
      : '') + (g.skipped ? '<p class="alert">Пропущено несовместимых записей — ' + g.skipped + '</p>' : '')
  );
}
async function action(a, id) {
  if (a !== 'expand' && expanded) {
    expanded = false;
    nav();
  }
  switch (a) {
    case 'close':
      dlg.close();
      break;
    case 'min':
    case 'max':
    case 'hide':
      await call(a);
      break;
    case 'expand':
      expanded = !expanded;
      nav();
      break;
    case 'servers':
    case 'settings':
    case 'auto':
    case 'analytics':
    case 'logs':
    case 'about':
      go(a);
      break;
    case 'add':
      add();
      break;
    case 'paste':
      $('#source').value = await call('paste');
      break;
    case 'qr':
      $('#qr').click();
      break;
    case 'import': {
      if (pending) return;
      const input = $('#source').value;
      $('#error').textContent = 'Проверяем профиль…';
      await send('import', input);
      go('servers');
      $('#search').value = '';
      renderGroups();
      const g = state.groups.at(-1);
      if (summary(g))
        modal('Добавлено серверов · ' + g.servers.length, summary(g), btn('close', 'Понятно', 'primary'));
      else toast('Добавлено серверов · ' + g.servers.length);
      break;
    }
    case 'group': {
      const g = state.groups.find((v) => v.id === id);
      modal(
        g.title,
        '<p>Серверов в группе · ' +
          g.servers.length +
          '</p>' +
          summary(g) +
          '<div class="group-actions">' +
          (g.remote ? btn('refresh', icon('refresh', 18) + 'Обновить подписку', 'primary', id) : '') +
          btn('deleteAsk', icon('trash', 18) + 'Удалить группу', 'delete', id) +
          '</div>',
      );
      break;
    }
    case 'deleteAsk':
      modal(
        'Удалить группу?',
        '<p>Все серверы этой группы будут удалены.</p>',
        btn('close', 'Отмена') + btn('delete', 'Удалить', 'delete', id),
      );
      break;
    case 'delete':
      await send('delete', id);
      break;
    case 'refresh':
      toast('Получаем подписку…');
      await send('refresh', id);
      toast('Подписка обновлена');
      break;
    case 'fold':
      if (folded.has(id)) folded.delete(id);
      else folded.add(id);
      renderGroups();
      break;
    case 'listMenu':
      modal(
        'Серверы',
        btn('sort', sorted ? 'Исходный порядок' : 'Сортировать по задержке', 'menu') +
          btn('add', 'Добавить сервер', 'menu') +
          btn('showAuto', 'Автоматизация', 'menu'),
      );
      break;
    case 'showAuto':
      dlg.close();
      go('auto');
      break;
    case 'sort':
      sorted = !sorted;
      dlg.close();
      renderGroups();
      break;
    case 'theme':
      localStorage.light = document.body.classList.toggle('light') ? '1' : '0';
      renderPage();
      break;
    case 'toggleAuto':
      if (!state.auto)
        modal(
          'Полная автоматизация',
          '<p>Клиент сразу выберет лучший сервер и будет запускать VPN при загрузке Windows для всего ПК. При обрыве он автоматически сменит сервер.</p>',
          btn('close', 'Отмена') + btn('autoYes', 'Включить', 'primary'),
        );
      else await options({ auto: false });
      break;
    case 'autoYes':
      await options({ auto: true });
      break;
    case 'mixed':
      await options({ mode: 'mixed' });
      break;
    case 'processes': {
      modal(
        'Запущенные приложения',
        '<div class="row"><input type="text" id="processQuery" placeholder="Поиск по названию, пути или PID">' +
          smallBtn('processes', 'Обновить список', 'refresh') +
          '</div><div id="processList">Получаем список…</div>' +
          '<p>Показаны процессы с доступным путём к .exe. Для разных версий одного приложения можно добавить папку целиком.</p>',
        btn('rule', 'Выбрать файл', 'secondary', 'file'),
      );
      const box = $('#processList'),
        query = $('#processQuery');
      query.focus();
      let items;
      try {
        items = await call('processes');
      } catch (e) {
        if (dlg.open && box === $('#processList')) box.textContent = e.message;
        return;
      }
      if (!dlg.open || box !== $('#processList')) return;
      function filter() {
        const q = query.value.trim().toLowerCase();
        box.innerHTML =
          items
            .map(({ name, path, pid }, i) =>
              (path + ' ' + pid).toLowerCase().includes(q)
                ? btn(
                    'process',
                    icon('file', 17) +
                      '<span><b>' +
                      esc(name) +
                      '</b><small>PID ' +
                      esc(pid) +
                      '</small><span>' +
                      esc(path) +
                      '</span></span>',
                    'process',
                    i,
                  )
                : '',
            )
            .join('') || '<p>Нет подходящих процессов</p>';
      }
      query.oninput = filter;
      box.onclick = (event) => {
        const item = event.target.closest('button');
        if (item)
          action('rule', 'file').then(() => ($('#path').value = items[Number(item.dataset.id)].path));
      };
      filter();
      break;
    }
    case 'rule': {
      const folder = id === 'folder';
      modal(
        folder ? 'Добавить папку' : 'Добавить приложение',
        '<p>' +
          (folder
            ? 'Правило охватит все программы внутри папки, в том числе после обновления.'
            : 'Укажите полный путь к файлу .exe.') +
          '</p><div class="row"><input id="path" type="text" placeholder="' +
          (folder ? 'C:\\Apps\\Program' : 'C:\\Apps\\Program.exe') +
          '">' +
          btn('browse', 'Обзор', 'secondary', id) +
          '</div>' +
          (folder ? '' : btn('processes', 'Выбрать из процессов', 'menu accent')) +
          '<div class="row"><span>Направление</span>' +
          choose('new', state.defaultRoute === 'vpn' ? 'direct' : 'vpn') +
          '</div>',
        btn('close', 'Отмена') + btn('saveRule', 'Добавить', 'primary', id),
      );
      break;
    }
    case 'browse': {
      const path = await call('pickPath', id);
      if (path) $('#path').value = path;
      break;
    }
    case 'saveRule':
      await options({
        rules: [...state.rules, { kind: id, path: $('#path').value, action: $('dialog select').value }],
      });
      break;
    case 'remove':
      await options({ rules: state.rules.filter((_, i) => i !== Number(id)) });
      break;
    case 'test':
      if (!all().length) add();
      else await send('test');
      break;
    case 'pick':
      await send('pick', id);
      break;
    case 'power':
      if (!all().length) add();
      else await send(state.wanted ? 'stop' : 'connect');
      break;
  }
}
async function change(el) {
  if (el.id === 'mode') await options({ mode: el.value });
  if (el.dataset.change === 'default') await options({ defaultRoute: el.value });
  if (el.dataset.change === 'rule')
    await options({
      rules: state.rules.map((r, i) => (i === Number(el.dataset.index) ? { ...r, action: el.value } : r)),
    });
  if (el.id === 'qr' && el.files.length) {
    const file = el.files[0];
    el.value = '';
    if (file.size > 10000000) throw Error('Выберите изображение до 10 МБ.');
    const img = await createImageBitmap(file);
    const ratio = Math.min(1, 1800 / Math.max(img.width, img.height));
    const canvas = document.createElement('canvas');
    const w = (canvas.width = Math.round(img.width * ratio)),
      h = (canvas.height = Math.round(img.height * ratio));
    const ctx = canvas.getContext('2d');
    ctx.drawImage(img, 0, 0, w, h);
    img.close();
    const qr = jsQR(ctx.getImageData(0, 0, w, h).data, w, h);
    if (!qr) throw Error('QR-код не распознан.');
    $('#source').value = qr.data;
  }
}
document.addEventListener('click', (e) => {
  const button = e.target.closest('button[data-a]');
  if (button) action(button.dataset.a, button.dataset.id).catch((e) => toast(e.message));
  else if (expanded) {
    expanded = false;
    nav();
  }
});
document.addEventListener('change', (e) => change(e.target).catch((e) => toast(e.message)));
$('#search').oninput = renderGroups;
$('#searchBox span').innerHTML = icon('search', 18);
$('#powerIcon').innerHTML = icon('power', 34);
$('.ticks').innerHTML = Array.from(
  { length: 60 },
  (_, i) =>
    '<path transform="rotate(' +
    i * 6 +
    ' 112 112)" d="M112 8v' +
    (i % 5 ? 4 : 7) +
    '" opacity="' +
    (i % 5 ? 0.68 : 1) +
    '"/>',
).join('');
$('#pingIcon').innerHTML = icon('test', 22);
$('#modeBox').insertAdjacentHTML('afterbegin', icon('route', 16));
for (const b of document.querySelectorAll('header button,.tools button'))
  b.innerHTML = icon(b.dataset.a === 'listMenu' ? 'more' : b.dataset.a, b.closest('header') ? 15 : 19);
document.body.classList.toggle('light', localStorage.light === '1');
window.desktop.onImport((value) => {
  if (!dlg.open) add(value);
});
render();
poll();
setInterval(renderPing, 200);
