// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
import { handOver, look } from './links.js';
import { sizes } from './sizes.js';
import { say } from './texts.js';

const get = id => document.getElementById(id);
const show = (title, text) => { get('title').textContent = title; get('text').textContent = text; };

/** Like Gigaraft itself: 1 GB is 1,000,000,000 bytes. */
function readable(bytes) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let unit = 0;
  while (bytes >= 999.95 && unit < units.length - 1) { bytes /= 1000; unit++; }
  return `${bytes.toLocaleString(document.documentElement.lang, { maximumFractionDigits: 1, minimumFractionDigits: unit ? 1 : 0 })} ${units[unit]}`;
}

function offer(label, action) {
  get('go').textContent = label;
  get('go').hidden = false;
  get('form').onsubmit = event => { event.preventDefault(); action(); };
}

/** A list that arrives after the user has decided must not change the page. */
let isDecided = false;

async function open(tab, link, file) {
  isDecided = true;
  const address = handOver(link, file);
  try {
    if (!address) throw new Error('too long');
    await chrome.tabs.update(tab.id, { url: address });
    get('text').textContent = say('sent');
  } catch {
    letCopy(link);
  }
}

/** The browser cannot hand it over, but the user can. */
function letCopy(link) {
  show('Gigaraft', say('refused'));
  get('list').hidden = true;
  offer(say('copy'), async () => {
    await navigator.clipboard.writeText(link);
    get('text').textContent = say('copied');
  });
}

function list(tab, place, choices) {
  show(place.name, '');
  get('legend').textContent = say('which');
  for (const choice of choices) {
    const row = document.createElement('label');
    const button = Object.assign(document.createElement('input'), { type: 'radio', name: 'size', value: choice.file, checked: choice.suggested, required: true });
    const name = Object.assign(document.createElement('span'), { textContent: choice.title });
    const size = Object.assign(document.createElement('b'), { textContent: readable(choice.size) });
    row.append(button, name, size);
    get('list').append(row);
  }
  get('list').hidden = false;
  offer(say('open'), () => open(tab, place.link, new FormData(get('form')).get('size')));
  // Not if the user is already somewhere else with the keyboard.
  if (document.activeElement === document.body) (get('list').querySelector(':checked') ?? get('list').querySelector('input')).focus();
}

async function start() {
  if (location.search === '?refused') {
    const link = await chrome.runtime.sendMessage('refused');
    if (link) letCopy(link);
    else show('Gigaraft', say('nothing'));
    return;
  }
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const place = look(tab?.url ?? '');
  if (!place) { show('Gigaraft', say('nothing')); return; }
  if (place.kind === 'file') {
    show(place.name, say('file'));
    offer(say('open'), () => open(tab, place.link));
    return;
  }

  show(place.name, place.kind === 'model' ? say('reading') : say('inside'));
  offer(say('open'), () => open(tab, place.link));
  if (place.kind !== 'model') return;
  try {
    // Without the login of the browser: the list of files is public, or it is not our business.
    const answer = await fetch(place.list, { credentials: 'omit', signal: AbortSignal.timeout(15000) });
    if (isDecided) return;
    if (!answer.ok) { show(place.name, say('unreadable')); return; }
    const files = (await answer.json()).siblings ?? [];
    if (isDecided) return;
    const choices = sizes(files.map(file => ({ path: file.rfilename, size: file.size ?? 0 })));
    if (choices.length) list(tab, place, choices);
    else show(place.name, say('inside'));
  } catch {
    if (!isDecided) show(place.name, say('unreadable'));
  }
}

start();
