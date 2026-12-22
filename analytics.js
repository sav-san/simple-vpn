'use strict';
// This view receives a rolling window of byte deltas, never a connection list.
const analytics = (() => {
  let session;
  let range = 5,
    useVPN = false;
  const time = (ms, seconds = false) =>
    new Date(ms).toLocaleTimeString('ru-RU', {
      hour: '2-digit',
      minute: '2-digit',
      ...(seconds ? { second: '2-digit' } : {}),
    });
  const units = ['Б', 'КБ', 'МБ', 'ГБ', 'ТБ'];
  function amount(bytes, speed = false) {
    if (!Number.isFinite(bytes)) return '—';
    let index = 0;
    while (bytes >= 1024 && index < units.length - 1) {
      bytes /= 1024;
      index++;
    }
    return (
      bytes.toLocaleString('ru-RU', { maximumFractionDigits: bytes < 10 ? 2 : 1 }) +
      ' ' +
      units[index] +
      (speed ? '/с' : '')
    );
  }
  const total = (a, b) => (a == null || b == null ? null : a + b);

  function series(samples, start) {
    let pc = 0,
      vpn = 0;
    const points = [];
    for (let i = 0; i < samples.length; i++) {
      const s = samples[i];
      if (s.time < start) continue;
      const elapsed = i ? (s.time - samples[i - 1].time) / 1000 : 0;
      const size = total(s.down, s.up),
        protectedSize = total(s.vpnDown, s.vpnUp);
      const rate = (value) => (elapsed > 0 && elapsed < 6 && value != null ? value / elapsed : null);
      pc += size ?? 0;
      vpn += protectedSize ?? 0;
      points.push({
        time: s.time,
        usage: [size == null ? null : pc, protectedSize == null ? null : vpn],
        speed: [rate(useVPN ? s.vpnDown : s.down), rate(useVPN ? s.vpnUp : s.up)],
      });
    }
    return points;
  }
  function chart(points, key, start, end, events) {
    const isSpeed = key === 'speed';
    const peak = Math.max(0, ...points.flatMap((p) => p[key]).filter(Number.isFinite));
    const max = peak || 1;
    const x = (t) => Math.max(0, Math.min(346, (346 * (t - start)) / (end - start)));
    const y = (n) => 80 - (73 * n) / max;
    const paths = [0, 1].map((i) => {
      let d = '',
        connected = false,
        last;
      for (const p of points) {
        const n = p[key][i];
        if (n == null) {
          connected = false;
          continue;
        }
        const px = x(p.time),
          py = y(n);
        d += (connected ? 'L' : 'M') + px.toFixed(2) + ' ' + py.toFixed(2);
        connected = true;
        last = { px, py };
      }
      const col = i ? 'var(--active)' : 'var(--chart)';
      return (
        '<path d="' +
        d +
        '" stroke="' +
        col +
        '" fill="none" stroke-width="1.8" stroke-linejoin="round"/>' +
        (last ? '<circle cx="' + last.px + '" cy="' + last.py + '" r="2.8" fill="' + col + '"/>' : '')
      );
    });
    let markers = '';
    if (isSpeed)
      for (const e of events) {
        const px = x(e.time);
        markers +=
          '<g><title>' +
          time(e.time, true) +
          ' · ' +
          esc(e.name ?? 'Отключение') +
          '</title>' +
          '<path d="M' +
          px +
          ' 4v77" stroke="var(--marker)" stroke-dasharray="3 3"/>' +
          '<circle cx="' +
          px +
          '" cy="4" r="2.7" fill="var(--marker)"/></g>';
      }
    return (
      '<div class="plot" data-key="' +
      key +
      '"><svg viewBox="-4 0 354 86" preserveAspectRatio="none" role="img" aria-label="' +
      (isSpeed ? 'Скорость приёма и отдачи, смены сервера' : 'Объём трафика компьютера и VPN') +
      '">' +
      '<path d="M0 7h346M0 43.5h346M0 80h346" stroke="var(--edge)" opacity=".7" stroke-width=".8"/>' +
      paths.join('') +
      markers +
      '</svg><div class="axis">' +
      [0, 0.5, 1].map((n) => '<span>' + time(start + (end - start) * n, range === 1) + '</span>').join('') +
      '</div><output hidden></output></div>'
    );
  }
  function legend(a, b, values, rate) {
    return (
      '<div class="legend">' +
      [a, b]
        .map((label, i) => '<span>' + label + ' <b>' + amount(values?.[i], rate) + '</b></span>')
        .join('') +
      '</div>'
    );
  }
  function draw(view) {
    const { samples, events } = view.data;
    const end = Date.now(),
      start = end - range * 60000;
    const points = series(samples, start);
    const marks = events.filter((e) => e.time >= start);
    const latest = points.at(-1);
    const summary = [0, 1].map((i) => points.findLast((p) => p.usage[i] != null)?.usage[i]);
    const old = view.content.scrollTop;
    view.content.innerHTML =
      '<article class="chart"><h2>Объём трафика</h2>' +
      legend('Весь ПК', 'VPN', summary, false) +
      chart(points, 'usage', start, end, []) +
      '</article><article class="chart"><div class="row"><h2>Скорость</h2>' +
      '<div class="segments"><button data-source="pc" aria-pressed="' +
      !useVPN +
      '">Весь ПК</button><button data-source="vpn" aria-pressed="' +
      useVPN +
      '">VPN</button></div></div>' +
      legend('Приём', 'Отдача', latest?.speed, true) +
      chart(points, 'speed', start, end, marks) +
      '</article><div class="eventHeading"><h2>Смена серверов</h2><small>За ' +
      range +
      ' мин</small></div>' +
      (marks.length
        ? marks
            .slice()
            .reverse()
            .map(
              (e) =>
                '<div class="event"><time>' +
                time(e.time, true) +
                '</time><span class="name">' +
                (e.name ? flag(e.name) + ' ' + esc(stripFlag(e.name)) : 'Отключение') +
                '</span></div>',
            )
            .join('')
        : '<p>За этот период переключений не было.</p>') +
      '<p class="method">Весь ПК — сетевые адаптеры со шлюзом, включая VPN и локальную сеть. При раздельной маршрутизации VPN оценивается по активным соединениям. Короткие передачи могут быть пропущены.</p>';
    view.content.scrollTop = old;
    for (const plot of view.content.querySelectorAll('.plot')) {
      const key = plot.dataset.key,
        tip = plot.querySelector('output');
      plot.onpointermove = (e) => {
        const box = plot.getBoundingClientRect();
        const fraction = Math.min(1, Math.max(0, (e.clientX - box.left) / box.width));
        const t = start + fraction * (end - start);
        const point = points.reduce(
          (best, p) => (Math.abs(p.time - t) < Math.abs((best?.time ?? -Infinity) - t) ? p : best),
          null,
        );
        if (!point || Math.abs(point.time - t) > Math.max(4000, range * 700)) {
          tip.hidden = true;
          return;
        }
        tip.hidden = false;
        tip.textContent =
          time(point.time, true) + ' · ' + point[key].map((v) => amount(v, key === 'speed')).join(' / ');
        tip.style.left =
          Math.min(box.width - tip.offsetWidth, Math.max(0, fraction * box.width - tip.offsetWidth / 2)) +
          'px';
      };
      plot.onpointerleave = () => (tip.hidden = true);
    }
  }

  function unmount() {
    if (session) clearInterval(session.timer);
    session = null;
  }
  function mount(panel, call) {
    if (session) return;
    panel.innerHTML =
      '<div class="row analysis-title"><h1>Аналитика</h1><div class="segments">' +
      [1, 5, 15, 60]
        .map(
          (minutes) =>
            '<button data-range="' +
            minutes +
            '" aria-pressed="' +
            (range === minutes) +
            '">' +
            (minutes === 60 ? '1 ч' : minutes + ' м') +
            '</button>',
        )
        .join('') +
      '</div></div><div id="content"><p>Получаем данные…</p></div>';
    const view = (session = {
      content: panel.querySelector('#content'),
      data: { samples: [], events: [] },
    });
    panel.onclick = (e) => {
      if (session !== view) return;
      if (e.target.dataset.range) {
        range = Number(e.target.dataset.range);
        for (const b of panel.querySelectorAll('[data-range]'))
          b.setAttribute('aria-pressed', String(e.target === b));
      } else if (e.target.dataset.source) useVPN = e.target.dataset.source === 'vpn';
      else return;
      draw(view);
    };
    async function refresh() {
      if (view.pending || document.hidden) return;
      view.pending = true;
      try {
        view.data = await call('analytics');
        if (session === view && !view.content.querySelector('output:not([hidden])')) draw(view);
      } catch {
        if (session === view) view.content.innerHTML = '<p>Статистика временно недоступна.</p>';
      } finally {
        view.pending = false;
      }
    }
    view.timer = setInterval(refresh, 2000);
    refresh();
  }
  return { mount, unmount };
})();
