// Mail from the files of other programs.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, RpcError, shell, type Account, type ImportMailRes, type Mailbox, type Waits } from '$lib/ipc/client';
import { sentences } from '$lib/util/format';
import { app } from './app.svelte';
import { nameOf } from './nav';
import { router } from './router.svelte';
import { attempt, toasts } from './ui.svelte';

/** What is being read. `total` is 0 until somebody has counted. */
export interface Running { account_id: number; what: string; done: number; total: number; waits: Waits | null; stopping: boolean }

/** What came of it. The counting is about messages, because that is what the files have. */
export function outcome({ imported, present, refused, reason }: ImportMailRes, name: string): { text: string; error: boolean } {
  const there = present === 0 ? '' : imported === 0 && refused === 0
    ? t('transfer.allCountMessagesAreInPlace', { count: present, place: name })
    : t('transfer.countWereThereAlready', { count: present });
  const failed = refused === 0 ? '' : sentences(t('transfer.countCouldNotBeImported', { count: refused }), reason && engine(reason));
  const text = [imported > 0 && t('transfer.countMessagesImportedIntoPlace', { count: imported, place: name }), there, failed].filter(Boolean).join(', ');
  return { text: text || t('transfer.thereWasNoMailInIt'), error: refused > 0 };
}

/** What a folder for the mail in these files could be called. */
export function suggestedName(paths: readonly string[]): string {
  const parts = (paths.length === 1 ? paths[0]! : '').split(/[\\/]/).filter(Boolean);
  // Apple Mail exports a folder `Work.mbox` with a file called `mbox` in it.
  const file = parts.at(-1)?.toLowerCase() === 'mbox' ? parts.at(-2) : parts.at(-1);
  return file?.replace(/\.(mbox|mbx|eml|txt)$/i, '').trim() || t('transfer.importedMail');
}

class Import {
  /** Years of mail take a while, and the engine does one at a time. The work goes on when the page is left. */
  running = $state.raw<Running | null>(null);
  #choosing = false;

  /** Asks for the files. Nothing was chosen, or there is no time for it: none. */
  async choose(): Promise<string[]> {
    if (this.#choosing || this.running) return [];
    this.#choosing = true;
    // The mailboxes of most programs are files without an extension.
    try {
      return await shell().pickFiles({ title: t('action.importMail'), multiple: true });
    } catch (e) {
      toasts.error(e);
      return [];
    } finally {
      this.#choosing = false;
    }
  }
  /** Asks for the files, and puts the mail in them into a mailbox. */
  async into(box: Mailbox): Promise<void> {
    const paths = await this.choose();
    if (paths.length > 0) await this.start(box, paths);
  }
  async start(box: Mailbox, paths: string[]): Promise<void> {
    if (this.running) return;
    const what = nameOf(box);
    this.running = { account_id: box.account_id, what, done: 0, total: 0, waits: null, stopping: false };
    const quiet = app.on((e) => { if (e.type === 'import_progress' && this.running) this.running = { ...this.running, done: e.done, total: e.total, waits: e.waits }; });
    const toast = toasts.show(t('transfer.importingIntoPlace', { place: what }), { seconds: 0, progress: () => this.running, action: { label: t('common.cancel'), run: () => this.stop() } });
    const show = { label: t('common.show'), run: () => router.openView({ type: 'mailbox', mailbox_id: box.id }) };
    try {
      const { text, error } = outcome(await rpc('mailboxes.import', { mailbox_id: box.id, paths }), what);
      toasts.show(text, { seconds: error ? 0 : 10, error, action: show });
    } catch (x) {
      const e = RpcError.from(x);
      // How much there is already is in the message.
      if (e.kind === 'cancelled') toasts.show(e.message, { seconds: 10, action: show });
      else toasts.error({ ...e, message: t('transfer.couldNotImportEverythingIntoPlace', { place: what, why: engine(e.message) }) });
    } finally {
      this.running = null;
      quiet();
      toasts.dismiss(toast);
    }
  }
  stop(): void {
    if (!this.running || this.running.stopping) return;
    this.running = { ...this.running, stopping: true };
    attempt(rpc('mailboxes.cancel_import'));
  }
  /** Whether mail can be put into it. On most servers a label is only a mark on mail that is somewhere else. */
  takes(account: Account, box: Mailbox): boolean {
    return box.selectable && (box.kind === 'folder' || account.caps.multi_mailbox) && !['flagged', 'important', 'all'].includes(box.role ?? '');
  }
}
export const importing = new Import();
