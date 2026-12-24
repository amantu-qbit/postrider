// Mail as files that other programs can read.
import { rpc, RpcError, shell, type Account, type Mailbox, type Waits } from '$lib/ipc/client';
import { plural } from '$lib/util/format';
import { app } from './app.svelte';
import { nameOf } from './nav';
import { attempt, toasts } from './ui.svelte';

/** What is being written. `total` is 0 until somebody has counted. */
export interface Running { account_id: number; what: string; done: number; total: number; waits: Waits | null; stopping: boolean }

class Export {
  /** Years of mail take a while, and the engine does one at a time. The work goes on when the page is left. */
  running = $state.raw<Running | null>(null);
  #choosing = false;

  /** Asks for a folder and writes one file for each mailbox into it. Without a mailbox, all of the account. */
  async start(account: Account, box: Mailbox | null): Promise<void> {
    if (this.#choosing || this.running) return;
    const what = box ? nameOf(box) : `all mail of ${account.name}`;
    let toast = 0;
    let quiet = () => {};
    try {
      this.#choosing = true;
      const path = await shell().pickFolder(`Export ${what} to`).finally(() => (this.#choosing = false));
      if (!path) return;
      this.running = { account_id: account.id, what, done: 0, total: 0, waits: null, stopping: false };
      quiet = app.on((e) => { if (e.type === 'export_progress' && this.running) this.running = { ...this.running, done: e.done, total: e.total, waits: e.waits }; });
      toast = toasts.show(`Exporting ${what}`, { seconds: 0, progress: () => this.running, action: { label: 'Cancel', run: () => this.stop() } });
      const { paths } = await rpc('mailboxes.export', { account_id: account.id, mailbox_id: box?.id ?? null, path });
      const file = paths.length === 1 ? paths[0]!.split(/[\\/]/).at(-1)! : plural(paths.length, 'file');
      toasts.show(paths.length === 0 ? 'There was no mail to export' : `Exported ${what} to ${file}`, { seconds: 10 });
    } catch (x) {
      const e = RpcError.from(x);
      if (e.kind === 'cancelled') toasts.show('Export stopped. Files that were complete have been kept.');
      // By then its beginning may be long ago.
      else toasts.error({ ...e, message: `Could not export ${what}. ${e.message}` });
    } finally {
      this.running = null;
      quiet();
      toasts.dismiss(toast);
    }
  }
  stop(): void {
    if (!this.running || this.running.stopping) return;
    this.running = { ...this.running, stopping: true };
    attempt(rpc('mailboxes.cancel_export'));
  }
}
export const exporting = new Export();
