<script lang="ts">
  // Everything that can be changed about one account.
  import Colors from '$lib/components/form/Colors.svelte';
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import { rpc, type Account, type CertificateProblem, type Identity } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { attempt, dialogs, toasts, type Question } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { once } from '$lib/util/events';
  import { plural } from '$lib/util/format';
  import { fingerprintLines, issuerOf } from '$lib/util/certificate';
  import { protocolNames } from '$lib/util/servers';
  import { secrets } from '$lib/util/signin';
  import { onDestroy, onMount } from 'svelte';
  import ExportMail from '../ExportMail.svelte';
  import ImportMail from '../ImportMail.svelte';
  import { change } from './change';
  import type { Fix } from './status';
  import { serverInWords, signInWords } from './servers';
  import { datesOf, whenActive } from './vacation';

  let { account, onfix }: { account: Account; onfix: (fix: Fix) => void } = $props();
  const c = $derived(account.config);
  const id = $derived(account.id);

  // ── Name ──

  // In two steps: the engine often sends the same account again, and that must not replace what is being typed.
  const savedName = $derived(account.name);
  let name = $derived(savedName);
  function rename(): void {
    const next = name.trim();
    // It is needed wherever accounts are told apart, and the address is one that always fits.
    name = next || account.email;
    if (name !== account.name) change(account, 'name', name);
  }
  // Not every browser reports a change of a field that goes away while someone types in it.
  onDestroy(() => { if (app.accountById.has(id)) rename(); });

  // ── Servers ──

  const servers = $derived.by((): [string, string][] => {
    const { incoming, outgoing, sieve } = c;
    const users = new Set([incoming, outgoing].flatMap((s) => ('server' in s ? [s.server.username] : 'username' in s ? [s.username] : [])).concat(sieve?.username ?? []));
    return [
      ['Incoming mail', `${protocolNames[incoming.protocol]}${'server' in incoming ? ` · ${serverInWords(incoming.server)}` : incoming.protocol === 'graph' ? '' : ` · ${incoming.protocol === 'jmap' ? incoming.session_url : incoming.url}`}`],
      ...(incoming.protocol === 'pop3' ? [['Kept on the server', incoming.keep_days === null ? 'Until you delete them here' : incoming.keep_days === 0 ? 'Not at all: this computer has the only copy' : `For ${plural(incoming.keep_days, 'day')}`] as [string, string]] : []),
      ['Outgoing mail', outgoing.protocol === 'smtp' ? `SMTP · ${serverInWords(outgoing.server)}` : 'Through the same server'],
      ['Filters', sieve ? `Also on the server, with ManageSieve · ${serverInWords(sieve)}` : 'On this computer only'],
      ...(users.size ? [['User name', [...users].join(', ')] as [string, string]] : []),
      ['Signing in', signInWords(c.sign_in)],
    ];
  });
  const secret = $derived(secrets[c.sign_in.type]);

  async function distrust(x: CertificateProblem): Promise<void> {
    // Not with Undo: it can be accepted again only once the server has shown it again.
    const yes = await dialogs.confirm({ title: `Stop trusting ${x.host}?`, text: 'Postrider does not connect to it any more until it has a certificate that can be verified, or until you accept this one again.', confirm: 'Stop trusting it', danger: true });
    if (yes) attempt(rpc('accounts.trust_certificate', { host: x.host, port: x.port, sha256: x.sha256, trusted: false }));
  }

  // ── Addresses ──

  let editing = $state.raw<{ identity: Identity | null } | null>(null);
  /** It comes back under its old number, because drafts know it by that. */
  const removeIdentity = (i: Identity) => attempt(offerUndo(rpc('identities.delete', { identity_id: i.id }), `${i.email} removed`, () => rpc('identities.save', i), `${i.email} is back`));

  // ── Automatic reply ──

  const canAnswer = $derived(account.caps.vacation);
  const vacation = loaded(async () => (canAnswer && account.enabled ? rpc('accounts.vacation', { account_id: id }) : null));
  let away = $state(false);

  // ── Leaving ──

  // How much exists only here changes with every message that arrives, and nobody says so.
  onMount(() => void app.reload().catch(() => {}));
  let asked = false;
  let removing = $state(false);
  async function remove(): Promise<void> {
    if (asked) return;
    asked = true;
    try {
      await app.reload();
      const a = app.accountById.get(id);
      if (!a || !(await dialogs.confirm(farewell(a)))) return;
      removing = true;
      await rpc('accounts.remove', { account_id: id });
      toasts.show(`${a.name} removed`);
    } catch (e) {
      toasts.error(e);
    } finally {
      asked = removing = false;
    }
  }
  function farewell({ name, email, only_here, caps }: Account): Question {
    const unsent = app.outbox.filter((o) => o.account_id === id && o.state !== 'sent').length;
    const lost = only_here === 0 ? '' : `${plural(only_here, 'message')} ${only_here === 1 ? 'exists' : 'exist'} only on this computer and would be lost for good${unsent === 0 ? '' : unsent === only_here ? `: ${unsent === 1 ? 'it has' : 'they have'} not been sent yet` : `, among them ${unsent} not sent yet`}. `;
    return {
      title: `Remove ${name}?`, danger: true, confirm: only_here === 0 ? 'Remove account' : `Remove, and lose ${plural(only_here, 'message')}`,
      text: `${lost}Everything Postrider has stored for ${email} is deleted from this computer: mail, drafts, addresses with their signatures, and the ${c.sign_in.type === 'oauth' ? 'permission' : secret} to sign in. ${caps.drop_box ? 'Mail that is still on the server stays there.' : 'Nothing changes on the server: your mail stays there and in your other programs.'}`,
    };
  }
