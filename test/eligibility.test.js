'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { eligible } = require('../eligibility');

const check = (name, server = 'gw.example.net') => eligible({ name, outbound: { server } });

test('auto allows known foreign locations with flags, country names/codes and city labels', () => {
  for (const name of [
    '🇩🇪',
    '🇪🇺',
    '🇸🇪 SE',
    'UK',
    'Europe 2',
    'Latvia',
    'ФИНЛЯНДИЯ №3',
    'Швеция',
    'Эстония',
    'Нидерланды',
    'Deutschland',
    'Frankfurt-01',
    'Австрия',
    'eu-west',
    'nl03',
    '[US] 9',
    'United States',
    'London',
    'Таллинн',
    'Беларусь',
    'Belarus',
    'Cyprus',
    'Peru',
    'Руанда',
  ]) {
    assert.equal(check(name), true, name);
  }
  assert.ok(check('Node 5', 'de01.example.net'));
});

test('auto vetoes Russian and Kazakh locations even with conflicting foreign labels', () => {
  for (const marker of [
    'Россия',
    'МОСКВА',
    '🇷🇺',
    'RU-1',
    'Ru01',
    '🇰🇿',
    'KZ2',
    'Казахстан',
    'ҚАЗАҚСТАН',
    'Санкт-Петербург',
    'Российская Федерация',
    'РФ',
    'Russia',
    'Russian Federation',
    'Kazakhstan',
    'Rossiya',
    'Astana',
    'Алматы',
    'Москва',
    'Moscow',
    'МСК',
    'СПБ',
    'Kazan',
  ]) {
    assert.equal(check(marker + ' → 🇩🇪 Germany'), false, marker);
  }
  for (const host of ['s1.ru', 's1.kz', 'kz3.example.net', 'node.msk.example.org', 'gateway.xn--p1ai']) {
    assert.equal(check('Estonia', host), false, host);
  }
});

test('auto excludes LTE bypass variants regardless of location', () => {
  for (const marker of [
    '[Обход LTE]',
    'обход-LTE',
    'ОБХОД_ЛТЕ',
    'ОбходLTE',
    'OBHOD LTE',
    'LTE bypass',
    'Обход\u00a0ＬＴＥ',
    'об\u200bход L.T.E.',
  ]) {
    assert.equal(check(marker + ' Europe 1 [46.39 GiB]'), false, marker);
  }
});

test('auto refuses ambiguous or unknown locations', () => {
  for (const name of [
    'Node 7',
    'auto',
    'Server No. 1',
    'Gateway in test',
    'Fast',
    'Premium 50 GB',
    '10.0.0.1',
    '',
    'VLESS TCP REALITY',
    'VLESS WS TLS',
    'SS',
    'SS + WS',
    'TLS CA',
    'VPN 50 ms',
    'Gateway',
    'Server ID 9',
    'Unknown',
    'example.com',
  ]) {
    assert.equal(check(name), false, name);
  }
  assert.equal(eligible(), false);
  assert.equal(check('gw.example.io', 'gw.example.io'), false);
});
