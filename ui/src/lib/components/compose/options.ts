// The less common things that can be done with a message, in one menu.
import { t } from '$lib/i18n/i18n.svelte';
import { app } from '$lib/state/app.svelte';
import type { OpenDraft } from '$lib/state/draft.svelte';
import { router } from '$lib/state/router.svelte';
import { saveTemplate as store } from '$lib/state/templates';
import { attempt, dialogs, floating, toasts } from '$lib/state/ui.svelte';
import { hasFormatting, htmlToText } from '$lib/util/plaintext';
import { forStorage } from '$lib/util/pictures';
import { isBlank, ownText } from '$lib/util/signature';
import { tick } from 'svelte';
import type { MenuItem } from '../Menu.svelte';

type Insert = (text: string) => void;

/** With formatting or without. Going back is always possible, but what was lost stays lost. */
export async function setPlain(entry: OpenDraft, plain_text: boolean): Promise<void> {
  if (plain_text && hasFormatting(entry.read().html)) {
    const sure = await dialogs.confirm({ title: t('compose.removeAllFormatting'), text: t('compose.plainTextHasNoBoldLetters'), confirm: t('action.removeFormatting') });
    if (!sure) return;
  }
  entry.read();
  if (plain_text) entry.pictures.clear();
  entry.change({ plain_text });
  await tick();
  entry.focusText();
}

export function optionsMenu(anchor: Element, entry: OpenDraft, insert: Insert): void {
  const d = entry.draft;
  const toggle = (name: 'request_receipt' | 'high_priority') => () => entry.change({ [name]: !d[name] });
  const items: MenuItem[] = [
    { label: t('compose.templates'), run: () => setTimeout(() => templatesMenu(anchor, entry, insert)) },
    'separator',
    { label: t('compose.plainText'), checked: d.plain_text, run: () => attempt(setPlain(entry, !d.plain_text)) },
    { label: t('compose.askForAReadReceipt'), checked: d.request_receipt, run: toggle('request_receipt') },
    { label: t('compose.highPriority'), checked: d.high_priority, run: toggle('high_priority') },
  ];
  floating.openMenu(anchor, t('compose.options'), items, 'end');
}

export function templatesMenu(anchor: Element, entry: OpenDraft, insert: Insert): void {
  const items: MenuItem[] = [
    { heading: app.templates.length > 0 ? t('compose.insertATemplate') : t('compose.noTemplatesYet') },
    ...app.templates.map((t): MenuItem => ({ label: t.name, icon: 'template', run: () => {
      const editor = entry.handle?.editor();
      if (editor) editor.insertStored(t.html); else insert(htmlToText(t.html));
      if (entry.draft.subject.trim() === '' && t.subject !== '') entry.change({ subject: t.subject });
    } })),
    'separator',
    { label: t('compose.saveThisTextAsATemplate'), icon: 'plus', disabled: isBlank(entry.read().html), run: () => attempt(saveTemplate(entry)) },
    { label: t('compose.manageTemplates'), icon: 'settings', run: () => router.settings('compose') },
  ];
  floating.openMenu(anchor, t('compose.templates2'), items, 'end');
}

async function saveTemplate(entry: OpenDraft): Promise<void> {
  const { html, subject } = entry.read();
  const name = (await dialogs.ask({ title: t('compose.saveAsATemplate'), text: t('compose.textAndSubjectAreSavedWithout'), confirm: t('common.save'), input: { label: t('common.name'), value: subject } }))?.trim();
  if (!name) return;
  const same = app.templates.find((t) => t.name.toLowerCase() === name.toLowerCase());
  if (same && !(await dialogs.confirm({ title: t('compose.replaceName', { name: same.name }), text: t('compose.thereIsAlreadyATemplateWith'), confirm: t('common.replace') }))) return;
  await store({ id: same?.id ?? 0, name, subject, html: withoutPictures(ownText(forStorage(html))) });
  toasts.show(t('compose.templateSaved'));
}
/** Pictures belong to this draft and would be missing in the next. */
function withoutPictures(html: string): string {
  const body = new DOMParser().parseFromString(html, 'text/html').body;
  for (const img of body.querySelectorAll('img[src^="cid:"]')) img.remove();
  return body.innerHTML;
}
