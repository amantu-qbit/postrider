<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // A message that came attached to another one. It is in no mailbox, so it can be read, printed and saved, and that is all.
  import { rpc, RpcError, type Address, type MessageBody } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { attached, type Enclosed } from '$lib/state/attached.svelte';
  import { saveAttachments } from '$lib/state/attachments';
  import { registerLinks } from '$lib/state/links';
  import { router } from '$lib/state/router.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { modal } from '$lib/util/focus';
  import { dateAndTime, fullDate } from '$lib/util/format';
  import { printMessages } from '$lib/util/print';
  import { badges } from '$lib/util/security';
  import { titled } from '$lib/util/subject';
  import { called, visible } from '$lib/util/visible';
  import { onDestroy, untrack } from 'svelte';
  import AttachmentList from './AttachmentList.svelte';
  import Avatar from './Avatar.svelte';
  import BodyFrame from './BodyFrame.svelte';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';
  import InviteCard from './InviteCard.svelte';
  import Notice from './Notice.svelte';

  let { enclosed }: { enclosed: Enclosed } = $props();
  const m = $derived(enclosed.message);
  const file = $derived(enclosed.file);

  let body = $state.raw<MessageBody | null>(null);
  let failure = $state.raw<RpcError | null>(null);
  let busy = $state(false);
  /** Number of the last question. Answers to those before it are out of date, and all of them once this is gone. */
  let asked = 0;
  onDestroy(() => asked++);
  async function load(load_images = false): Promise<void> {
    const mine = ++asked;
    failure = null;
    try {
      const b = await rpc('messages.body', { message_id: m.id, load_images });
      if (mine === asked) body = b;
    } catch (e) {
      if (mine !== asked) return;
      if (body) toasts.error(e);
      else failure = RpcError.from(e);
    }
  }
  $effect(() => untrack(() => void load()));
  $effect(() => { if (body) return registerLinks(m.id, body.links); });
  async function pictures(): Promise<void> {
    busy = true;
    await load(true);
    busy = false;
  }

  const close = () => attached.close(m.id);
  const security = $derived(body?.security ?? null);
  const marks = $derived(security ? badges(security, m.from.map((a) => a.email)) : []);
  const subject = $derived(visible(titled(body?.subject ?? m.subject)));
  const files = $derived((body?.attachments ?? []).filter((a) => !a.inline));
  const from = $derived(m.from.length > 0 ? m.from : [{ name: null, email: '' }]);
  const print = () => {
    const [first, ...others] = from;
    const sheet = { ...m, from: first!, also_from: others, attachments: files };
    void printMessages(subject, [sheet], new Set(body?.images_loaded ? [m.id] : [])).catch((e) => toasts.error(e));
  };

  /** So many people at first. Some lists have thousands, and the text should be in sight. */
  const FEW = 3;
  let everybody = $state(false);
</script>

