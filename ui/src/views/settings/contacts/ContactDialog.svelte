<script lang="ts">
  // One person: name and address, and how their mail is treated.
  import Avatar from '$lib/components/Avatar.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import { rpc, type Category, type Contact } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { categories } from '$lib/state/nav';
  import { personAt } from '$lib/state/people';
  import { discard } from '$lib/state/unsaved.svelte';
  import { isAddress } from '$lib/util/address';
  import { day, plural } from '$lib/util/format';
  import { untrack } from 'svelte';

  interface Props {
    /** Without one, a new one is made. */
    contact: Contact | null;
    /** What was searched for, as a start for a new one. */
    suggested?: string;
    onclose: () => void;
    onwrite: (c: Contact) => void;
    onmail: (c: Contact) => void;
    ondelete: (c: Contact) => void;
  }
  let { contact, suggested = '', onclose, onwrite, onmail, ondelete }: Props = $props();

  const before = untrack(() => ({
    name: contact?.name ?? (suggested.includes('@') ? '' : suggested), email: contact?.email ?? (suggested.includes('@') ? suggested : ''), blocked: contact?.blocked ?? false, images: contact?.allow_images ?? false, tab: (contact?.category ?? '') as Category | '',
  }));
  let now = $state({ ...before });
  let tried = $state(false);
  /** An address that belongs to someone else, and to whom. */
  let taken = $state<{ email: string; by: string } | null>(null);

  const email = $derived(now.email.trim());
  const dirty = $derived(now.name !== before.name || now.email !== before.email || now.blocked !== before.blocked || now.images !== before.images || now.tab !== before.tab);
  const error = $derived(taken?.email === email ? `${taken.by} has this address already.` : tried && !isAddress(email) ? (email ? 'This is not a mail address.' : 'Enter an address.') : null);

  async function save(): Promise<boolean | void> {
    tried = true;
    if (!isAddress(email)) return false;
    // The window can be left before all of this is done, and takes its properties away.
    const who = contact;
    const { name, blocked, images, tab } = now;
    const there = await personAt(email);
    if (there.id !== 0 && there.id !== who?.id && (there.saved || who)) {
      taken = { email, by: there.name || 'Another contact' };
      return false;
    }
    // Someone known from mail becomes a contact of the user's own.
    const from = who ?? there;
    const saved = await rpc('contacts.save', { ...from, name: name.trim(), email, saved: true, category: tab || (who ? null : from.category) });
    if (who && blocked !== saved.blocked) await rpc('senders.block', { sender: saved.email, blocked });
    if (who && images !== saved.allow_images) await rpc('senders.trust', { sender: saved.email, allow_images: images });
  }
  async function leave(to: (c: Contact) => void): Promise<void> {
    const who = contact;
    if (!who || (dirty && !(await discard()))) return;
    onclose();
    to(who);
  }
</script>

<FormDialog title={contact ? contact.name || contact.email : 'New contact'} confirm={contact && !contact.saved ? 'Save to contacts' : 'Save'} {dirty} disabled={contact !== null && contact.saved && !dirty} onsubmit={save} {onclose}>
  {#if contact}
    <div class="who">
      <Avatar name={contact.name} email={contact.email} size={44} />
      <p>{contact.frequency ? `${plural(contact.frequency, 'message')} exchanged` : 'No messages exchanged yet'}{#if contact.last_contact}<br /><small>Last on {day(contact.last_contact)}</small>{/if}</p>
      <!-- svelte-ignore a11y_autofocus -->
      <button type="button" class="btn" autofocus onclick={() => leave(onwrite)}><Icon name="compose" size={16} />Write</button>
      <button type="button" class="btn" onclick={() => leave(onmail)}>Show mail</button>
    </div>
  {/if}
  <Field label="Name" bind:value={now.name} autofocus={!contact} />
  <Field label="Address" inputmode="email" bind:value={now.email} {error} />
  {#if contact}
    {#if app.settings.category_tabs || now.tab}
      <SelectField label="Inbox tab for their mail" value={now.tab} options={[{ value: '', label: 'Decided as usual' }, ...categories.map((c) => ({ value: c.id, label: c.label }))]} onchange={(tab) => (now.tab = tab)} />
    {/if}
    <div class="toggles">
      <Toggle label="Always show pictures in their mail" hint="They can tell from it that you opened a message, and when." checked={now.images} disabled={now.blocked} onchange={(on) => (now.images = on)} />
      <Toggle label="Block" hint="Their mail goes to Spam." checked={now.blocked} onchange={(on) => (now.blocked = on)} />
    </div>
  {/if}
  {#snippet extra()}{#if contact}<button type="button" class="btn quiet danger" onclick={() => leave(ondelete)}>Delete</button>{/if}{/snippet}
</FormDialog>

<style>
  .who { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 10px; }
  .who p { flex: 1; min-width: 150px; margin-left: 2px; line-height: 1.4; }
  small { font-size: 12.5px; color: var(--text-3); }
  .toggles > :global(* + *) { border-top: 1px solid var(--line); }
</style>
