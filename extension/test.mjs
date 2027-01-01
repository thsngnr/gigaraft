// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
// Usage: node --test extension/test.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { handOver, look } from './links.js';
import { sizes } from './sizes.js';

test('knows what an address is', () => {
  const kind = address => look(address)?.kind ?? null;
  const model = look('https://huggingface.co/Qwen/Qwen3-4B-GGUF?library=x#files');
  assert.equal(model.link, 'https://huggingface.co/Qwen/Qwen3-4B-GGUF');
  assert.equal(model.list, 'https://huggingface.co/api/models/Qwen/Qwen3-4B-GGUF/revision/main?blobs=true');
  const branch = look('https://huggingface.co/a/b/tree/refs%2Fpr%2F1');
  assert.equal(branch.link, 'https://huggingface.co/a/b/tree/refs%2Fpr%2F1');
  const file = look('https://huggingface.co/a/b/blob/main/x/m%20n.gguf');
  assert.deepEqual([file.kind, file.name, file.link], ['file', 'm n.gguf', 'https://huggingface.co/a/b/resolve/main/x/m%20n.gguf']);
  assert.equal(look('https://www.modelscope.cn/models/a/b/files').link, 'https://modelscope.cn/models/a/b');
  assert.equal(kind('https://huggingface.co/datasets/a/b'), 'repository');
  for (const other of ['', 'chrome://extensions', 'https://huggingface.co/', 'https://huggingface.co/models?x=1',
    'https://huggingface.co/docs/hub', 'https://huggingface.co/Qwen', 'https://huggingface.co.example.com/a/b',
    'http://huggingface.co/a/b', 'https://huggingface.co/a/%E0%A4%A', 'https://modelscope.cn/home']) assert.equal(kind(other), null, other);
});

test('hands over whole addresses or none', () => {
  const link = 'https://example.com/a b?x=1&file=evil#"';
  const handed = new URL(handOver(link, 'q/ü&.gguf'));
  assert.deepEqual([...handed.searchParams], [['link', link], ['file', 'q/ü&.gguf']]);
  assert.equal(handOver(`https://example.com/?${'x'.repeat(2000)}`), null);
});

const read = (...paths) => sizes(paths.map((path, at) => ({ path, size: 100 + at }))).map(x => `${x.title}${x.suggested ? '*' : ''} ${x.size}`);

test('lists the sizes of a model', () => {
  assert.deepEqual(read('README.md', 'm-Q4_K_M.gguf', 'm-Q8_0.gguf', 'mmproj-F16.gguf', 'imatrix.gguf'), ['Q4_K_M* 101', 'Q8_0 102']);
  assert.deepEqual(read('Q8/m-Q8_0-00002-of-00002.gguf', 'Q8/m-Q8_0-00001-of-00002.gguf', 'm-UD-Q4_K_XL.gguf'), ['UD-Q4_K_XL 102', 'Q8_0 201']);
  assert.deepEqual(read('m-F16-00001-of-00003.gguf', 'm-Q4_K_M.gguf'), ['Q4_K_M* 101'], 'parts are missing');
  assert.deepEqual(read('m-F16-00000-of-00002.gguf', 'm-F16-00002-of-00002.gguf'), [], 'wrong numbers');
  assert.deepEqual(read('a-Q4_K_M.gguf', 'b-Q4_K_M.gguf'), ['a-Q4_K_M 100', 'b-Q4_K_M 101'], 'two models');
  assert.deepEqual(read('x/m-Q4_K_M.gguf', 'y/m-Q4_K_M.gguf'), ['x/m-Q4_K_M.gguf 100', 'y/m-Q4_K_M.gguf 101'], 'no guess');
  assert.deepEqual(read('model.safetensors'), []);
  assert.equal(sizes([{ path: 'Q8/m-00002-of-00002.gguf', size: 1 }, { path: 'Q8/m-00001-of-00002.gguf', size: 1 }])[0].file, 'Q8/m-00001-of-00002.gguf');
});

test('has every text in both languages and asks for no more rights', () => {
  const json = name => JSON.parse(readFileSync(new URL(name, import.meta.url)));
  const [en, tr] = ['en', 'tr'].map(language => json(`_locales/${language}/messages.json`));
  assert.deepEqual(Object.keys(en), Object.keys(tr));
  for (const texts of [en, tr]) assert.ok(texts.about.message.length <= 132 && texts.name.message.length <= 75);
  const source = ['popup.html', 'welcome.html', 'popup.js', 'background.js'].map(name => readFileSync(new URL(name, import.meta.url), 'utf8')).join();
  for (const [, key] of source.matchAll(/(?:data-text="|say\('|getMessage\(')(\w+)/g)) assert.ok(en[key], key);
  const manifest = json('manifest.json');
  assert.deepEqual(manifest.permissions, ['activeTab', 'contextMenus']);
  assert.ok(!manifest.host_permissions && !manifest.content_scripts);
});