{#snippet people(label: string, list: Address[])}
  {#if list.length > 0}
    <dt>{label}</dt>
    <dd class="selectable">
      <!-- By place: nothing keeps a sender from writing the same address twice. -->
      {#each everybody ? list : list.slice(0, FEW) as a, i (i)}<div><bdi>{called(a)}</bdi>{#if a.email && called(a) !== visible(a.email)}{' '}<bdi>&lt;{visible(a.email)}&gt;</bdi>{/if}</div>{/each}
      {#if !everybody && list.length > FEW}<button type="button" onclick={() => (everybody = true)}>{t('message.andMore', { count: list.length - FEW })}</button>{/if}
    </dd>
  {/if}
{/snippet}

<dialog {@attach modal} aria-labelledby="enclosed-{m.id}" oncancel={(e) => { e.preventDefault(); close(); }} onkeydown={(e) => { if (e.key !== 'Escape') e.stopPropagation(); }}>
  <header>
    <h2 id="enclosed-{m.id}" class="selectable" dir="auto">{subject}</h2>
    <IconButton icon="print" label={t('common.print')} disabled={!body} onclick={print} />
    <IconButton icon="download" label={t('common.saveAsFile')} onclick={() => saveAttachments(file.message_id, [file.part])} />
    <IconButton icon="close" label={t('common.close')} onclick={close} />
  </header>
  <!-- The keyboard begins in the text, so that its keys scroll it. -->
  <div class="scroll" tabindex="-1" autofocus>
    <div class="who">
      <Avatar name={from[0]!.name ?? ''} email={from[0]!.email} size={40} />
      <dl>{@render people(t('message.from'), from)}{@render people(t('message.to'), m.to)}{@render people(t('message.cc'), m.cc)}</dl>
      {#if m.date !== null}<time class="num" title={fullDate(m.date)}>{dateAndTime(m.date)}</time>{/if}
    </div>
    {#if marks.length > 0}<div class="marks">{#each marks as b (b.text)}<span class={['mark', b.tone]} title={b.detail}><Icon name={b.icon} size={13} />{b.text}</span>{/each}</div>{/if}
    <Notice icon="info">{t('message.thisMessageCameAsAnAttachment')}</Notice>
    {#if security?.encrypted && !security.decrypted}
      <Notice icon="lock" tone="warn"><T k="message.thisMessageCannotBeDecrypted" values={{ why: security.problem ? engine(security.problem) : t('message.theKeyForItIsNot') }} />
        {#snippet actions()}<button type="button" onclick={() => { attached.clear(); router.settings('security'); }}>{t('message.manageKeys')}</button>{/snippet}
      </Notice>
    {/if}
    {#if body && body.blocked_images > 0}
      <Notice icon="fileimage">
        {#if security?.encrypted}{t('message.picturesFromTheWebAreNever')}{:else}{t('message.picturesFromTheWebAreNot')}{/if}
        {#snippet actions()}{#if !security?.encrypted}<button type="button" disabled={busy} onclick={pictures}>{t('message.showPictures')}</button>{/if}{/snippet}
      </Notice>
    {/if}
    {#if body?.invite}<InviteCard message_id={m.id} invite={body.invite} {from} />{/if}
    {#if body}
      <BodyFrame html={body.html} plain={body.plain} title={t('message.attachedMessageFromName', { name: called(from[0]!) })} />
      {#if body.truncated}<Notice icon="info">{t('message.thisMessageIsVeryLongIts')}</Notice>{/if}
    {:else if failure}
      <Notice icon="warning" tone="warn"><T k="message.theTextCouldNotBeLoaded" values={{ why: engine(failure.message) }} />{#snippet actions()}<button type="button" onclick={() => load()}>{t('common.tryAgain')}</button>{/snippet}</Notice>
    {:else}
      <p role="status">{t('common.loading')}</p>
    {/if}
    {#if files.length > 0}<AttachmentList message_id={m.id} items={files} />{/if}
  </div>
</dialog>

<style>
  dialog { width: min(860px, calc(100vw - 32px)); height: min(820px, calc(100vh - 48px)); padding: 0; border: 1px solid var(--line); border-radius: var(--r-3); background: var(--surface); color: var(--text); box-shadow: var(--shadow-3); overflow: hidden; }
  dialog[open] { display: flex; flex-direction: column; }
  dialog::backdrop { background: var(--scrim); }
  header { display: flex; align-items: center; gap: 2px; flex: none; padding-block: 10px; padding-inline: 24px 10px; border-bottom: 1px solid var(--line); }
  h2 { flex: 1; min-width: 0; max-height: 3.9em; overflow: hidden; font-size: 17px; font-weight: 600; line-height: 1.3; overflow-wrap: anywhere; }
  .scroll { container: conversation / inline-size; flex: 1; min-height: 0; padding: 16px 24px 28px; }
  .scroll:focus { outline: none; }
  .who { display: flex; align-items: flex-start; gap: 12px; margin-bottom: 14px; }
  dl { flex: 1; min-width: 0; display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 2px 10px; margin: 0; font-size: 13px; }
  dt { color: var(--text-3); }
  dd { margin: 0; overflow-wrap: anywhere; }
  dd button { color: var(--accent); text-decoration: underline; text-underline-offset: 2px; }
  time { flex: none; font-size: 12.5px; color: var(--text-3); }
  .marks { display: flex; flex-wrap: wrap; gap: 4px 8px; margin-bottom: 12px; }
  .mark { display: inline-flex; align-items: center; gap: 4px; height: 19px; padding: 0 7px; border-radius: var(--r-1); font-size: 11.5px; font-weight: 600; white-space: nowrap; background: var(--sunken); color: var(--text-2); }
  .good { background: var(--ok-soft); color: var(--ok); }
  .warn { background: var(--warn-soft); color: var(--warn); }
  .danger { background: var(--danger-soft); color: var(--danger); }
  p { color: var(--text-2); }
  @container conversation (max-width: 460px) { .who { flex-wrap: wrap; } }
</style>
