// Collects the licenses of everything that is shipped with Gigaraft in app/Assets/THIRD-PARTY.txt.
// Usage, after a build: node licenses.mjs
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const root = import.meta.dirname;
const env = { ...process.env, CARGO_HOME: join(root, '.cargo-home') };
const cargo = (...args) =>
  execFileSync('cargo', args, { cwd: root, env, encoding: 'utf8', maxBuffer: 1 << 28 });
const TARGET = 'x86_64-pc-windows-msvc';
const clean = text => text.replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n').trim();

/** The license files of a package, also those in its folders. */
const find = folder => readdirSync(folder, { withFileTypes: true, recursive: true })
  .filter(f => f.isFile() && !/\.(rs|cs|h|dll|json|toml|ya?ml)$/i.test(f.name)
    && /^(licen[sc]e|copying|copyright|notice|unlicense|third-?party)/i.test(f.name))
  .map(f => join(f.parentPath, f.name)).sort();

const shipped = new Set(
  cargo('tree', '-p', 'dm-service', '-e', 'normal', '--target', TARGET, '--prefix', 'none', '--locked')
    .split('\n').map(line => line.split(' ').slice(0, 2).join(' ').replace(' v', ' ')));
const { packages } = JSON.parse(
  cargo('metadata', '--format-version', '1', '--locked', '--filter-platform', TARGET));

// Many packages share the same text, so each text is printed once, with the packages it belongs to.
const texts = new Map();
const add = (name, text) => texts.set(text, [...(texts.get(text) ?? []), name]);
const lines = [];
const without = [];
for (const p of packages.sort((a, b) => (a.name < b.name ? -1 : 1))) {
  const name = `${p.name} ${p.version}`;
  if (!p.source || !shipped.has(name)) continue;
  lines.push(`${name}: ${p.license ?? 'see its text'}${p.repository ? `, ${p.repository}` : ''}`);
  const folder = join(p.manifest_path, '..');
  const files = find(folder);
  if (p.license_file) files.push(join(folder, p.license_file));
  if (!files.length) without.push(name);
  for (const f of new Set(files)) add(name, clean(readFileSync(f, 'utf8')));
}

const nuget = join(root, '.nuget');
const assets = JSON.parse(readFileSync(join(root, 'app/obj/project.assets.json'), 'utf8'));
const used = Object.keys(assets.libraries).map(n => n.toLowerCase());
for (const id of readdirSync(nuget).filter(n => /\.runtime\.win-x64$/.test(n)))
  for (const version of readdirSync(join(nuget, id))) used.push(`${id}/${version}`);
for (const name of used.sort()) {
  const folder = join(nuget, name);
  if (/buildtools|aspnetcore|windowsdesktop|sdk\.net\.ref/.test(name)) continue;
  if (!existsSync(folder)) throw new Error(`${name} is missing, build the app first`);
  lines.push(`${name.replace('/', ' ')}: Microsoft, see its text`);
  const files = find(folder);
  if (!files.length) without.push(name);
  for (const f of files) add(name.replace('/', ' '), clean(readFileSync(f, 'utf8')));
}

const bar = '='.repeat(80);
writeFileSync(join(root, 'app/Assets/THIRD-PARTY.txt'), [
  'Gigaraft contains the following packages.', '', ...lines, '',
  ...[...texts].flatMap(([text, names]) => [bar, ...names, bar, '', text, '']),
].join('\n'));
console.log(`${lines.length} packages, ${texts.size} texts`);
if (without.length) {
  console.error(`no license file: ${without.join(', ')}`);
  process.exit(1);
}
