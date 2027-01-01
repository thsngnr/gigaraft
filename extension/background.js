// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
import { handOver, look } from './links.js';

chrome.runtime.onInstalled.addListener(({ reason }) => {
  chrome.contextMenus.create({
    id: 'link',
    title: chrome.i18n.getMessage('menu'),
    contexts: ['link'],
    targetUrlPatterns: ['http://*/*', 'https://*/*'],
  });
  if (reason === 'install') chrome.tabs.create({ url: 'welcome.html' });
});

/** For the page that lets the user copy it. Not in the address of that page, which would be in the history. */
let refused = null;

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  const place = look(info.linkUrl);
  const link = place?.kind === 'file' ? place.link : info.linkUrl;
  const address = handOver(link);
  try {
    if (!address || !(tab?.id >= 0)) throw new Error('cannot be handed over');
    await chrome.tabs.update(tab.id, { url: address });
  } catch {
    refused = link;
    await chrome.tabs.create({ url: 'popup.html?refused' });
  }
});

chrome.runtime.onMessage.addListener((message, sender, answer) => {
  if (message === 'refused') answer(refused);
});
