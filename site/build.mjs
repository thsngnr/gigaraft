// Builds gigaraft.com into site/dist. Usage: node site/build.mjs
import { copyFileSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { texts } from './texts.mjs';

const here = import.meta.dirname;
const dist = join(here, 'dist');
const SITE = 'https://gigaraft.com';
const CODE = 'https://github.com/thsngnr/gigaraft';
const SUPPORT = 'https://github.com/sponsors/thsngnr';

const shot = (t, name, alt, first) =>
  `<picture><source media="(max-width: 40rem)" srcset="/img/${t.shots}/${name}-small.png" width="560" height="660"><img class="shot" src="/img/${t.shots}/${name}.png" width="1440" height="860" alt="${alt}"${first ? ' fetchpriority="high"' : ' loading="lazy"'}></picture>`;
const items = list => `<ul>${list.map(x => `<li>${x}</li>`).join('')}</ul>`;
const moment = ([name, size], bar) => `<li><div><b>${name}</b><span>${size}</span></div>${bar}</li>`;

const home = t => `
<div class="hero"><div class="wrap">
  <h1>${t.h1}</h1><p>${t.lead}</p>
  <div class="acts"><a class="go" href="${CODE}">${t.code}</a><span>${t.soon}</span></div>
  ${shot(t, '1-downloads', t.shot1, true)}
</div></div>
<section><div class="wrap">
  <h2>${t.resume}</h2><p>${t.resumeLead}</p>
  <ul class="moments">
    ${moment(t.m1, '<div class="bar" style="--at:60%"><i></i></div>')}
    ${moment(t.m2, '<div class="bar off" style="--at:60%"><i></i></div>')}
    ${moment(t.m3, '<div class="bar" style="--at:74%;--from:60%"><i></i><u></u></div>')}
  </ul>
  <p class="more">${t.note}</p>
</div></section>
<section class="band"><div class="wrap">
  <div class="pair"><div><h2>${t.find}</h2>${items(t.findList)}</div>${shot(t, '2-discover', t.shot2)}</div>
  <div class="pair turn"><div><h2>${t.use}</h2>${items(t.useList)}</div>${shot(t, '3-model', t.shot3)}</div>
</div></section>
<section><div class="wrap">
  <h2>${t.rest}</h2>
  <dl class="list">${t.restList.map(([a, b]) => `<div><dt>${a}</dt><dd>${b}</dd></div>`).join('')}
    <div><dt>${t.not}</dt><dd>${t.notText}</dd></div></dl>
</div></section>
<section class="band"><div class="wrap">
  <h2>${t.priv}</h2><p>${t.privText}</p><p class="more"><a href="${t.privacy}">${t.privMore}</a></p>
</div></section>`;

const page = (lang, kind) => {
  const t = texts[lang], o = texts[lang === 'en' ? 'tr' : 'en'];
  const path = kind === 'privacy' ? 'privacy' : 'home';
  const title = { home: t.title, privacy: t.privTitle, lost: t.lost }[kind];
  const body = {
    home: () => home(t),
    privacy: () => `<div class="wrap page"><h1>${t.privTitle}</h1>${t.privBody}</div>`,
    lost: () => `<div class="wrap page"><h1>${t.lost}</h1><p>${t.lostText}</p><p><a href="${t.home}">${t.lostBack}</a></p></div>`,
  }[kind]();
  const place = kind === 'lost' ? '<meta name="robots" content="noindex">' : `<link rel="canonical" href="${SITE}${t[path]}">
<link rel="alternate" hreflang="en" href="${SITE}${texts.en[path]}"><link rel="alternate" hreflang="tr" href="${SITE}${texts.tr[path]}">`;
  return `<!DOCTYPE html>
<html lang="${lang}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title}</title><meta name="description" content="${t.about}">
${place}
<link rel="icon" href="/gigaraft.svg" type="image/svg+xml"><link rel="stylesheet" href="/style.css">
<meta property="og:title" content="${title}"><meta property="og:description" content="${t.about}">
<meta property="og:type" content="website">${kind === 'lost' ? '' : `<meta property="og:url" content="${SITE}${t[path]}">`}
<meta property="og:image" content="${SITE}/img/${t.shots}/1-downloads.png"><meta name="twitter:card" content="summary_large_image">
</head><body><a class="skip" href="#content">${t.skip}</a>
<header><div class="wrap"><a class="name" href="${t.home}"><img src="/gigaraft.svg" width="36" height="36" alt="">Gigaraft</a>
<nav><a href="${CODE}">${t.navCode}</a><a href="${t.privacy}">${t.navPrivacy}</a><a href="${o[path]}" lang="${lang === 'en' ? 'tr' : 'en'}">${t.other}</a></nav></div></header>
<main id="content">${body}</main>
<footer><div class="wrap"><div class="links"><a href="${CODE}">GitHub</a><a href="${t.privacy}">${t.navPrivacy}</a><a href="${SUPPORT}">${t.support}</a><a href="mailto:support@gigaraft.com">${t.mail}</a></div><p>${t.legal}</p></div></footer>
</body></html>
`;
};

rmSync(dist, { recursive: true, force: true });
mkdirSync(join(dist, 'tr'), { recursive: true });
writeFileSync(join(dist, 'index.html'), page('en', 'home'));
writeFileSync(join(dist, 'privacy.html'), page('en', 'privacy'));
writeFileSync(join(dist, 'tr/index.html'), page('tr', 'home'));
writeFileSync(join(dist, 'tr/gizlilik.html'), page('tr', 'privacy'));
// Without these the host shows the home page for every wrong address.
writeFileSync(join(dist, '404.html'), page('en', 'lost'));
writeFileSync(join(dist, 'tr/404.html'), page('tr', 'lost'));
copyFileSync(join(here, 'style.css'), join(dist, 'style.css'));
copyFileSync(join(here, '../docs/logo/gigaraft.svg'), join(dist, 'gigaraft.svg'));
for (const lang of ['en-US', 'tr-TR']) {
  mkdirSync(join(dist, 'img', lang), { recursive: true });
  for (const name of ['1-downloads', '2-discover', '3-model']) {
    copyFileSync(join(here, '../docs/store', lang, `${name}.png`), join(dist, 'img', lang, `${name}.png`));
    // A whole window is too small to read on a phone. These show the app in a small window.
    copyFileSync(join(here, 'img', lang, `${name}.png`), join(dist, 'img', lang, `${name}-small.png`));
  }
}
// Hugging Face reads here who asks when somebody signs in with the browser. The address is in
// crates/huggingface/src/oauth.rs and must never change. Any port of this computer may answer.
mkdirSync(join(dist, '.well-known'));
writeFileSync(join(dist, '.well-known/oauth-cimd'), `${JSON.stringify({
  client_id: `${SITE}/.well-known/oauth-cimd`,
  client_name: 'Gigaraft',
  client_uri: SITE,
  logo_uri: `${SITE}/gigaraft.svg`,
  redirect_uris: ['http://127.0.0.1/callback'],
  grant_types: ['authorization_code', 'refresh_token'],
  response_types: ['code'],
  token_endpoint_auth_method: 'none',
}, null, 2)}\n`);
writeFileSync(join(dist, '_headers'), `/.well-known/oauth-cimd
  Content-Type: application/json
/*
  Content-Security-Policy: default-src 'none'; img-src 'self'; style-src 'self' 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'
  X-Content-Type-Options: nosniff
  Referrer-Policy: no-referrer
`);
console.log('site/dist');
