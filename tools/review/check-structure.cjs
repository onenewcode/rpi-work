// Check repository boundaries and relocated references without invoking providers.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const assert = require('node:assert/strict');
const root = path.resolve(__dirname, '../..');
const files = directory => fs.readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
  if (['node_modules', 'target', 'local'].includes(entry.name)) return [];
  const file = path.join(directory, entry.name);
  return entry.isDirectory() ? files(file) : [file];
});
let imports = 0, links = 0, includes = 0, workflowScripts = 0;
for (const file of files(path.join(root, '.github/workflows')).filter(file => /\.ya?ml$/.test(file))) {
  for (const match of fs.readFileSync(file, 'utf8').matchAll(/\.\/((?:scripts|tools|apps)\/[\w./-]+\.(?:ps1|sh))\b/g)) {
    const target = path.resolve(root, match[1]);
    assert(fs.existsSync(target) && fs.statSync(target).isFile(), `Missing workflow script in ${file}: ${match[1]}`);
    workflowScripts++;
  }
}
for (const file of [...files(path.join(root, 'tools')), ...files(path.join(root, 'tests'))]) {
  if (!/\.(?:cjs|mjs)$/.test(file)) continue;
  const text = fs.readFileSync(file, 'utf8');
  assert(!/(?:path\.resolve|require)\(['"]\.\.\/rpi-package\/packages\/rpi-web\/frontend/.test(text), `Neighboring browser dependency: ${file}`);
  for (const match of text.matchAll(/require\(['"](\.[^'"]+)['"]\)/g)) {
    assert(fs.existsSync(path.resolve(path.dirname(file), match[1])), `Missing local require in ${file}: ${match[1]}`);
    imports++;
  }
}
for (const file of files(path.join(root, 'apps/work-desktop/src')).filter(file => file.endsWith('.rs'))) {
  const text = fs.readFileSync(file, 'utf8');
  for (const match of text.matchAll(/include_(?:str|bytes)!\("([^"]+)"\)/g)) {
    const target = path.resolve(path.dirname(file), match[1]);
    assert(fs.existsSync(target), `Missing embedded resource: ${target}`);
    assert(!target.startsWith(path.join(root, 'design') + path.sep), `Production depends on design: ${file}`);
    includes++;
  }
}
for (const file of [path.join(root, 'README.md'), ...files(path.join(root, 'docs')).filter(file => file.endsWith('.md'))]) {
  const text = fs.readFileSync(file, 'utf8');
  for (const match of text.matchAll(/\]\(([^)]+)\)/g)) {
    const value = match[1];
    if (value.includes('://') || /^[#<]|^codex:/.test(value)) continue;
    const target = value.split('#')[0];
    if (!target) continue;
    const resolved = path.resolve(path.dirname(file), target);
    // Generated evidence is intentionally gitignored and is created only by
    // the local validation that produced the design note. Documentation keeps
    // these paths for reproducibility, but a clean CI checkout must not require
    // screenshots or reports that are explicitly excluded from the repository.
    const generatedRoots = [path.join(root, 'artifacts'), path.join(root, 'target')];
    if (generatedRoots.some(directory => resolved === directory || resolved.startsWith(`${directory}${path.sep}`))) continue;
    assert(fs.existsSync(resolved), `Missing documentation link in ${file}: ${target}`);
    links++;
  }
}
const baseline = JSON.parse(fs.readFileSync(path.join(root, 'tests/fixtures/baselines/prototype-review-baseline.json'), 'utf8').replace(/^\uFEFF/, ''));
for (const [file, digest] of Object.entries(baseline.hashes)) {
  const bytes = fs.readFileSync(path.join(root, file));
  const candidates = [bytes];
  if (/\.(?:css|js|html)$/.test(file)) {
    // Git checkouts may use LF or CRLF. Preserve every other byte; the frozen
    // design content must still match the original baseline on either OS.
    const lf = bytes.toString('latin1').replace(/\r\n/g, '\n');
    candidates.push(Buffer.from(lf, 'latin1'), Buffer.from(lf.replace(/\n/g, '\r\n'), 'latin1'));
  }
  assert(candidates.some(candidate => crypto.createHash('sha256').update(candidate).digest('hex').toUpperCase() === digest.toUpperCase()), `Frozen design changed: ${file}`);
}
console.log(`PASS structure: ${workflowScripts} workflow script references, ${imports} local JS imports, ${includes} embedded resources, ${links} documentation links, ${Object.keys(baseline.hashes).length} unchanged design files`);
