// The licence texts of everything by others that is part of the product, for the page "About":
//   import load from 'virtual:notices';
// A Vite plugin puts them together with every build from the packages and crates that are really there,
// so they cannot be forgotten and are never out of date.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Plugin } from 'vite';
import type { Notices } from '../src/views/settings/about/notices';

const ui = fileURLToPath(new URL('..', import.meta.url));
const workspace = join(ui, '..');

/** Packages with code in the interface. A build fails if one of them is missing here. */
const PACKAGES = ['@tauri-apps/api', 'dompurify', 'esm-env', 'lucide-static', 'squire-rte', 'svelte'];

const FILES = /^(?:licen[cs]e|copying|copyright|notice|unlicense)/i;
const MIT = /permission is hereby granted, free of charge/i;
const flat = (text: string) => text.replace(/\s+/g, ' ').trim();

interface File { name: string; text: string }
interface Found { name: string; version: string; licence: string; source: string; authors: string; files: File[] }

function texts(folder: string): File[] {
  const files = readdirSync(folder, { withFileTypes: true }).filter((f) => f.isFile() && FILES.test(f.name));
  return files.map((f) => ({ name: f.name, text: readFileSync(join(folder, f.name), 'utf8').replace(/\r/g, '') }));
}
/** Where there is a choice, one licence is enough, and MIT is the shortest. Notices belong to all of them. */
function chosen(licence: string, all: File[]): File[] {
  const mit = /\bMIT\b/.test(licence) && !/\bAND\b/.test(licence) ? all.find((f) => MIT.test(flat(f.text)) && f.text.length < 2500) : undefined;
  return mit ? [mit, ...all.filter((f) => /^(?:copyright|notice)|third.party/i.test(f.name))] : all;
}

function npm(name: string): Found {
  const folder = join(ui, 'node_modules', name);
  const { version, license } = JSON.parse(readFileSync(join(folder, 'package.json'), 'utf8')) as { version: string; license: string };
  return { name, version, licence: license.replace(/^\(([^()]*)\)$/, '$1'), source: `https://www.npmjs.com/package/${name}/v/${version}`, authors: '', files: chosen(license, texts(folder)) };
}

interface Crate { id: string; name: string; version: string; license: string | null; source: string | null; authors: string[]; manifest_path: string }
interface Metadata { packages: Crate[]; workspace_members: string[]; resolve: { nodes: { id: string; deps: { pkg: string; dep_kinds: { kind: string | null }[] }[] }[] } }

/** Everything that is linked into the program, for the system it is built for. */
function crates(): Found[] {
  const run = (command: string, ...args: string[]) => execFileSync(command, args, { cwd: workspace, encoding: 'utf8', maxBuffer: 1 << 28, stdio: ['ignore', 'pipe', 'pipe'] });
  const target = process.env.TAURI_ENV_TARGET_TRIPLE || /^host: (.+)$/m.exec(run('rustc', '-vV'))![1]!;
  const { packages, resolve, workspace_members } = JSON.parse(run('cargo', 'metadata', '--format-version', '1', '--locked', '--filter-platform', target)) as Metadata;
  const byId = new Map(packages.map((p) => [p.id, p]));
  const nodes = new Map(resolve.nodes.map((n) => [n.id, n]));
  // Helpers for development are members too, so it starts from the application if there is one.
  const application = packages.find((p) => p.manifest_path.replaceAll('\\', '/').endsWith('/apps/desktop/Cargo.toml'));
  const used = new Set<string>();
  for (const todo = application ? [application.id] : [...workspace_members]; todo.length; ) {
    const id = todo.pop()!;
    if (used.has(id)) continue;
    used.add(id);
    for (const d of nodes.get(id)!.deps) {
      // What only helps to build is not part of the result, except C code, which comes in crates called …-src.
      if (d.dep_kinds.some((k) => k.kind === null || (k.kind === 'build' && byId.get(d.pkg)!.name.endsWith('-src')))) todo.push(d.pkg);
    }
  }
  return [...used].map((id) => byId.get(id)!).filter((p) => p.source !== null).map((p) => {
    const folder = dirname(p.manifest_path);
    const licence = (p.license ?? '').replaceAll('/', ' OR ').replace(/\s+/g, ' ');
    const own = texts(folder);
    const inside = p.name.endsWith('-src') ? readdirSync(folder, { withFileTypes: true }).filter((f) => f.isDirectory()).flatMap((f) => texts(join(folder, f.name))) : [];
    return { name: p.name, version: p.version, licence, source: `https://crates.io/crates/${p.name}/${p.version}`, authors: p.authors.map((a) => a.replace(/\s*<.*/, '')).join(', '), files: [...chosen(licence, own), ...inside] };
  });
}

