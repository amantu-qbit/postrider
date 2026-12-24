// Draws every icon of the program from the mark in ui/src/lib/components/Mark.svelte.
//
//   node apps/desktop/icons/make.mjs
//
// Rendering and the .ico and .icns containers are the work of the Tauri CLI, which npx downloads if
// it is not there. The results are checked in, because a build must not need the network.
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const source = readFileSync(join(here, '../../../ui/src/lib/components/Mark.svelte'), 'utf8');
const work = mkdtempSync(join(tmpdir(), 'postrider-icons-'));

/** What the mark consists of, in its own 32 by 32 coordinates. */
const shapes = [...source.matchAll(/<(?:path|circle)\b[^>]*\/>/g)].map((m) => m[0]).filter((s) => !s.includes('opacity="0"'));
if (shapes.length < 4) throw new Error('Mark.svelte has changed: too few shapes found');

const mark = (line, fill) => shapes.join('').replaceAll('var(--accent)', line).replaceAll('var(--star-fill)', fill);

// The mark fills the box from 2 to 29.1 and from 5.5 to 26.3.
const centred = (content, size, scale) =>
  `<g fill="none" transform="translate(${size / 2 - 15.55 * scale} ${size / 2 - 15.9 * scale}) scale(${scale})">${content}</g>`;

const svg = (size, content) =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 ${size} ${size}">${content}</svg>`;

const defs = `<defs>
  <linearGradient id="tile" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3f6fe8"/><stop offset="1" stop-color="#2347b4"/></linearGradient>
  <mask id="cut"><rect width="1024" height="1024" fill="#fff"/><circle cx="800" cy="224" r="268" fill="#000"/></mask>
</defs>`;
const tile = (scale) =>
  `<rect width="1024" height="1024" rx="230" fill="url(#tile)"/>${centred(mark('#ffffff', '#f0b429'), 1024, scale)}`;
// Unread mail is a dot in the corner that the mark leaves free, cut out of the icon so that it stays a
// dot on every background.
const dotted = (content, colour) => `<g mask="url(#cut)">${content}</g><circle cx="800" cy="224" r="200" fill="${colour}"/>`;

const files = {
  app: svg(1024, defs + tile(26)),
  // Apple's icons keep a margin around the tile.
  macos: svg(1024, `${defs}<g transform="translate(100 100) scale(.8047)">${tile(26)}</g>`),
  tray: svg(1024, defs + tile(30)),
  'tray-unread': svg(1024, defs + dotted(tile(30), '#f0b429')),
  // The menu bar of macOS colours icons itself and only looks at what is opaque.
  'tray-template': svg(1024, centred(mark('#000', '#000'), 1024, 34)),
  'tray-template-unread': svg(1024, defs + dotted(centred(mark('#000', '#000'), 1024, 34), '#000')),
};

function render(name, ...options) {
  const input = join(work, `${name}.svg`);
  const output = join(work, name);
  mkdirSync(output, { recursive: true });
  writeFileSync(input, files[name]);
  const tauri = process.env.TAURI_CLI ? [process.env.TAURI_CLI] : ['npx', '--yes', '@tauri-apps/cli@2'];
  execFileSync(tauri[0], [...tauri.slice(1), 'icon', input, '--output', output, ...options], { cwd: work, stdio: ['ignore', 'ignore', 'inherit'] });
  return (file) => join(output, file);
}
const sizes = (...list) => list.flatMap((s) => ['--png', String(s)]);

writeFileSync(join(here, 'icon.svg'), files.app);
const app = render('app');
copyFileSync(app('icon.ico'), join(here, 'icon.ico'));
copyFileSync(render('macos')('icon.icns'), join(here, 'icon.icns'));
const png = render('app', ...sizes(16, 24, 32, 48, 64, 128, 256, 512));
for (const s of [16, 24, 32, 48, 64, 128, 256, 512]) copyFileSync(png(`${s}x${s}.png`), join(here, `${s}x${s}.png`));

// The three sizes of the usual panels, and twice the size for screens with many pixels.
mkdirSync(join(here, 'tray'), { recursive: true });
for (const name of ['tray', 'tray-unread']) {
  const made = render(name, ...sizes(22, 32, 48, 64));
  for (const s of [22, 32, 48, 64]) copyFileSync(made(`${s}x${s}.png`), join(here, 'tray', `${name.replace('tray', 'colour')}-${s}.png`));
}
for (const name of ['tray-template', 'tray-template-unread']) {
  copyFileSync(render(name, ...sizes(44))('44x44.png'), join(here, 'tray', `${name.replace('tray-', '')}-44.png`));
}
rmSync(work, { recursive: true });
