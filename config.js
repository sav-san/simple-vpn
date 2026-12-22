'use strict';

const windows = require('node:path').win32;

const folders = [
  'LOCALAPPDATA',
  'APPDATA',
  'USERPROFILE',
  'PROGRAMFILES',
  'PROGRAMFILES(X86)',
  'PROGRAMW6432',
  'PROGRAMDATA',
  'PUBLIC',
  'SYSTEMDRIVE',
  'SYSTEMROOT',
  'WINDIR',
];

function isRoute(value) {
  return value === 'vpn' || value === 'direct';
}

function normalizeRule(rule) {
  if (
    !rule ||
    !['file', 'folder'].includes(rule.kind) ||
    typeof rule.path !== 'string' ||
    !isRoute(rule.action)
  ) {
    throw new Error('Проверьте тип правила, путь и направление трафика.');
  }
  const { kind, action } = rule;
  // Only expand a known Windows folder at the start. Never interpolate unrelated
  // secrets from the main process environment into a path returned to the UI.
  const input = rule.path
    .trim()
    .replace(/^"([^"]+)"$/, '$1')
    .replace(/^%([^%]+)%(?=[\\/]|$)/, (_, key) => {
      const name = key.toUpperCase();
      if (!folders.includes(name) || !process.env[name]) {
        throw new Error('Не удалось определить системную папку. Выберите её вручную.');
      }
      return process.env[name];
    })
    .replaceAll('/', '\\');
  const drive = /^[a-z]:\\/i.test(input);
  const unc = /^\\\\[^\\]+\\[^\\]+/.test(input);
  const parts = (drive ? input.slice(3) : input).split('\\');
  if ((!drive && !unc) || input.length > 32767 || parts.some((p) => /[<>:"|?*\x00-\x1f]|[. ]$/.test(p))) {
    throw new Error('Укажите полный путь Windows без масок и относительных переходов.');
  }
  let path = windows.normalize(input);
  const root = windows.parse(path).root;
  if (kind === 'file' && (path === root || windows.extname(path).toLowerCase() !== '.exe')) {
    throw new Error('Укажите путь к файлу .exe.');
  }
  if (path !== root) path = path.replace(/\\$/, '');
  return { kind, path, action };
}

function sortedRules(rules) {
  if (!Array.isArray(rules)) throw new Error('Проверьте список правил.');
  const seen = new Set();
  const result = rules.map(normalizeRule);
  for (const { path } of result) {
    const key = path.toLowerCase();
    if (seen.has(key)) throw new Error('Для этого пути уже есть правило.');
    seen.add(key);
  }
  // First match wins. Exact programs override folders, then more specific
  // folders override their parents, regardless of the order of selection.
  return result.sort((a, b) =>
    a.kind === b.kind ? b.path.length - a.path.length : a.kind === 'file' ? -1 : 1,
  );
}

function tag(route) {
  return route === 'vpn' ? 'VPN' : 'direct';
}

function processRule({ kind, path, action }) {
  // sing-box uses Go regexp. Match the directory separator as part of the
  // prefix so e.g. SampleAppCanary is not considered a child of SampleApp.
  const folder = kind === 'folder';
  const prefix = folder && !path.endsWith('\\') ? path + '\\' : path;
  const literal = prefix.replace(/[.*+?^{}$()|[\]\\]/g, '\\$&');
  return {
    process_path_regex: ['(?i)^' + literal + (folder ? '.+' : '') + '$'],
    action: 'route',
    outbound: tag(action),
  };
}

function buildConfig({
  servers,
  selectedId,
  selectionIds,
  mode = 'mixed',
  defaultRoute = 'vpn',
  rules = [],
  port,
  secret,
  probeOnly = false,
  blockUntilSelected = false,
}) {
  if (
    !Number.isInteger(port) ||
    port < 1 ||
    port > 65535 ||
    typeof secret !== 'string' ||
    !/^[\x21-\x7e]+$/.test(secret)
  ) {
    throw new Error('Проверьте параметры локального управления.');
  }
  if ((!isRoute(mode) && mode !== 'mixed') || !isRoute(defaultRoute)) {
    throw new Error('Неизвестный режим подключения.');
  }
  if (!Array.isArray(servers) || !servers.length) throw new Error('Сначала добавьте сервер.');
  const ids = servers.map((server) => server.id);
  const selected = selectedId ?? ids[0];
  if (
    !ids.includes(selected) ||
    new Set(ids).size !== ids.length ||
    ids.some((id) => typeof id !== 'string' || !id || ['direct', 'VPN', 'GLOBAL', 'WAIT'].includes(id))
  ) {
    throw new Error('Проверьте список серверов и выбранный сервер.');
  }

  // The selector only exposes eligible routes. Other outbounds can still be
  // measured by ID without making them available for failover.
  const allowed = selectionIds || ids;
  if (!allowed.includes(selected) || allowed.some((id) => !ids.includes(id)))
    throw Error('Сервер недоступен для подключения.');
  const mixed = mode === 'mixed';
  const routeRules = [{ port: 53, action: 'hijack-dns' }];
  if (mixed && !probeOnly) routeRules.push(...sortedRules(rules).map(processRule));

  // Bootstrap the proxy endpoints independently so a broken selection cannot
  // prevent resolving a backup. Windows shares its resolver across processes:
  // keep application DNS inside the tunnel in both mixed and VPN-only modes.
  const doh = { type: 'https', server: '1.1.1.1', tls: { server_name: 'cloudflare-dns.com' } };
  const dns = {
    servers: [{ ...doh, tag: 'bootstrap' }],
    final: 'bootstrap',
    strategy: 'prefer_ipv4',
    independent_cache: true,
  };
  if (mode !== 'direct' && !probeOnly) {
    dns.servers.push({ ...doh, tag: 'protected', detour: 'VPN' });
    dns.final = 'protected';
  }
  return {
    log: { level: 'warn' },
    dns,
    inbounds: probeOnly
      ? []
      : [
          {
            type: 'tun',
            interface_name: 'SimpleVPN',
            address: ['172.29.254.1/30', 'fdac:76cb:a235::1/126'],
            mtu: 1400,
            auto_route: true,
            strict_route: true,
          },
        ],
    outbounds: [
      {
        type: 'selector',
        tag: 'VPN',
        outbounds: blockUntilSelected ? ['WAIT', ...allowed] : allowed,
        default: blockUntilSelected ? 'WAIT' : selected,
        interrupt_exist_connections: true,
      },
      ...(blockUntilSelected ? [{ type: 'block', tag: 'WAIT' }] : []),
      ...servers.map(({ id, outbound }) => ({ ...outbound, tag: id })),
      { type: 'direct', tag: 'direct' },
    ],
    route: {
      auto_detect_interface: !probeOnly,
      default_domain_resolver: 'bootstrap',
      find_process: !probeOnly && mixed,
      rules: probeOnly ? [] : routeRules,
      final: tag(mixed ? defaultRoute : mode),
    },
    experimental: {
      clash_api: {
        external_controller: '127.0.0.1:' + port,
        secret,
        access_control_allow_origin: ['http://127.0.0.1:' + port],
      },
    },
  };
}

module.exports = { normalizeRule, sortedRules, buildConfig };
