// What every test starts from: the demo engine in a page that must not log a single problem.
import { test as base, expect, type Page } from '@playwright/test';
import type { Action, ApiError, Method, Req, Res, View } from '../src/lib/ipc/client';
import type { Stage } from '../src/lib/ipc/demo/transport';

declare global {
  interface Window { demo: Stage }
}

export const test = base.extend<{ mail: Page }>({
  /**
   * An error or a warning on the console and an uncaught exception fail every test.
   * `SLOW=1`: every page has an engine that answers late, and tells what has changed before that.
   */
  page: async ({ page }, use) => {
    const problems: string[] = [];
    page.on('console', (m) => { if (m.type() === 'error' || m.type() === 'warning') problems.push(m.text()); });
    page.on('pageerror', (e) => problems.push(e.stack ?? e.message));
    if (process.env.SLOW) await page.addInitScript(() => void Object.assign(window, { __SLOW__: true }));
    await use(page);
    expect(problems).toEqual([]);
  },
  /** The inbox, with nothing happening by itself. */
  mail: async ({ page }, use) => {
    await page.goto('./?still');
    // The first page of a run waits until the development server has compiled everything. That says nothing about the program.
    await expect(page.getByRole('row').first()).toBeVisible({ timeout: 30_000 });
    await use(page);
  },
});
export { expect };

/** Go to another state of the demo, e.g. `?still&store=locked` or `?still#/drafts`. */
export async function open(page: Page, address: string): Promise<void> {
  await page.goto('about:blank');
  await page.goto(`./${address}`);
  await page.waitForFunction(() => 'demo' in window);
}
/** What another window asks the engine for. */
export const rpc = <M extends Method>(page: Page, method: M, params: Req<M>): Promise<Res<M>> => page.evaluate(([m, p]) => window.demo.ask(m, p as never), [method, params] as const) as Promise<Res<M>>;
/** What another device does to a conversation. */
export async function remotely(page: Page, subject: string, action: Action): Promise<void> {
  const view: View = action.type === 'delete_forever' ? { type: 'role', role: 'trash', account_id: null, category: null } : { type: 'all', account_id: null };
  const { items } = await rpc(page, 'threads.list', { view, offset: 0, limit: 500 });
  await rpc(page, 'actions.apply', { action, target: { type: 'threads', ids: items.filter((r) => r.subject === subject).map((r) => r.id), view } });
}
/** The next call of this method fails. */
export const fail = (page: Page, method: Method, error: ApiError = { kind: 'network', message: 'There is no connection.' }) => page.evaluate(([m, e]) => window.demo.fail(m, e), [method, error] as const);
export const row = (page: Page, text: string) => page.getByRole('row').filter({ hasText: text }).first();
