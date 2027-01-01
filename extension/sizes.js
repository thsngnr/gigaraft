// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
// Turns the file list of a repository into the sizes a person can choose from. The same rules as in
// crates/huggingface/src/choices.rs, which decides in the end.

const PRECISION = /(?:^|[-_.])((?:UD-|AD-)?(?:BF16|FP16|F16|FP32|F32|MXFP4|NVFP4|INT8|INT4|(?:IQ|PTQ|PQ|TQ|Q)[1-9](?:_(?:K|S|M|L|XL|XS|XXS|NL|P|\d)(?=$|[-_.]))*))(?=$|[-_.])/gi;
const USUAL = new Set(['Q4_K_M', 'UD-Q4_K_M', 'AD-Q4_K_M']);

/** Files that are useless alone: eyes, adapters, helpers for more speed, data of the maker. */
function isHelper(folder, stem) {
  const name = stem.toLowerCase();
  const words = name.split(/[-_.]/);
  return name.includes('imatrix') || name.includes('mmproj') || words.includes('lora') || words.includes('draft')
    || /^(mtp-|dflash|dspark)/.test(name) || folder.split('/').at(-1).toLowerCase() === 'mtp';
}

/**
 * @param {{path: string, size: number}[]} files
 * @returns {{title: string, file: string, size: number, suggested: boolean}[]} from small to large
 */
export function sizes(files) {
  const found = new Map();
  for (const { path, size } of files) {
    const cut = path.lastIndexOf('/');
    const folder = path.slice(0, Math.max(cut, 0));
    const whole = path.slice(cut + 1).match(/^(.+)\.gguf$/i)?.[1];
    if (!whole || isHelper(folder, whole)) continue;
    const [, stem, number, count] = whole.match(/^(.+)-(\d{5})-of-(\d{5})$/) ?? [null, whole, '1', '1'];
    const key = JSON.stringify([folder, stem, Number(count)]);
    const item = found.get(key) ?? { stem, folder, count: Number(count), parts: new Set(), size: 0, file: path };
    item.parts.add(Number(number));
    item.size += size;
    if (path < item.file) item.file = path;
    found.set(key, item);
  }

  const items = [...found.values()]
    .filter(item => item.parts.size === item.count && Math.min(...item.parts) === 1 && Math.max(...item.parts) === item.count)
    .sort((a, b) => a.size - b.size);
  for (const item of items) {
    const last = [...item.stem.matchAll(PRECISION)].at(-1);
    item.label = last?.[1].toUpperCase();
    item.model = last ? item.stem.slice(0, last.index) + item.stem.slice(last.index + last[0].length) : item.stem;
  }
  const isOneModel = new Set(items.map(item => item.model.toLowerCase())).size <= 1;
  const labels = items.map(item => item.label);
  const usual = items.filter(item => USUAL.has(item.label));
  const suggested = !isOneModel ? null : items.length === 1 ? items[0] : usual.length === 1 ? usual[0] : null;
  return items.map(item => {
    const isClear = isOneModel && item.label && labels.indexOf(item.label) === labels.lastIndexOf(item.label);
    const isAlone = items.filter(other => other.stem === item.stem).length === 1;
    return { title: isClear ? item.label : isAlone ? item.stem : item.file, file: item.file, size: item.size, suggested: item === suggested };
  });
}
