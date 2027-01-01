// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
// What an address is, and how it is handed to Gigaraft.

/** Windows does not open longer ones. */
const LONGEST = 2000;

/** First parts of addresses on huggingface.co that are not the owner of a model. */
const PAGES = new Set(['api', 'blog', 'chat', 'collections', 'datasets', 'docs', 'enterprise', 'join', 'learn',
  'login', 'models', 'new', 'organizations', 'papers', 'posts', 'pricing', 'search', 'settings', 'spaces', 'tasks']);

/**
 * `model`: a model on Hugging Face, its sizes can be read.
 * `repository`: its files have to be chosen in Gigaraft.
 * `file`: one file on one of the two sites.
 * `null`: nothing that Gigaraft could open.
 */
export function look(address) {
  let url;
  try { url = new URL(address); } catch { return null; }
  if (url.protocol !== 'https:') return null;
  const site = url.hostname.replace(/^www\./, '');
  let parts;
  try { parts = url.pathname.split('/').filter(Boolean).map(decodeURIComponent); } catch { return null; }

  if (site === 'modelscope.cn') {
    if (parts[0] !== 'models' || parts.length < 3) return null;
    const name = `${parts[1]}/${parts[2]}`;
    return { kind: 'repository', name, link: `https://modelscope.cn/models/${path(parts.slice(1, 3))}` };
  }
  if (site !== 'huggingface.co' && site !== 'hf.co') return null;

  const isData = parts[0] === 'datasets';
  const [owner, title, view, revision, ...inside] = isData ? parts.slice(1) : parts;
  if (!owner || !title || (!isData && PAGES.has(owner))) return null;
  const name = `${owner}/${title}`;
  const root = `https://huggingface.co/${isData ? 'datasets/' : ''}${path([owner, title])}`;
  if ((view === 'blob' || view === 'resolve') && inside.length) {
    return { kind: 'file', name: inside.at(-1), link: `${root}/resolve/${path([revision, ...inside])}` };
  }
  const isVersion = view === 'tree' && revision && revision !== 'main';
  const link = isVersion ? `${root}/tree/${path([revision])}` : root;
  if (isData) return { kind: 'repository', name, link };
  const version = isVersion ? revision : 'main';
  return { kind: 'model', name, link, list: `https://huggingface.co/api/models/${path([owner, title])}/revision/${path([version])}?blobs=true` };
}

const path = parts => parts.map(encodeURIComponent).join('/');

/** The address that opens Gigaraft, or null if it would be too long. */
export function handOver(link, file) {
  const address = `gigaraft://open?link=${encodeURIComponent(link)}${file ? `&file=${encodeURIComponent(file)}` : ''}`;
  return address.length <= LONGEST ? address : null;
}
