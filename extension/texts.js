// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
export const say = (key, ...values) => chrome.i18n.getMessage(key, values);

document.documentElement.lang = say('@@ui_locale').split('_')[0] === 'tr' ? 'tr' : 'en';
for (const element of document.querySelectorAll('[data-text]')) element.textContent = say(element.dataset.text);
