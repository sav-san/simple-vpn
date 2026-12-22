import fs from 'node:fs';
import { join, resolve } from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
const build = resolve(process.argv[2]);
const require = createRequire(join(build, 'buildtools', 'package.json'));
const { flipFuses, FuseVersion, FuseV1Options: f } = require('@electron/fuses');
const R = require('resedit');
const dist = join(build, 'dist'),
  app = join(dist, 'resources', 'app'),
  agent = join(dist, 'agent');
fs.mkdirSync(app, { recursive: true });
fs.mkdirSync(agent, { recursive: true });
for (const file of [
  'package.json',
  'index.html',
  'ui.js',
  'analytics.js',
  'processes.js',
  'style.css',
  'preload.js',
  'main.js',
  'app.ico',
  'channel.js',
  'config.js',
])
  fs.copyFileSync(join(root, file), join(app, file));
for (const file of [
  'service.js',
  'eligibility.js',
  'traffic.js',
  'profiles.js',
  'monitor.js',
  'engine.js',
  'channel.js',
  'config.js',
])
  fs.copyFileSync(join(root, file), join(agent, file));
for (const file of ['node.exe', 'Node-LICENSE', 'sing-box-v1.13.21-source.tar.gz'])
  fs.copyFileSync(join(build, file), join(agent, file));
fs.cpSync(join(dist, 'core'), join(agent, 'core'), { recursive: true });
fs.copyFileSync(join(root, 'LICENSE'), join(agent, 'core', 'COPYING.txt'));
fs.copyFileSync(join(root, 'packaging', 'task.ps1'), join(agent, 'task.ps1'));
const modules = join(build, 'buildtools', 'node_modules');
for (const name of ['jsqr', 'flag-icons', 'i18n-iso-countries'])
  fs.copyFileSync(join(modules, name, 'LICENSE'), join(app, name + '-LICENSE'));
fs.copyFileSync(join(modules, 'jsqr/dist/jsQR.js'), join(app, 'jsQR.js'));
const countries = { eu: ['europe', 'европа'], gb: ['uk', 'великобритания'], us: ['usa', 'сша'] };
for (const lang of ['ru', 'en']) {
  const db = require('i18n-iso-countries/langs/' + lang + '.json').countries;
  for (const [id, v] of Object.entries(db)) {
    const k = id.toLowerCase();
    if (!fs.existsSync(join(modules, 'flag-icons/flags/1x1', k + '.svg'))) continue;
    (countries[k] ??= []).push(
      ...[k, ...[v].flat()]
        .map((s) =>
          s
            .toLowerCase()
            .replace(/[^\p{L}]+/gu, ' ')
            .trim(),
        )
        .filter(Boolean),
    );
  }
}
fs.cpSync(join(modules, 'flag-icons/flags/1x1'), join(app, 'flags'), { recursive: true });
fs.writeFileSync(join(app, 'countries.js'), 'const countries=' + JSON.stringify(countries) + ';');
const src = join(dist, 'electron.exe'),
  dest = join(dist, 'VPN Tester.exe');
const exe = R.NtExecutable.from(fs.readFileSync(src), { ignoreCert: true });
const res = R.NtExecutableResource.from(exe);
const icon = R.Data.IconFile.from(fs.readFileSync(join(root, 'app.ico')));
for (const group of R.Resource.IconGroupEntry.fromEntries(res.entries))
  R.Resource.IconGroupEntry.replaceIconsForResource(
    res.entries,
    group.id,
    group.lang,
    icon.icons.map((item) => item.data),
  );
for (const vi of R.Resource.VersionInfo.fromEntries(res.entries)) {
  vi.setFileVersion(0, 1, 1, 0, 1033);
  vi.setProductVersion(0, 1, 1, 0, 1033);
  vi.setStringValues(
    { lang: 1033, codepage: 1200 },
    {
      FileDescription: 'VPN Tester',
      ProductName: 'VPN Tester',
      CompanyName: 'VPN Tester',
      InternalName: 'VPN Tester',
      OriginalFilename: 'VPN Tester.exe',
    },
  );
  vi.outputToResourceEntries(res.entries);
}
res.outputResource(exe);
fs.writeFileSync(dest, Buffer.from(exe.generate()));
await flipFuses(dest, {
  version: FuseVersion.V1,
  [f.RunAsNode]: false,
  [f.EnableNodeOptionsEnvironmentVariable]: false,
  [f.EnableNodeCliInspectArguments]: false,
});
