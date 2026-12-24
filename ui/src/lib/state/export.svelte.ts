// Mail as files that other programs can read.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, RpcError, shell, type Account, type Mailbox, type Waits } from '$lib/ipc/client';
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
    const what = box ? nameOf(box) : t('transfer.allMailOfAccount', { account: account.name });
    let toast = 0;
    let quiet = () => {};
    try {
      this.#choosing = true;
      const path = await shell().pickFolder(t('transfer.exportWhatTo', { what })).finally(() => (this.#choosing = false));
      if (!path) return;
      this.running = { account_id: account.id, what, done: 0, total: 0, waits: null, stopping: false };
      quiet = app.on((e) => { if (e.type === 'export_progress' && this.running) this.running = { ...this.running, done: e.done, total: e.total, waits: e.waits }; });
      toast = toasts.show(t('transfer.exportingWhat', { what }), { seconds: 0, progress: () => this.running, action: { label: t('common.cancel'), run: () => this.stop() } });
      const { paths } = await rpc('mailboxes.export', { account_id: account.id, mailbox_id: box?.id ?? null, path });
      const file = paths[0]?.split(/[\\/]/).at(-1);
      toasts.show(paths.length === 0 ? t('transfer.thereWasNoMailToExport') : t('transfer.exportedWhatToCountFiles', { count: paths.length, what, file }), { seconds: 10 });
    } catch (x) {
      const e = RpcError.from(x);
      if (e.kind === 'cancelled') toasts.show(t('transfer.exportStoppedFilesThatWereComplete'));
      // By then its beginning may be long ago.
      else toasts.error({ ...e, message: t('transfer.couldNotExportWhatWhy', { what, why: engine(e.message) }) });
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
