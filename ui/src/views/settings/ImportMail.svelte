<script lang="ts">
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
  import { count, plural } from '$lib/util/format';
  import { standstill } from '$lib/util/waits';

  let { account }: { account: Account } = $props();
  const now = $derived(importing.running);
  const mine = $derived(now?.account_id === account.id ? now : null);
  const hint = $derived(
    mine ? `Importing into ${mine.what}${mine.total ? `: ${count(mine.done)} of ${count(mine.total)} messages` : ''}. ${mine.waits ? `${standstill(mine.waits)} ` : ''}You can do something else meanwhile.`
    : now ? 'Another import is running. This one can start when it is finished.'
    : `Reads mbox files, which most mail programs can write, and single messages (.eml).${account.caps.drop_box ? '' : ' The mail is put on the server, so all your devices have it.'}`,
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
  const options = $derived([...(account.caps.create_mailboxes ? [{ value: 0, label: `A new ${kind}` }] : []), ...places]);
  const error = $derived.by(() => {
    const wanted = name.trim().toLowerCase();
    if (!wanted) return tried ? 'Give it a name.' : null;
    return app.mailboxes.some((m) => m.account_id === account.id && m.kind === kind && m.parent_id === null && nameOf(m).toLowerCase() === wanted) ? `There is a ${kind} with this name already. Choose it above, or another name.` : null;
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

<Setting group label="Bring mail along" {hint}>
  {#snippet children(id)}
    {#if mine}
      <div class="run"><Progress label="Importing into {mine.what}" done={mine.done} total={mine.total} /></div>
      <button type="button" class="btn" disabled={mine.stopping} onclick={() => importing.stop()}>{mine.stopping ? 'Stopping…' : 'Stop'}</button>
    {:else}
      <button type="button" class="btn" aria-describedby={id} disabled={now !== null} onclick={begin}><Icon name="upload" size={17} />Import mail</button>
    {/if}
  {/snippet}
</Setting>

{#if files.length > 0}
  <FormDialog title="Import {files.length === 1 ? 'mail from a file' : `mail from ${plural(files.length, 'file')}`}" confirm="Import" dirty={false} onsubmit={start} onclose={() => (files = [])}>
    <SelectField label="Into" value={into} {options} onchange={(v) => (into = v)} />
    {#if into === 0}<Field label="Name" bind:value={name} {error} autofocus />{/if}
  </FormDialog>
{/if}

<style>
  .run { width: 120px; }
</style>