function collect(parts: Found[]): Omit<Notices, 'complete'> {
  // The same texts come again and again, often with other line breaks.
  const all: string[] = [];
  const known = new Map<string, number>();
  const intern = (text: string): number[] => {
    const key = flat(text);
    if (key === '') return [];
    if (!known.has(key)) known.set(key, all.push(text.replace(/^(?:[ \t]*\n)+/, '').trimEnd()) - 1);
    return [known.get(key)!];
  };
  const packages = parts.map(({ files, authors, ...p }) => ({
    ...p,
    // Who it is by is in the texts, if there are any.
    ...(files.length === 0 && authors ? { authors } : {}),
    texts: files.flatMap(({ text }) => {
      // Of an MIT licence only the lines above it differ.
      const at = text.length < 2500 ? text.search(/permission\s+is\s+hereby\s+granted,\s+free\s+of\s+charge/i) : -1;
      return at < 0 ? intern(text) : [...intern(text.slice(0, at)), ...intern(text.slice(at))];
    }),
  }));
  packages.sort((a, b) => a.name.localeCompare(b.name, 'en') || a.version.localeCompare(b.version, 'en', { numeric: true }));
  return { packages, texts: all };
}

/** `engine`: whether the program contains the engine, or only a simulation of it. */
export function notices({ engine }: { engine: boolean }): Plugin {
  const name = 'virtual:notices';
  let building = false;
  return {
    name: 'notices',
    configResolved(config) { building = config.command === 'build'; },
    resolveId: (id) => (id === name ? `\0${name}` : undefined),
    load(id) {
      if (id !== `\0${name}`) return undefined;
      let rust: Found[] = [];
      let complete = true;
      if (engine) {
        try {
          rust = crates();
        } catch (e) {
          const { stderr, message } = e as Error & { stderr?: string };
          const why = `The licences of the crates could not be collected with cargo: ${(stderr || message).trim()}`;
          if (building) this.error(why);
          this.warn(why);
          complete = false;
        }
      }
      const all = JSON.stringify({ complete, ...collect([...PACKAGES.map(npm), ...rust]) } satisfies Notices);
      // The demo is a single file.
      if (!engine) return `export default async () => (${all});`;
      const folder = join(ui, 'node_modules/.cache/postrider');
      mkdirSync(folder, { recursive: true });
      const file = join(folder, 'notices.json').replaceAll('\\', '/');
      writeFileSync(file, all);
      return `import address from ${JSON.stringify(`${file}?url`)};\nexport default () => fetch(address).then((r) => r.json());`;
    },
    generateBundle() {
      const there = new Set([...this.getModuleIds()].flatMap((id) => /.*node_modules\/((?:@[^/]+\/)?[^./][^/]*)\/[^?]*\.(?:js|mjs|ts|svelte)/.exec(id.replaceAll('\\', '/'))?.[1] ?? []));
      const missing = [...there].filter((p) => !PACKAGES.includes(p));
      if (missing.length) this.error(`The interface contains code from ${missing.join(', ')}. Add it to PACKAGES in scripts/notices.ts, so that its licence is shown.`);
    },
  };
}
