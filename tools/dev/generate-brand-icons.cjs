// Generate packaging icons from the same supplied gear PNG embedded in the UI.
// Usage: node tools/dev/generate-brand-icons.cjs
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { createHash } = require('node:crypto');
const { chromium } = require('../../tests/support/browser.cjs');
const {
  macosArtworkScale,
  macosCornerRadius,
  macosSizes,
  androidBackground,
  buildCanonicalSvg,
  buildMacosSvg,
} = require('./brand-icons.cjs');
const root = path.resolve(__dirname, '../..');
const folder = path.join(root, 'assets/branding');
const macosOnly = process.argv.includes('--macos');

async function renderSvgToPng(browser, svgBuffer, canvasSize, inset = 0, drawSize = canvasSize) {
  const page = await browser.newPage();
  try {
    await page.route('http**://**', route => route.abort());
    const png = await page.evaluate(async ({ svg, canvasSize, inset, drawSize }) => {
      const image = new Image();
      const sized = atob(svg).replace('<svg ', `<svg width="${drawSize}" height="${drawSize}" `);
      image.src = `data:image/svg+xml;base64,${btoa(sized)}`;
      await image.decode();
      const canvas = document.createElement('canvas');
      canvas.width = canvas.height = canvasSize;
      canvas.getContext('2d').drawImage(image, inset, inset, drawSize, drawSize);
      return canvas.toDataURL('image/png').split(',')[1];
    }, { svg: svgBuffer.toString('base64'), canvasSize, inset, drawSize });
    return Buffer.from(png, 'base64');
  } finally {
    await page.close();
  }
}

(async () => {
  const mark = fs.readFileSync(path.join(folder, 'rpi-gear.png'));
  const sourcePath = path.join(folder, 'rpi.svg');
  const source = macosOnly ? fs.readFileSync(sourcePath) : buildCanonicalSvg(mark);
  const macosSource = buildMacosSvg(mark);
  if (!macosOnly) fs.writeFileSync(sourcePath, source);
  const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_PATH });
  const frames = new Map();
  const macosFrames = new Map();
  const androidFiles = new Map();
  try {
    if (!macosOnly) {
      for (const size of [16, 24, 32, 48, 64, 128, 256, 512]) {
        frames.set(size, await renderSvgToPng(browser, source, size));
      }
      const androidSource = buildCanonicalSvg(mark, androidBackground);
      for (const [density, size] of [['mdpi',48],['hdpi',72],['xhdpi',96],['xxhdpi',144],['xxxhdpi',192]]) {
        androidFiles.set(`mipmap-${density}/ic_launcher.png`, await renderSvgToPng(browser, androidSource, size));
      }
      // Android adaptive icons have a 108dp layer. Keep the entire official mark
      // in a centered 64dp box so launcher masks retain the entire gear.
      androidFiles.set('drawable-nodpi/rpi_launcher_foreground.png', await renderSvgToPng(browser, androidSource, 432, 88, 256));
    }
    for (const size of macosSizes) {
      macosFrames.set(size, await renderSvgToPng(browser, macosSource, size));
    }
  } finally { await browser.close(); }
  if (!macosOnly) {
    androidFiles.set('values/rpi_launcher.xml', Buffer.from(`<resources><color name="rpi_launcher_background">${androidBackground}</color></resources>\n`));
    androidFiles.set('mipmap-anydpi-v26/ic_launcher.xml', Buffer.from('<?xml version="1.0" encoding="utf-8"?>\n<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n    <background android:drawable="@color/rpi_launcher_background" />\n    <foreground android:drawable="@drawable/rpi_launcher_foreground" />\n</adaptive-icon>\n'));
    const androidHashes = {};
    for (const [file, bytes] of androidFiles) {
      const target = path.join(folder, 'android', file);
      fs.mkdirSync(path.dirname(target), { recursive: true }); fs.writeFileSync(target, bytes);
      androidHashes[file] = createHash('sha256').update(bytes).digest('hex');
    }
    fs.writeFileSync(path.join(folder, 'android-icons.json'), JSON.stringify({
      source: 'rpi.svg', sourceSha256: createHash('sha256').update(source).digest('hex'),
      background: androidBackground,
      markSource: 'rpi-gear.png', markSourceSha256: createHash('sha256').update(mark).digest('hex'),
      generator: 'tools/dev/generate-brand-icons.cjs', adaptive: { layerPixels: 432, markPixels: 256, insetPixels: 88 },
      hashes: androidHashes,
    }, null, 2) + '\n');
  }
  const existingMeta = macosOnly ? JSON.parse(fs.readFileSync(path.join(folder, 'native-icons.json'), 'utf8')) : null;
  const files = new Map([['rpi-macos-256.png', macosFrames.get(256)]]);
  const sizes = existingMeta ? existingMeta.windowsSizes : [16, 24, 32, 48, 64, 128, 256];
  if (!macosOnly) {
    files.set('rpi-256.png', frames.get(256));
    files.set('rpi-512.png', frames.get(512));
    const header = Buffer.alloc(6 + 16 * sizes.length);
    header.writeUInt16LE(1, 2); header.writeUInt16LE(sizes.length, 4);
    let offset = header.length;
    sizes.forEach((size, index) => {
      const pos = 6 + 16 * index, data = frames.get(size);
      header[pos] = header[pos + 1] = size === 256 ? 0 : size;
      header.writeUInt16LE(1, pos + 4); header.writeUInt16LE(32, pos + 6);
      header.writeUInt32LE(data.length, pos + 8); header.writeUInt32LE(offset, pos + 12);
      offset += data.length;
    });
    files.set('rpi.ico', Buffer.concat([header, ...sizes.map(size => frames.get(size))]));
  }
  const chunks = [[128, 'ic07'], [256, 'ic08'], [512, 'ic09'], [1024, 'ic10']].map(([size, type]) => {
    const data = macosFrames.get(size), header = Buffer.alloc(8);
    header.write(type); header.writeUInt32BE(data.length + 8, 4);
    return Buffer.concat([header, data]);
  });
  const icns = Buffer.alloc(8); icns.write('icns'); icns.writeUInt32BE(8 + chunks.reduce((sum, chunk) => sum + chunk.length, 0), 4);
  files.set('rpi.icns', Buffer.concat([icns, ...chunks]));
  const hashes = existingMeta ? { ...existingMeta.hashes } : {};
  for (const [file, bytes] of files) {
    fs.writeFileSync(path.join(folder, file), bytes);
    hashes[file] = createHash('sha256').update(bytes).digest('hex');
  }
  const orderedHashes = Object.fromEntries(
    ['rpi-256.png', 'rpi-512.png', 'rpi-macos-256.png', 'rpi.ico', 'rpi.icns'].map(name => [name, hashes[name]])
  );
  fs.writeFileSync(path.join(folder, 'native-icons.json'), JSON.stringify({
    source: 'rpi.svg', sourceSha256: createHash('sha256').update(source).digest('hex'),
    markSource: 'rpi-gear.png', markSourceSha256: createHash('sha256').update(mark).digest('hex'),
    generator: 'tools/dev/generate-brand-icons.cjs', windowsSizes: sizes,
    macosArtworkScale, macosCornerRadius, macosSizes, hashes: orderedHashes,
  }, null, 2) + '\n');
  console.log(`PASS generated ${macosOnly ? 'macOS squircle PNG and ICNS' : 'desktop and Android icons'} from the supplied gear logo; zero network requests`);
})().catch(error => { console.error(error); process.exitCode = 1; });