</script>

<div class="details">
  <section>
    <Setting label="Name" hint="Only you see it.">
      {#snippet children(field)}<input id={field} class="field name" bind:value={name} autocomplete="off" spellcheck="false" maxlength="60" onchange={rename} />{/snippet}
    </Setting>
    <Setting group label="Colour" hint="Marks its mail in mixed lists.">
      {#snippet children(field)}<Colors labelledby={field} value={account.color} onchange={(color) => change(account, 'color', color)} />{/snippet}
    </Setting>
  </section>

  <section aria-labelledby="servers-{id}">
    <header><h3 id="servers-{id}">Servers</h3>
      <span class="buttons">
        {#if c.sign_in.type === 'oauth'}<button type="button" class="btn small" onclick={() => onfix('browser')}>Sign in again</button>{:else}<button type="button" class="btn small" onclick={() => onfix('password')}>Change {secret}</button>{/if}
        <button type="button" class="btn small" onclick={() => onfix('servers')}>Edit servers</button>
      </span>
    </header>
    <dl class="selectable">{#each servers as [what, value] (what)}<dt>{what}</dt><dd>{value}</dd>{/each}</dl>
    {#if account.certificate_exceptions.length}
      <h4>Certificates you accepted</h4>
      <ul>
        {#each account.certificate_exceptions as x (`${x.host}:${x.port}/${x.sha256}`)}
          <li>
            <Icon name="shieldoff" size={18} />
            <span class="main selectable"><b>{x.host}, port {x.port}</b><small>{x.reason}. Issued by {issuerOf(x)}.</small><small class="mono" title="SHA-256">{#each fingerprintLines(x.sha256) as line, i (i)}<span>{line}</span>{/each}</small></span>
            <button type="button" class="btn small" onclick={() => distrust(x)}>Stop trusting it</button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <section aria-labelledby="from-{id}">
    <header><h3 id="from-{id}">Addresses to send from</h3><span class="buttons"><button type="button" class="btn small" onclick={() => (editing = { identity: null })}>Add address</button></span></header>
    <ul>
      {#each account.identities as i (i.id)}
        {const only = $derived(account.identities.length === 1)}
        <li>
          <span class="main selectable"><b>{i.name || i.email}</b>{#if i.name}<small>{i.email}</small>{/if}
            <small class="tags">
              {#if i.is_default && !only}<span>Default</span>{/if}
              {#if i.signature_html}<span>Signature</span>{/if}
              {#if i.reply_to}<span>Replies go to {i.reply_to}</span>{/if}
              {#if i.sign_by_default}<span>Signs</span>{/if}
              {#if i.encrypt_when_possible}<span>Encrypts when possible</span>{/if}
            </small>
          </span>
          <IconButton small icon="compose" label="Edit {i.email}" onclick={() => (editing = { identity: i })} />
          {#if !only}<IconButton small icon="trash" label="Remove {i.email}" onclick={once(() => removeIdentity(i))} />{/if}
        </li>
      {/each}
    </ul>
  </section>

  <section aria-labelledby="away-{id}">
    <header><h3 id="away-{id}">Automatic reply</h3>
      {#if canAnswer && vacation.value}<span class="buttons"><button type="button" class="btn small" onclick={() => (away = true)}>{vacation.value.enabled ? 'Edit' : 'Set up'}</button></span>{/if}
    </header>
    {#if !canAnswer}
      {const lacks = $derived((c.incoming.protocol === 'imap' || c.incoming.protocol === 'pop3') && !c.sieve)}
      <p>Not available. {lacks ? `The server has to reply while this computer is off, and with ${protocolNames[c.incoming.protocol]} it needs ManageSieve for that.` : 'This server cannot reply to mail by itself.'}
        {#if lacks}<button type="button" class="inline-link" onclick={() => onfix('servers')}>Set up ManageSieve</button>{/if}
      </p>
    {:else if !account.enabled}
      <p>It is on the server. Switch the account on to see or change it.</p>
    {:else}
      <LoadError what="The automatic reply" of={vacation} />
      {#if vacation.value}<p>{whenActive(vacation.value.enabled, datesOf(vacation.value))}</p>{:else if !vacation.error}<p>Asking the server…</p>{/if}
    {/if}
  </section>

  <section>
    {#if account.enabled}<ImportMail {account} />{/if}
    <ExportMail {account} />
    <Setting group label="Remove this account" hint={account.only_here === 0 ? 'From this computer only. Nothing changes on the server.' : `${plural(account.only_here, 'message')} ${account.only_here === 1 ? 'exists' : 'exist'} only here and would be lost.`}>
      {#snippet children(field)}<button type="button" class="btn danger" aria-describedby={field} aria-busy={removing} onclick={remove}>{removing ? 'Removing…' : 'Remove…'}</button>{/snippet}
    </Setting>
  </section>
</div>

{#if editing}
  {#await import('./IdentityForm.svelte') then { default: IdentityForm }}<IdentityForm {account} identity={editing.identity} onclose={() => (editing = null)} />{/await}
{/if}
{#if away && vacation.value}
  {#await import('./VacationForm.svelte') then { default: VacationForm }}<VacationForm {account} vacation={vacation.value!} onsaved={(v) => (vacation.value = v)} onclose={() => (away = false)} />{/await}
{/if}

<style>
  .details { padding-bottom: 6px; }
  section { padding: 6px 0; border-top: 1px solid var(--line); }
  section > :global(.setting + .setting) { border-top: 1px solid var(--line); }
  header { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 4px 12px; min-height: 42px; }
  h3 { font-weight: 650; }
  h4 { margin: 12px 0 2px; font-weight: 550; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; }
  .name { width: 250px; }
  p { max-width: 62ch; padding-bottom: 10px; color: var(--text-2); }
  dl { display: grid; grid-template-columns: 132px minmax(0, 1fr); gap: 5px 16px; margin: 0; padding-bottom: 10px; }
  dt { color: var(--text-3); }
  dd { margin: 0; overflow-wrap: anywhere; }
  ul { margin: 0; padding: 0 0 4px; list-style: none; }
  li { display: flex; align-items: center; gap: 4px 10px; min-height: 46px; padding: 6px 0; }
  li + li { border-top: 1px solid var(--line); }
  li > :global(svg) { color: var(--warn); }
  .main { flex: 1; min-width: 0; display: grid; overflow-wrap: anywhere; }
  b { font-weight: 550; }
  small { font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .mono { font-family: var(--mono); font-size: 11.5px; }
  .mono span { display: block; }
  .tags { display: flex; flex-wrap: wrap; gap: 4px 6px; }
  .tags:not(:has(span)) { display: none; }
  .tags span { margin-top: 3px; padding: 1px 8px; border-radius: 7px; background: var(--sunken); color: var(--text-2); }
</style>
