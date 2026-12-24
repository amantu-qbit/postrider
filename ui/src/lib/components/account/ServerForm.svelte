<script lang="ts">
  // The connection of an account: protocol, servers, and how to sign in. It shows `value` and reports every
  // change as a whole. Defaults, dependencies between fields and what is wrong are in `util/servers.ts`.
  //
  //   <ServerForm value={servers} onchange={(v) => (servers = v)} errors={check(servers)} />
  //
  // Passwords belong to whoever uses the form. It only keeps the places for their fields.
  import type { Snippet } from 'svelte';
  import { canFilter, hostOf, protocolNames, sendsItself, settle, signInKey, signInOf, signIns, usesSmtp, withProtocol, withUsername, type Errors, type Protocol, type Servers } from '$lib/util/servers';
  import Choices from '../form/Choices.svelte';
  import Field from '../form/Field.svelte';
  import SelectField from '../form/SelectField.svelte';
  import Toggle from '../form/Toggle.svelte';
  import type { Problem } from '$lib/util/signin';
  import Blame from './Blame.svelte';
  import ServerFields from './ServerFields.svelte';

  interface Props {
    value: Servers;
    onchange: (value: Servers) => void;
    /** By field: what `check` finds, and what the servers said. */
    errors?: Errors;
    /** What a server said, with all there is to say about it. Shown below its field, if it is about one of these. */
    problem?: Problem | null;
    /** What can be done about a server for filters that does not work, besides correcting it. */
    without?: Snippet;
    disabled?: boolean;
    /** The field for the password. Shown where one is asked for. */
    secret?: Snippet;
    /** The field for a password of its own for sending, or the way to ask for one. */
    sending?: Snippet;
  }
  let { value: v, onchange, errors = {}, problem = null, without, disabled = false, secret, sending }: Props = $props();
  const uid = $props.id();
  /** Whether the address of the service is what the problem is about. */
  const blamed = $derived(problem?.at === 'incoming.url' ? problem : null);

  const about: Record<Protocol, string> = {
    imap: 'Mail stays on the server, and every device shows the same. The usual choice.',
    pop3: 'Mail is copied to this computer. There are no folders on the server, and other devices do not see what you do here.',
    jmap: 'The successor of IMAP, for example at Fastmail or on a server of your own.',
    graph: 'For Outlook.com and Microsoft 365. You sign in with Microsoft in the browser, and there is nothing else to enter.',
    ews: 'For company servers with Exchange Web Services.',
  };
  const protocols = (['imap', 'pop3', 'jmap', 'graph', 'ews'] as const).map((value) => ({ value, label: protocolNames[value] }));
  const ways: Record<string, string> = {
    password: 'Password or app password', api_token: 'API token', google: 'Google, in the browser', microsoft: 'Microsoft, in the browser',
    fastmail: 'Fastmail, in the browser', custom: 'Another provider, in the browser',
  };
  const keep = [
    { value: 'until_deleted', label: 'Until I delete it here' }, { value: 'days', label: 'For some days' }, { value: 'not', label: 'Not at all: remove it once it is here' },
  ] as const;

  const signIn = $derived(signInOf(v));
  const options = $derived(signIns[v.protocol].map((s) => ({ value: signInKey(s), label: ways[signInKey(s)]! })));
  const oauth = $derived(signIn.type === 'oauth');

  const set = (change: Partial<Servers>) => onchange({ ...v, ...change });
  function leave(): void {
    const tidy = settle(v);
    if (JSON.stringify(tidy) !== JSON.stringify(v)) onchange(tidy);
  }
</script>

