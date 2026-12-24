<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // A label or folder: its name, its colour, and what it is inside of.
  import Colors from './form/Colors.svelte';
  import Field from './form/Field.svelte';
  import FormDialog from './form/FormDialog.svelte';
  import SelectField from './form/SelectField.svelte';
  import { rpc, type Account, type Mailbox, type MailboxKind } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { change, inside, labelColors, nests } from '$lib/state/mailboxes';
  import { pathOf } from '$lib/state/nav';
  import { untrack } from 'svelte';

  interface Props {
    account: Account;
    kind: MailboxKind;
    /** Without one, a new one is made. */
    box?: Mailbox | null;
    /** Where a new one goes, and what it could be called. */
    under?: Mailbox | null;
    name?: string;
    /** `null`: nothing was made or changed. */
    ondone: (box: Mailbox | null) => void;
  }
  let { account, kind, box = null, under = null, name: suggested = '', ondone }: Props = $props();
  const id = $props.id();

  const own = $derived(app.mailboxes.filter((m) => m.account_id === account.id && m.kind === kind));
  const before = untrack(() => ({ name: box?.name ?? suggested, color: box ? (box.color ?? '') : kind === 'label' ? labelColors[(own.length * 5) % labelColors.length]! : '', parent: box ? (box.parent_id ?? 0) : (under?.id ?? 0) }));
  let name = $state(before.name);
  let color = $state(before.color);
  let parent = $state(before.parent);
  let tried = $state(false);
  let result: Mailbox | null = null;
  let nameField = $state<Field>();

  const fixed = $derived(box !== null && !box.can_rename);
  const dirty = $derived(name !== before.name || color !== before.color || parent !== before.parent);
  const error = $derived.by(() => {
    const wanted = name.trim().toLowerCase();
    if (!wanted) return tried ? t('labels.giveItAName') : null;
    return own.some((m) => m.id !== box?.id && (m.parent_id ?? 0) === parent && m.name.toLowerCase() === wanted) ? (kind === 'label' ? t('labels.thereIsALabelWithThis') : t('labels.thereIsAFolderWithThis')) : null;
  });
  const title = $derived(box ? t('labels.editName', { name: box.name })
    : app.multi ? (kind === 'label' ? t('labels.newLabelInAccount', { account: account.name }) : t('labels.newFolderInAccount', { account: account.name }))
    : kind === 'label' ? t('labels.newLabel') : t('labels.newFolder'));
  /** Nothing can be put into itself, nor into what is inside of it. Standard places take nothing new, but what is in one may stay there. */
  const parents = $derived.by(() => {
    if (!nests(account.caps, kind)) return [];
    const out = new Set(box ? [box.id, ...inside(box).map((m) => m.id)] : []);
    return own.filter((m) => !out.has(m.id) && (!m.role || m.id === before.parent)).map((m) => ({ value: m.id, label: pathOf(m) })).sort((a, b) => a.label.localeCompare(b.label));
  });

  async function save(): Promise<boolean | void> {
    tried = true;
    if (error) return false;
    if (!box) {
      result = await rpc('mailboxes.create', { account_id: account.id, name: name.trim(), parent_id: parent || null, kind, color: color || null });
      return;
    }
    if (dirty) result = await change(box, { name: name.trim() === before.name ? null : name.trim(), color: color === before.color ? null : color, parent_id: parent === before.parent ? null : parent });
  }
</script>

<FormDialog {title} confirm={box ? t('common.save') : t('labels.create')} {dirty} onsubmit={save} onclose={() => ondone(result)}>
  <Field bind:this={nameField} label={t('common.name')} bind:value={name} {error} readonly={fixed} hint={fixed ? t('labels.theServerDoesNotAllowAnother') : null} autofocus={!fixed} />
  {#if !fixed && (parents.length || parent)}
    <SelectField label={t('labels.inside')} value={parent} options={[{ value: 0, label: t('labels.nothingAtTheTop') }, ...parents]} onchange={(v) => (parent = v)} />
  {/if}
  <div class="line">
    <span id="{id}-color">{t('labels.colour')}</span>
    <Colors labelledby="{id}-color" optional={kind === 'folder' || before.color === ''} value={color} onchange={(c) => (color = c)} />
  </div>
</FormDialog>

<style>
  .line { display: grid; justify-items: start; gap: 6px; }
  span { font-size: 12.5px; color: var(--text-2); }
</style>
