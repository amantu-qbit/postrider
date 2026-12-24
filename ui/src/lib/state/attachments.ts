import { t } from '$lib/i18n/i18n.svelte';
import { rpc, shell, type Attachment } from '$lib/ipc/client';
import { sentences } from '$lib/util/format';
import { visible } from '$lib/util/visible';
import { app } from './app.svelte';
import { attached } from './attached.svelte';
import { dialogs, patiently, toasts } from './ui.svelte';

/** Opens it with the program for its type, or here if it is a message. Whether it is dangerous is for the engine to say. */
export async function openAttachment(a: Pick<Attachment, 'message_id' | 'part' | 'name'>): Promise<void> {
  // It may still be on the server.
  const open = (confirmed: boolean) => patiently(t('message.openingName', { name: visible(a.name) }), rpc('attachments.open', { message_id: a.message_id, part: a.part, confirmed }));
  try {
    const { opened, warning, message } = await open(false);
    // The program may have been locked meanwhile.
    if (message && app.phase === 'open') attached.show(message, a);
    if (opened || message) return;
    const go = await dialogs.confirm({
      title: t('message.thisFileCanRunPrograms'), text: sentences(warning ?? t('message.nameIsATypeOfFile', { name: a.name }), t('message.openItOnlyIfYouExpected')), confirm: t('message.openAnyway'), danger: true,
    });
    if (go) await open(true);
  } catch (e) {
    toasts.error(e);
  }
}

/** Saves to a folder the user picks. An empty list of parts means all. */
export async function saveAttachments(message_id: number, parts: string[]): Promise<void> {
  try {
    const path = await shell().pickFolder(parts.length === 1 ? t('message.saveAttachment') : t('message.saveAttachments'));
    if (path === null) return;
    const { paths } = await patiently(parts.length === 1 ? t('message.savingTheAttachment') : t('message.savingTheAttachments'), rpc('attachments.save', { message_id, parts, path }));
    toasts.show(t('message.countFilesSaved', { count: paths.length, name: paths[0]?.split(/[\\/]/).pop() }));
  } catch (e) {
    toasts.error(e);
  }
}