<fieldset {disabled}>
  <legend class="visually-hidden">Servers</legend>
  <section aria-labelledby="receiving">
    <h2 id="receiving">Receiving mail</h2>
    <div class="protocol">
      <Choices label="Protocol" value={v.protocol} options={protocols} {disabled} onchange={(p) => onchange(withProtocol(v, p))} />
      <p>{about[v.protocol]}</p>
    </div>

    {#if v.protocol === 'imap' || v.protocol === 'pop3'}
      {const kind = $derived(v.protocol)}
      <ServerFields {kind} part="incoming" value={v[kind]} username={v.username} {errors} {problem} {oauth} onchange={(e) => set({ [kind]: e })} onusername={(name) => onchange(withUsername(v, name))} onleave={leave} />
    {:else if v.protocol === 'jmap' || v.protocol === 'ews'}
      {const kind = $derived(v.protocol)}
      <Field label="Address of the service" inputmode="url" value={v[kind]} placeholder="https://mail.example.com{kind === 'ews' ? '/EWS/Exchange.asmx' : ''}" error={blamed ? null : errors['incoming.url']} blamedby={blamed ? uid : undefined} hint={blamed ? null : 'The name of the server is enough if you do not know the rest.'} onchange={(url) => set({ [kind]: url })} onleave={leave} />
      {#if blamed}<Blame id={uid} problem={blamed} />{/if}
      <Field label="User name" value={v.username} autocomplete="username" error={errors['incoming.username']} hint={kind === 'ews' ? 'The address, or DOMAIN\\name.' : null} onchange={(name) => onchange(withUsername(v, name))} />
    {/if}

    {#if options.length > 1}
      <SelectField label="Sign in with" value={signInKey(signIn)} {options} onchange={(key) => set({ signIn: signIns[v.protocol].find((s) => signInKey(s) === key)! })} />
    {/if}
    {#if signIn.type === 'oauth' && signIn.provider.type === 'custom'}
      <Field label="Address of the sign-in service" inputmode="url" value={v.issuer} placeholder="https://login.example.com" error={errors.issuer} hint={hostOf(v.issuer) ? `Your browser opens a page of ${hostOf(v.issuer)}.` : 'Your browser opens a page there.'} onchange={(issuer) => set({ issuer })} onleave={leave} />
    {/if}
    {#if !oauth}{@render secret?.()}{/if}

    {#if v.protocol === 'pop3'}
      <div class={['keep', { days: v.keep === 'days' }]}>
        <SelectField label="Mail stays on the server" value={v.keep} options={keep} hint={v.keep === 'not' ? 'It then exists only on this computer. Without a backup, it is lost together with the computer.' : null} onchange={(k) => set({ keep: k })} />
        {#if v.keep === 'days'}<Field label="Days" inputmode="numeric" value={v.days} error={errors['incoming.days']} onchange={(days) => set({ days })} />{/if}
      </div>
    {/if}
  </section>

  <section aria-labelledby="sending">
    <h2 id="sending">Sending mail</h2>
    {#if v.protocol === 'graph'}
      <p>Mail is sent through Microsoft Graph as well.</p>
    {:else if sendsItself(v.protocol)}
      <Toggle label="Send through the same service" hint="Switch it off to send through a server of its own, with SMTP." checked={!v.separate} {disabled} onchange={(same) => set({ separate: !same })} />
    {/if}
    {#if usesSmtp(v)}
      <ServerFields kind="smtp" part="outgoing" value={v.smtp} username={v.smtpUsername} {errors} {problem} {oauth} onchange={(smtp) => set({ smtp })} onusername={(smtpUsername) => set({ smtpUsername })} onleave={leave} />
      {#if !oauth && v.smtpUsername.trim()}{@render sending?.()}{/if}
    {/if}
  </section>

  {#if canFilter(v)}
    <section aria-labelledby="filters">
      <h2 id="filters">Filters on the server</h2>
      <Toggle label="Let the server filter mail and answer automatically" hint="With ManageSieve, filters and the out-of-office reply work even while Postrider is closed. Leave it off if you are not sure." checked={v.filters} {disabled} onchange={(filters) => onchange(settle({ ...v, filters }))} />
      {#if v.filters}
        <ServerFields kind="sieve" part="filters" value={v.sieve} username={v.sieveUsername} {errors} {problem} actions={without} {oauth} onchange={(sieve) => set({ sieve })} onusername={(sieveUsername) => set({ sieveUsername })} onleave={leave} />
      {/if}
    </section>
  {/if}
</fieldset>

<style>
  fieldset { display: grid; gap: 26px; min-width: 0; margin: 0; padding: 0; border: 0; }
  section { display: grid; gap: 14px; min-width: 0; }
  h2 { font-size: 15px; font-weight: 650; }
  p { max-width: 62ch; font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .protocol { display: grid; justify-items: start; gap: 6px; }
  .keep { display: grid; gap: 12px; }
  .days { grid-template-columns: minmax(0, 1fr) 108px; }
</style>
