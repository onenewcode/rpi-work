'use strict';

// Apple macOS App Icon Grid places an 824x824 continuous squircle centered inside a 1024x1024 canvas.
const macosArtworkScale = 824 / 1024;
const macosCornerRadius = 214;
const macosSizes = [128, 256, 512, 1024];
const desktopBackground = '#ffffff';
const androidBackground = '#f4f1e9';

// Continuous rounded rectangle path matching SwiftUI RoundedRectangle(cornerRadius: 214, style: .continuous)
// on CGRect(x: 100, y: 100, width: 824, height: 824) in a 1024x1024 macOS icon canvas.
const macosSquirclePath = [
  'M924.000 512.000 L924.000 596.866',
  'C924.000 691.063 924.000 738.161 907.969 788.860',
  'C887.821 844.216 844.216 887.821 788.860 907.969',
  'C738.161 924.000 691.063 924.000 596.866 924.000',
  'L427.134 924.000',
  'C332.937 924.000 285.839 924.000 235.140 907.969',
  'C179.784 887.821 136.179 844.216 116.031 788.860',
  'C100.000 738.161 100.000 691.063 100.000 596.866',
  'L100.000 427.134',
  'C100.000 332.937 100.000 285.839 116.031 235.140',
  'C136.179 179.784 179.784 136.179 235.140 116.031',
  'C285.839 100.000 332.937 100.000 427.134 100.000',
  'L596.866 100.000',
  'C691.063 100.000 738.161 100.000 788.860 116.031',
  'C844.216 136.179 887.821 179.784 907.969 235.140',
  'C924.000 285.839 924.000 332.937 924.000 427.134 Z',
].join(' ');

function buildCanonicalSvg(markBuffer, background = desktopBackground) {
  return Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" role="img" aria-label="rpi">
  <rect width="32" height="32" rx="6" fill="${background}" />
  <image x="3" y="3" width="26" height="26" href="data:image/png;base64,${markBuffer.toString('base64')}" />
</svg>
`);
}

function buildMacosSvg(markBuffer) {
  // Keep the gear mark at the same 26/32 ratio inside the 824x824 squircle card.
  const inset = 100 + 824 * (3 / 32);
  const markSize = 824 * (26 / 32);
  return Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" role="img" aria-label="rpi">
  <path d="${macosSquirclePath}" fill="${desktopBackground}" />
  <image x="${inset}" y="${inset}" width="${markSize}" height="${markSize}" href="data:image/png;base64,${markBuffer.toString('base64')}" />
</svg>
`);
}

module.exports = {
  macosArtworkScale,
  macosCornerRadius,
  macosSizes,
  androidBackground,
  buildCanonicalSvg,
  buildMacosSvg,
};
