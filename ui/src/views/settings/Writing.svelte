<script lang="ts">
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
  const remove = (t: Template) => attempt(offerUndo(deleteTemplate(t), `Template “${t.name}” deleted`, () => saveTemplate(t), `Template “${t.name}” is back`));
</script>

<Section title="Sending">
  {#if from && app.multi}
    <Setting label="Send new messages from" hint="A reply comes from the account that got the message.">
      {#snippet children(id)}<Select {id} value={from.id} options={app.active.map((a) => ({ value: a.id, label: a.name === a.email ? a.name : `${a.name} (${a.email})` }))} onchange={(default_account) => save({ default_account })} />{/snippet}
    </Setting>
  {/if}
  <Setting label="Time to undo sending" hint="A message waits this long before it leaves, so that you can take it back.">
    {#snippet children(id)}<Select {id} value={s.undo_send_secs} options={[{ value: 0, label: 'None, send at once' }, ...[5, 10, 20, 30].map((n) => ({ value: n, label: `${n} seconds` }))]} onchange={(undo_send_secs) => save({ undo_send_secs })} />{/snippet}
  </Setting>
  <Toggle label="Remind me of missing attachments" hint="Asks before it sends a message that mentions an attachment but has none." checked={s.attachment_reminder} onchange={(attachment_reminder) => save({ attachment_reminder })} />
</Section>

<Section title="Replying">
  <Toggle label="Reply to all" hint="The reply button answers everyone who got the message, not only the sender." checked={s.default_reply_all} onchange={(default_reply_all) => save({ default_reply_all })} />
  <Setting label="Read receipts" hint="What happens when a sender asks to be told that you have opened a message.">
    {#snippet children(id)}<Select {id} value={s.send_read_receipts} options={[{ value: 'ask', label: 'Ask me' }, { value: 'never', label: 'Never send one' }, { value: 'always', label: 'Always send one' }]} onchange={(send_read_receipts) => save({ send_read_receipts })} />{/snippet}
  </Setting>
</Section>

<Section title="Text">
  <Toggle label="Write without formatting" hint="New messages start as plain text." checked={s.compose_plain_text} onchange={(compose_plain_text) => save({ compose_plain_text })} />
</Section>

<Section title="Templates" text="For messages that you write often. To start from one, press {showKeys('Mod+k')} and type its name.">
  {#snippet actions()}<button type="button" class="btn small" onclick={() => (editing = { template: null })}><Icon name="plus" size={15} />New template</button>{/snippet}
  {#if app.templates.length}
    <ul>
      {#each app.templates as t (t.id)}
        <li>
          <button type="button" class="main" onclick={() => (editing = { template: t })}><b class="ellipsis"><span class="visually-hidden">{'Edit '}</span>{t.name}</b><small class="ellipsis">{t.subject || 'No subject'}{' – '}{excerpt(t.html) || 'No text'}</small></button>
          <IconButton small icon="trash" label="Delete {t.name}" onclick={once(() => remove(t))} />
        </li>
      {/each}
    </ul>
  {:else}
    <p>There are no templates yet.</p>
  {/if}
</Section>

{#if editing}
  {#await import('./writing/TemplateForm.svelte') then { default: TemplateForm }}<TemplateForm template={editing.template} onclose={() => (editing = null)} />{/await}
{/if}

<style>
  ul { margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: 8px; }
  li + li { border-top: 1px solid var(--line); }
  .main { flex: 1; min-width: 0; display: grid; gap: 1px; margin: 4px 0 4px -10px; padding: 7px 10px; border-radius: 9px; text-align: left; }
  .main:hover { background: var(--hover); }
  b { font-weight: 550; }
  small { font-size: 12.5px; color: var(--text-3); }
  p { padding: 14px 0; color: var(--text-3); }
</style>
