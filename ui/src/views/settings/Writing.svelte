<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import type { Settings, Template } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { showKeys } from '$lib/state/keys';
  import { deleteTemplate, saveTemplate } from '$lib/state/templates';
  import { attempt } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { once } from '$lib/util/events';

  const s = $derived(app.settings);
  const save = (change: Partial<Settings>) => attempt(app.save(change));
  /** Until one is chosen it is the first, in the order of the page "Accounts". */
  const from = $derived(app.active.find((a) => a.id === s.default_account) ?? app.active[0]);

  // ── Templates ──

  let editing = $state.raw<{ template: Template | null } | null>(null);
  /** The start of the text, as in a list of messages. */
  function excerpt(html: string): string {
    // Paragraphs would otherwise run into each other. A parsed document of its own runs and loads nothing.
    const text = new DOMParser().parseFromString(html.replaceAll('<', ' <'), 'text/html').body.textContent;
    return text.replace(/\s+/g, ' ').trim().slice(0, 200);
  }
  const remove = (it: Template) => attempt(offerUndo(deleteTemplate(it), t('writing.templateNameDeleted', { name: it.name }), () => saveTemplate(it), t('writing.templateNameIsBack', { name: it.name })));
</script>

<Section title={t('writing.sending')}>
  {#if from && app.multi}
    <Setting label={t('writing.sendNewMessagesFrom')} hint={t('writing.aReplyComesFromTheAccount')}>
      {#snippet children(id)}<Select {id} value={from.id} options={app.active.map((a) => ({ value: a.id, label: a.name === a.email ? a.name : `${a.name} (${a.email})` }))} onchange={(default_account) => save({ default_account })} />{/snippet}
    </Setting>
  {/if}
  <Setting label={t('writing.timeToUndoSending')} hint={t('writing.aMessageWaitsThisLongBefore')}>
    {#snippet children(id)}<Select {id} value={s.undo_send_secs} options={[{ value: 0, label: t('writing.noneSendAtOnce') }, ...[5, 10, 20, 30].map((n) => ({ value: n, label: t('writing.countSeconds', { count: n }) }))]} onchange={(undo_send_secs) => save({ undo_send_secs })} />{/snippet}
  </Setting>
  <Toggle label={t('writing.remindMeOfMissingAttachments')} hint={t('writing.asksBeforeItSendsAMessage')} checked={s.attachment_reminder} onchange={(attachment_reminder) => save({ attachment_reminder })} />
</Section>

<Section title={t('writing.replying')}>
  <Toggle label={t('action.replyToAll')} hint={t('writing.theReplyButtonAnswersEveryoneWho')} checked={s.default_reply_all} onchange={(default_reply_all) => save({ default_reply_all })} />
  <Setting label={t('writing.readReceipts')} hint={t('writing.whatHappensWhenASenderAsks')}>
    {#snippet children(id)}<Select {id} value={s.send_read_receipts} options={[{ value: 'ask', label: t('writing.askMe') }, { value: 'never', label: t('writing.neverSendOne') }, { value: 'always', label: t('writing.alwaysSendOne') }]} onchange={(send_read_receipts) => save({ send_read_receipts })} />{/snippet}
  </Setting>
</Section>

<Section title={t('writing.text')}>
  <Toggle label={t('writing.writeWithoutFormatting')} hint={t('writing.newMessagesStartAsPlainText')} checked={s.compose_plain_text} onchange={(compose_plain_text) => save({ compose_plain_text })} />
</Section>

<Section title={t('writing.templates')} text={t('writing.forMessagesThatYouWriteOften', { keys: showKeys('Mod+k') })}>
  {#snippet actions()}<button type="button" class="btn small" onclick={() => (editing = { template: null })}><Icon name="plus" size={15} />{t('writing.newTemplate')}</button>{/snippet}
  {#if app.templates.length}
    <ul>
      {#each app.templates as it (it.id)}
        <li>
          <button type="button" class="main" onclick={() => (editing = { template: it })}><b class="ellipsis"><span class="visually-hidden">{t('common.edit')}{' '}</span>{it.name}</b><small class="ellipsis">{it.subject || t('writing.noSubject')}{' – '}{excerpt(it.html) || t('writing.noText')}</small></button>
          <IconButton small icon="trash" label={t('writing.deleteName', { name: it.name })} onclick={once(() => remove(it))} />
        </li>
      {/each}
    </ul>
  {:else}
    <p>{t('writing.thereAreNoTemplatesYet')}</p>
  {/if}
</Section>

{#if editing}
  {#await import('./writing/TemplateForm.svelte') then { default: TemplateForm }}<TemplateForm template={editing.template} onclose={() => (editing = null)} />{/await}
{/if}

<style>
  ul { margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: 8px; }
  li + li { border-top: 1px solid var(--line); }
  .main { flex: 1; min-width: 0; display: grid; gap: 1px; margin-block: 4px; margin-inline: -10px 0; padding: 7px 10px; border-radius: var(--r-1); text-align: start; }
  .main:hover { background: var(--hover); }
  b { font-weight: 550; }
  small { font-size: 12.5px; color: var(--text-3); }
  p { padding: 14px 0; color: var(--text-3); }
</style>
