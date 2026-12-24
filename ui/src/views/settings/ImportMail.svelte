<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Mail that another program has written into files: from an old computer, or from an archive.
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Progress from '$lib/components/Progress.svelte';
  import { rpc, type Account } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { importing, suggestedName } from '$lib/state/import.svelte';
  import { labelColors } from '$lib/state/mailboxes';
  import { nameOf, pathOf } from '$lib/state/nav';
  import { sentences } from '$lib/util/format';
  import { standstill } from '$lib/util/waits';

  let { account }: { account: Account } = $props();
  const now = $derived(importing.running);
  const mine = $derived(now?.account_id === account.id ? now : null);
  /** What is going on, how far it is, and why it waits. */
  const doing = $derived(mine && sentences(
    mine.total ? t('transfer.importingIntoWhatDoneOfTotal', { what: mine.what, done: mine.done, total: mine.total }) : t('transfer.importingIntoWhat', { what: mine.what }),
    mine.waits && standstill(mine.waits), t('transfer.youCanDoSomethingElseMeanwhile')));
  const hint = $derived(
    doing ? doing
    : now ? t('transfer.anotherImportIsRunningThisOne')
    : sentences(t('transfer.readsMboxFilesWhichMostMail'), !account.caps.drop_box && t('transfer.theMailIsPutOnThe')),
  );

  /** The files that were chosen, until it is settled where their mail goes. */
  let files = $state.raw<string[]>([]);
  /** 0: a new one. */
  let into = $state(0);
  let name = $state('');
  let tried = $state(false);
  const kind = $derived(account.caps.multi_mailbox ? 'label' : 'folder');
  const boxes = $derived(app.mailboxes.filter((m) => m.account_id === account.id && importing.takes(account, m)));
  // Your own first, as when mail is moved.
  const places = $derived(boxes.map((m) => ({ value: m.id, label: m.role ? nameOf(m) : pathOf(m), own: !m.role })).sort((a, b) => Number(b.own) - Number(a.own) || a.label.localeCompare(b.label)));
  const options = $derived([...(account.caps.create_mailboxes ? [{ value: 0, label: kind === 'label' ? t('transfer.aNewLabel') : t('transfer.aNewFolder') }] : []), ...places]);
  const error = $derived.by(() => {
    const wanted = name.trim().toLowerCase();
    if (!wanted) return tried ? t('transfer.giveItAName') : null;
    return app.mailboxes.some((m) => m.account_id === account.id && m.kind === kind && m.parent_id === null && nameOf(m).toLowerCase() === wanted) ? (kind === 'label' ? t('transfer.thereIsALabelWithThis') : t('transfer.thereIsAFolderWithThis')) : null;
  });

  async function begin(): Promise<void> {
    const chosen = await importing.choose();
    if (chosen.length === 0) return;
    into = options[0]?.value ?? 0;
    name = suggestedName(chosen);
    tried = false;
    files = chosen;
  }
  async function start(): Promise<boolean | void> {
    tried = true;
    if (into === 0 && error) return false;
    // The window can be closed while the place for the mail is being made. The import goes on all the same.
    const chosen = files;
    const labels = app.mailboxes.filter((m) => m.account_id === account.id && m.kind === 'label').length;
    const box = into === 0
      ? await rpc('mailboxes.create', { account_id: account.id, name: name.trim(), parent_id: null, kind, color: kind === 'label' ? labelColors[(labels * 5) % labelColors.length]! : null })
      : app.mailboxById.get(into);
    if (box) void importing.start(box, chosen);
  }
</script>

<Setting group label={t('transfer.bringMailAlong')} {hint}>
  {#snippet children(id)}
    {#if mine}
      <div class="run"><Progress label={t('transfer.importingIntoPlace', { place: mine.what })} done={mine.done} total={mine.total} /></div>
      <button type="button" class="btn" disabled={mine.stopping} onclick={() => importing.stop()}>{mine.stopping ? t('transfer.stopping') : t('common.stop')}</button>
    {:else}
      <button type="button" class="btn" aria-describedby={id} disabled={now !== null} onclick={begin}><Icon name="upload" size={17} />{t('action.importMail')}</button>
    {/if}
  {/snippet}
</Setting>

{#if files.length > 0}
  <FormDialog title={t('transfer.importMailFromCountFiles', { count: files.length })} confirm={t('common.import')} dirty={false} onsubmit={start} onclose={() => (files = [])}>
    <SelectField label={t('transfer.into')} value={into} {options} onchange={(v) => (into = v)} />
    {#if into === 0}<Field label={t('common.name')} bind:value={name} {error} autofocus />{/if}
  </FormDialog>
{/if}

<style>
  .run { width: 120px; }
</style>
