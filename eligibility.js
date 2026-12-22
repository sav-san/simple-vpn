'use strict';

// This is a conservative filter for provider labels, not IP geolocation.
// Keep it local, including when the UI is closed or Windows is starting up.
const regions = new Set(
  `AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ
   CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET EU
   FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU
   ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY LA LB LC LI LK LR LS LT LU LV LY
   MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ
   OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ
   TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS XK YE YT ZA ZM ZW`.split(
    /\s+/,
  ),
);

function words(value) {
  return value
    .toLowerCase()
    .replaceAll('ё', 'е')
    .replace(/[^\p{L}]+/gu, ' ')
    .trim();
}

const names = new Set();
for (const language of ['ru', 'en']) {
  const regionsInLanguage = new Intl.DisplayNames(language, { type: 'region', fallback: 'none' });
  for (const code of regions) {
    const name = regionsInLanguage.of(code);
    if (name) names.add(words(name));
  }
}
for (const name of [
  'европа',
  'europe',
  'евросоюз',
  'usa',
  'сша',
  'uae',
  'британия',
  'great britain',
  'england',
  'англия',
  'turkey',
  'holland',
  'голландия',
  'hong kong',
  'гонконг',
  'южная корея',
  'кыргызстан',
  'deutschland',
  'amsterdam',
  'амстердам',
  'rotterdam',
  'роттердам',
  'helsinki',
  'хельсинки',
  'stockholm',
  'стокгольм',
  'frankfurt',
  'франкфурт',
  'berlin',
  'берлин',
  'munich',
  'мюнхен',
  'dusseldorf',
  'дюссельдорф',
  'warsaw',
  'варшава',
  'riga',
  'рига',
  'vilnius',
  'вильнюс',
  'tallinn',
  'таллин',
  'таллинн',
  'paris',
  'париж',
  'london',
  'лондон',
  'madrid',
  'мадрид',
  'lisbon',
  'лиссабон',
  'vienna',
  'вена',
  'prague',
  'прага',
  'istanbul',
  'стамбул',
  'zurich',
  'цюрих',
  'dubai',
  'дубай',
  'tokyo',
  'токио',
  'new york',
  'нью йорк',
  'los angeles',
  'лос анджелес',
  'toronto',
  'торонто',
  'seoul',
  'сеул',
])
  names.add(name);

// Names contain only letters and single spaces after normalization.
const location = new RegExp('(?:^| )(?:' + [...names].join('|') + ')(?: |$)', 'u');
const forbidden = new Set(
  `ru rus рф ру рос rusland rossiya rossia rossija мск msk mow moscow москва moskva спб spb питер piter
   петербург петербургский petersburg peterburg новосибирск novosibirsk казань kazan екатеринбург yekaterinburg
   калининград kaliningrad сочи sochi владивосток vladivostok самара samara новгород краснодар krasnodar
   kz kaz qaz кз рк казах казахстан қазақстан kazakhstan kazahstan kazakstan qazaqstan kazaxstan қаз
   алматы алмата алма almaty alma astana астана шымкент shymkent караганда karaganda`.split(/\s+/),
);

// Avoid granting access to a generic label such as "Server No. 1", "in testing"
// or "50 GB". Ambiguous two-letter country names need an explicit code format.
const codes = new Set(
  'AE AT AU AZ BE BG BR BY CA CH CN CY CZ DE DK EE ES EU FI FR GB GE GR HK HU IE IL IN IS IT JP KG KR LT LU LV MD NL NO PL PT RO RS SE SG SK TR UA UK US UZ VN ZA'.split(
    ' ',
  ),
);
const ambiguous = new Set('AT BE BY CA GB IN IS IT NO US'.split(' '));
function hasLocation(name) {
  if (location.test(words(name))) return true;
  for (const match of name.matchAll(/\p{L}+/gu)) {
    const code = match[0].toUpperCase();
    if (!codes.has(code)) continue;
    if (!ambiguous.has(code)) return true;
    if (code !== match[0] && !/^\d/.test(name.slice(match.index + 2))) continue;
    const prefix = name.slice(0, match.index).trimEnd();
    if (prefix === '' || /[\[(]$/.test(prefix)) return true;
  }
  return false;
}

function eligible(server) {
  const normalize = (value) =>
    String(value ?? '')
      .normalize('NFKC')
      .replace(/[\p{Cf}\uFE0E\uFE0F]/gu, '');
  const name = normalize(server?.name);
  const host = normalize(server?.outbound?.server).toLowerCase();
  const tokens = words(name + ' ' + host).split(' ');
  // Exclusions always take priority, even for chains or contradictory labels.
  if (/🇷🇺|🇰🇿|xn--p1ai|xn--80ao21a/u.test(name + ' ' + host)) return false;
  if (
    tokens.some((word) => forbidden.has(word) || /^(?:росси|русск|казахст|russia|kazakh|росия)/.test(word))
  )
    return false;
  const compact = tokens.join('');
  if (
    tokens.includes('lte') ||
    tokens.includes('лте') ||
    /(?:обход|obhod|obkhod|obxod|bypass)(?:lte|лте)|(?:lte|лте)(?:bypass|обход)/.test(compact)
  )
    return false;

  for (const pair of name.matchAll(/\p{Regional_Indicator}{2}/gu)) {
    const code = Array.from(pair[0], (letter) =>
      String.fromCharCode(letter.codePointAt(0) - 0x1f1e6 + 65),
    ).join('');
    if (regions.has(code)) return true;
  }
  // Hosting domains and generic country-code TLDs alone don't identify an exit.
  // Accept an explicit location in the server label, or in a node's host prefix.
  const node = !host.includes(':') && host.split('.').length >= 3 ? host.split('.')[0] : '';
  return hasLocation(name.toLowerCase() === host ? '' : name) || hasLocation(node);
}

module.exports = { eligible };
