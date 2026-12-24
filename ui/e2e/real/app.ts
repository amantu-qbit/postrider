// What the tests in this folder start from: the real engine with a folder of its own behind `apps/bridge`, and
// the built interface in a browser. A console error or an uncaught exception fails the test.
import { test as base, expect, type Locator, type Page } from '@playwright/test';
import { spawn, type ChildProcess } from 'node:child_process';
import { closeSync, mkdtempSync, openSync, rmSync, writeSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Account, Methods, Settings } from '../../src/lib/ipc/api.gen';
import { ca, type User } from './servers';
import { Wire } from './wire';

const root = fileURLToPath(new URL('../../..', import.meta.url));
const program = process.env.PR_BRIDGE ?? join(process.env.CARGO_TARGET_DIR ?? join(root, 'target'), 'debug/pr-bridge');
type Method = keyof Methods;
type Keychain = 'file' | 'missing' | 'broken';

export class App {
  #process: ChildProcess | null = null;
  #address = '';
  /** What the browser may write down in this story, because it is what the story is about. */
  expected: RegExp | null = null;
  constructor(readonly page: Page, readonly data: string) {}

  /** Starts the engine, and opens the interface. `within`: a program that is given this one to start. */
  async start({ keychain = 'file', within = [] }: { keychain?: Keychain; within?: string[] } = {}): Promise<void> {
    const [first, ...rest] = [...within, program, '--ui', join(root, 'ui/dist'), '--data', this.data, '--ca', ca, '--keychain', keychain];
    const child = spawn(first!, rest, { stdio: ['ignore', 'pipe', 'inherit'] });
    this.#process = child;
    this.#address = await new Promise((resolve, reject) => {
      child.once('error', (e) => reject(new Error(`${program} does not start (${e.message}). Build it with "cargo build -p pr-bridge".`)));
      child.once('exit', (code) => reject(new Error(`pr-bridge ended with ${code}`)));
      child.stdout.once('data', (line: Buffer) => resolve(line.toString().trim()));
    });
    await this.page.goto(this.#address);
  }
  /** As when the program is ended: what is on its way gets a moment. With `SIGKILL`, as when the power goes. */
  async end(signal: 'SIGTERM' | 'SIGKILL' = 'SIGTERM'): Promise<void> {
    const child = this.#process;
    this.#process = null;
    if (!child || child.exitCode !== null) return;
    await this.page.goto('about:blank');
    const gone = new Promise((done) => child.once('exit', done));
    child.kill(signal);
    await gone;
  }
  /** Starts it with a disk of its own, which is lost when it ends. Only the administrator can do that. */
  async startOnADiskOf(megabytes: number): Promise<void> {
    await this.start({ within: ['unshare', '--mount', 'sh', '-c', `mount -t tmpfs -o size=${megabytes}m none "$0" && exec "$@"`, this.data] });
  }
  /** Fills that disk, or gives the room back. */
  fillDisk(full: boolean): void {
    // Other processes see that disk only like this.
    const file = `/proc/${this.#process!.pid}/root${this.data}/of-somebody-else`;
    if (!full) return rmSync(file);
    const disk = openSync(file, 'w');
    try {
      // The last pages one by one.
      for (const size of [1 << 20, 1 << 12]) {
        try {
          for (;;) writeSync(disk, Buffer.alloc(size));
        } catch (e) {
          if ((e as NodeJS.ErrnoException).code !== 'ENOSPC') throw e;
        }
      }
    } finally {
      closeSync(disk);
    }
  }
  /** A second program with the same data. To be ended before the first one is started again. */
  async another(page: Page): Promise<App> {
    const other = new App(page, this.data);
    await other.start();
    return other;
  }
  /** What happens to the computer: it wakes up, or its keychain changes. */
  async happens(what: 'wake' | 'keychain', body: Keychain | null = null): Promise<void> {
    const status = await this.page.evaluate(async ([what, body]) => (await fetch(`/test/${what}`, { method: 'POST', body: JSON.stringify(body) })).status, [what, body] as const);
    expect(status).toBeLessThan(300);
  }
  /** Asks the engine directly, past the interface. */
  async call<M extends Method>(method: M, params: Methods[M]['req']): Promise<Methods[M]['res']> {
    const [good, answer] = await this.page.evaluate(async ([method, body]) => {
      const r = await fetch(`/rpc/${method}`, { method: 'POST', body });
      return [r.ok, await r.json() as unknown] as const;
    }, [method, JSON.stringify(params)] as const);
    if (!good) throw new Error(`${method}: ${JSON.stringify(answer)}`);
    return answer as Methods[M]['res'];
  }
  /** What the program has opened outside since the last call: addresses in the browser, and files. */
  async opened(): Promise<{ url?: string; file?: string }[]> {
    return this.page.evaluate(async () => await (await fetch('/test/opened', { method: 'POST' })).json() as { url?: string; file?: string }[]);
  }
  /** Adds an account without clicking, and shows its inbox. `other`: what is not as usual about it. */
  async add(user: User, change: Partial<Settings> = {}, other: Partial<Methods['accounts.add']['req']> = {}): Promise<Account> {
    const account = await this.call('accounts.add', {
      email: user.name, name: '', display_name: user.name.split('@')[0]!, color: null, config: user.config, password: user.password, smtp_password: null, oauth_flow: null, ...other,
    });
    await this.call('settings.set', { ...(await this.call('app.bootstrap', {})).settings, onboarding_done: true, ...change });
    await this.page.goto('about:blank');
    await this.page.goto(new URL('/#/inbox', this.#address).href);
    await expect(this.page.getByRole('button', { name: 'Compose' })).toBeVisible();
    return account;
  }
  /** Has the servers asked at once. Only where they cannot tell by themselves; the others are to be waited for. */
  async askNow(): Promise<void> {
    // While a server cannot be reached the same button is called "Retry".
    await this.page.getByRole('button', { name: /^(Sync now|Retry)$/ }).click();
  }
  row(text: string): Locator {
    return this.page.getByRole('row').filter({ hasText: text }).first();
  }
}

export const test = base.extend<{ app: App }>({
  app: async ({ page }, use) => {
    const problems: string[] = [];
    const app = new App(page, mkdtempSync(join(tmpdir(), 'postrider-')));
    page.on('console', (m) => {
      // What the engine refuses arrives as a status of its own, and the browser writes that down by itself.
      const refused = m.location().url.includes('/rpc/') && m.text().startsWith('Failed to load resource');
      if ((m.type() === 'error' || m.type() === 'warning') && !refused && !app.expected?.test(m.text())) problems.push(m.text());
    });
    page.on('pageerror', (e) => problems.push(e.stack ?? e.message));
    try {
      await app.start();
      await use(app);
    } finally {
      await app.end();
      await Wire.closeAll();
      rmSync(app.data, { recursive: true, force: true });
    }
    expect(problems).toEqual([]);
  },
});
export { expect };
