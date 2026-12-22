'use strict';
const $ = (s) => document.querySelector(s);
const esc = (value) =>
  String(value ?? '').replace(
    /[<>"'&]/g,
    (c) => ({ '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;', '&': '&amp;' })[c],
  );
const glyphs = {
  min: 'M4 12h16',
  max: 'M5 5H19V19H5Z',
  hide: 'M5 5l14 14M19 5L5 19',
  expand: 'M3 12h18m-8-8 8 8-8 8',
  collapse: 'M21 12H3m8-8-8 8 8 8',
  add: 'M8 3H16Q21 3 21 8V16Q21 21 16 21H8Q3 21 3 16V8Q3 3 8 3ZM12 8v8m-4-4h8',
  servers:
    'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M3 12h18M12 3C6 7 6 17 12 21C18 17 18 7 12 3M5 7.5q7 3 14 0M5 16.5q7-3 14 0',
  settings:
    'M9.6 4l.7-2h3.4l.7 2 2 .9 2-.9 2.4 2.5-.9 2 .9 2 1.2.5v3l-1.6.7-.7 2 .7 1.7L18 21l-2-.9-1.7.7-.6 1.2h-3.4l-.7-1.6-2-.7-1.8.8L3.5 18l.8-1.9-.7-1.9L2 13.5v-3L4 9.6l.6-1.8-.9-1.9L6.2 3.6l1.9 1zM15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0',
  auto: 'M9 3h6q7 0 7 7v4q0 7-7 7H9q-7 0-7-7v-4q0-7 7-7M5 14h4l2-4 3 6 1-2h4',
  logs: 'M6 4 3 7l3 3M9 4l3 3-3 3M15 4h2q4 0 4 4v9q0 4-4 4H7q-4 0-4-4v-4',
  about: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 11v5m0-8v.4',
  close: 'M6 6l12 12M6 18 18 6',
  search: 'M19 11a8 8 0 1 1-16 0 8 8 0 1 1 16 0M17 17l4 4',
  test: 'M5 19a9 9 0 1 1 14 0M12 14l5-6',
  more: 'M5 12h.2M12 12h.2M19 12h.2',
  down: 'M6 9l6 6 6-6',
  next: 'M10 7l5 5-5 5',
  refresh: 'M20 5v6h-6M4 19v-6h6M20 11A8 8 0 0 0 5 8M4 13a8 8 0 0 0 15 3',
  power: 'M12 2v10M6.5 5a9 9 0 1 0 11 0',
  folder: 'M2 6q0-2 2-2h5l2 3h9q2 0 2 2v9q0 2-2 2H4q-2 0-2-2z',
  file: 'M5 3H14L19 8V21H5ZM14 3V8H19M9 12h6M9 16h6',
};
const icon = (name, size = 20) =>
  '<svg class="i" width="' +
  size +
  '" height="' +
  size +
  '" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="' +
  (name === 'more' ? 3.5 : name === 'power' ? 2 : 1.45) +
  '"><path d="' +
  glyphs[name] +
  '"/></svg>';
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
  pending = true;
  seq++;
  try {
    state = await call(cmd, data);
    disconnected = '';
    dlg.close();
  } finally {
    pending = false;
    render();
  }
}
async function poll() {
  if (!pending) {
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
        renderRight();
      }
    }
  }
  setTimeout(poll, 1100);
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
        icon(a === 'expand' && expanded ? 'collapse' : a, a === 'about' ? 19 : 22) +
        t +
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
        smallBtn('test', 'Проверить все серверы', 'test') +
        smallBtn('group', 'О группе', 'more', g.id) +
        '</div>' +
        (closed
          ? ''
          : quota +
            ss
              .map((s) => {
                const chosen = (state.activeId || state.selectedId) === s.id;
                return btn(
                  'pick',
                  flag(s.name) +
                    '<span class="label"><span class="name">' +
                    esc(stripFlag(s.name)) +
                    '</span><span class="meta">' +
                    esc([s.protocol, s.transport, s.security].filter(Boolean).join(' / ')) +
                    '</span></span><span class="rtt ' +
                    (s.id === state.activeId ? 'current' : '') +
                    '">' +
                    rtt(state.pings[s.id]) +
                    '</span>' +
                    icon('next', 16),
                  'server' + (chosen ? ' selected' : ''),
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
function updateClock() {
  const seconds = state.started ? Math.max(0, Math.floor((Date.now() - state.started) / 1000)) : 0;
  $('#timer').textContent = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
    .map((n) => String(n).padStart(2, '0'))
    .join(':');
}
function renderRight() {
  const s = all().find((v) => v.id === (state.activeId || state.selectedId));
  const phase = disconnected ? 'offline' : state.phase;
  const busy = phase === 'testing' || phase === 'switching';
  $('#mode').value = state.mode;
  $('#dial').className = busy ? 'busy' : phase;
  $('#status').textContent = disconnected
    ? 'Нет связи'
    : {
        testing: 'Проверка',
        switching: 'Смена сервера',
        online: state.mode === 'direct' ? 'Напрямую' : 'Подключён',
        stopped: 'Отключён',
        degraded: 'Проверка сети',
        offline: 'Нет сети',
      }[phase];
  $('#power').title =
    state.wanted || busy ? 'Отключить' : state.auto ? 'Выбрать самый быстрый сервер' : 'Подключить';
  $('#note').textContent =
    disconnected ||
    (['degraded', 'offline', 'testing', 'switching'].includes(phase)
      ? state.reason
      : state.mode === 'direct'
        ? 'Трафик приложений идёт напрямую'
        : '');
  $('#target').innerHTML =
    flag(s?.name, 24) + '<span class="name">' + esc(s ? stripFlag(s.name) : 'Сервер не выбран') + '</span>';
  $('#ping').textContent = busy ? 'Проверка…' : 'Тест пинга';
  $('#ping').disabled = busy;
  updateClock();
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
      '<div class="row">' +
      btn('rule', icon('file', 16) + 'Добавить .exe', 'secondary', 'file') +
      btn('rule', icon('folder', 17) + 'Добавить папку', 'primary', 'folder') +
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
      '<p>Изменения перезапускают туннель. Для Discord выберите %LOCALAPPDATA%\\Discord целиком.</p>';
  } else if (page === 'auto') {
    title = 'Автоматизация';
    html =
      '<div class="row setting"><div>Полная автоматизация</div>' +
      toggle('toggleAuto', state.auto) +
      '</div>' +
      '<p>При включении и при загрузке Windows VPN Tester подключает доступный сервер с наименьшей задержкой. Вход в систему не требуется.</p>' +
      '<h2>Смена сервера</h2><p>Проверка каждые 15 секунд. После двух ошибок подряд клиент проверит следующий сервер рейтинга и переключится на него. Если сеть пропала, проверки продолжатся.</p>' +
      '<p>Отключение кнопкой питания приостанавливает подключение до следующего ручного запуска VPN или перезагрузки ПК.</p>' +
      '<h2>Рейтинг по задержке</h2>' +
      all()
        .filter((s) => state.pings[s.id] >= 0)
        .sort((a, b) => state.pings[a.id] - state.pings[b.id])
        .map(
          (s) =>
            '<div class="row setting"><span class="name">' +
            esc(s.name) +
            '</span><span class="accent">' +
            (s.id === state.activeId ? 'Активен · ' : '') +
            rtt(state.pings[s.id]) +
            '</span></div>',
        )
        .join('') +
      btn('test', 'Проверить серверы');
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
    title = 'VPN Tester';
    html =
      '<p>Версия 0.1.0 · Windows x64 · sing-box 1.13.21</p><h2>Подключение</h2><p>Добавьте профиль через «+». Выберите сервер и нажмите кнопку питания. Включите автоматизацию для запуска вместе с ПК.</p><h2>Важные ограничения</h2><p>VPN меняет маршруты для всех пользователей компьютера. Во время перезапуска или аварийного завершения ядра трафик может идти напрямую. Постоянной блокировки сети нет.</p><p>Проверки задержки выполняются через серверы с помощью HTTPS-запросов к www.gstatic.com. DNS использует Cloudflare. В смешанном режиме DNS приложений по умолчанию идёт через VPN.</p><p>Крестик сворачивает окно в трей. Фоновая задача работает независимо от окна.</p>';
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
      ? '<p>Из JSON взяты только серверы VLESS. Для DNS и маршрутов используются настройки VPN Tester.</p>'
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
          (g.remote ? btn('refresh', 'Обновить подписку', 'menu', id) : '') +
          btn('deleteAsk', 'Удалить группу', 'menu alert', id),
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
    case 'rule': {
      const folder = id === 'folder';
      modal(
        folder ? 'Добавить папку' : 'Добавить приложение',
        '<p>' +
          (folder
            ? 'Правило охватит все программы внутри папки, в том числе после обновления.'
            : 'Укажите полный путь к файлу .exe.') +
          '</p><div class="row"><input id="path" type="text" placeholder="' +
          (folder ? '%LOCALAPPDATA%\\Discord' : 'C:\\Apps\\Program.exe') +
          '">' +
          btn('browse', 'Обзор', 'secondary', id) +
          '</div>' +
          (folder ? btn('discord', 'Вставить путь к Discord', 'menu accent') : '') +
          '<div class="row"><span>Направление</span>' +
          choose('new', state.defaultRoute === 'vpn' ? 'direct' : 'vpn') +
          '</div>',
        btn('close', 'Отмена') + btn('saveRule', 'Добавить', 'primary', id),
      );
      break;
    }
    case 'discord':
      $('#path').value = '%LOCALAPPDATA%\\Discord';
      break;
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
      else await send(state.wanted || state.phase === 'testing' ? 'stop' : 'connect');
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
$('#searchBox span').innerHTML = icon('search', 22);
$('#powerIcon').innerHTML = icon('power', 28);
for (const b of document.querySelectorAll('header button,.tools button'))
  b.innerHTML = icon(b.dataset.a === 'listMenu' ? 'more' : b.dataset.a, b.closest('header') ? 15 : 19);
document.body.classList.toggle('light', localStorage.light === '1');
window.desktop.onImport((value) => {
  if (!dlg.open) add(value);
});
render();
poll();
setInterval(updateClock, 1000);
