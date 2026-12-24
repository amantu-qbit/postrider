<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Where one server is, and how to talk to it. A part of ServerForm.
  import type { AuthMethod, ServerPart, TlsMode } from '$lib/ipc/client';
  import { isLoopback, portHint, tlsNames, withTls, type Endpoint, type Errors, type Kind } from '$lib/util/servers';
  import type { Problem } from '$lib/util/signin';
  import type { Snippet } from 'svelte';
  import Field from '../form/Field.svelte';
  import SelectField from '../form/SelectField.svelte';
  import Blame from './Blame.svelte';

  interface Props {
    kind: Kind;
    part: ServerPart;
    value: Endpoint;
    username: string;
    errors: Errors;
    /** What the server said, wherever it belongs. */
    problem: Problem | null;
    /** What can be done about it. */
    actions?: Snippet;
    /** Signing in happens in the browser, so there is no method to choose. */
    oauth: boolean;
    onchange: (value: Endpoint) => void;
    onusername: (value: string) => void;
    onleave: () => void;
  }
  let { kind, part, value: v, username, errors, problem, actions, oauth, onchange, onusername, onleave }: Props = $props();
  const uid = $props.id();
  type Name = 'host' | 'port' | 'tls' | 'auth';
  const isAbout = (f: Name) => problem?.at === `${part}.${f}`;
  /** Either what is wrong with what was typed, or who says what the server thinks of it. */
  const state = (f: Name) => (isAbout(f) ? { blamedby: uid } : { error: errors[`${part}.${f}`] });

  // A password without encryption is only for this computer, so elsewhere the choice is shown but not offered.
  const local = $derived(isLoopback(v.host));
  const encryption = $derived((['implicit', 'start_tls', 'none'] as const).map((value: TlsMode) =>
    ({ value, label: value === 'none' ? t('connection.noneOnlyOnThisComputer') : tlsNames[value], disabled: value === 'none' && !local && v.tls !== 'none' })));
  const methods: { value: AuthMethod; label: string }[] = [
    { value: 'auto', get label() { return t('connection.automatic'); } }, { value: 'plain', label: 'PLAIN' }, { value: 'login', label: 'LOGIN' },
    { value: 'cram_md5', label: 'CRAM-MD5' }, { value: 'scram_sha1', label: 'SCRAM-SHA-1' }, { value: 'scram_sha256', label: 'SCRAM-SHA-256' },
  ];
</script>

{#snippet blame(fields: Name[])}{#if problem && fields.some(isAbout)}<Blame id={uid} {problem} {actions} />{/if}{/snippet}

<div class="host">
  <Field label={t('connection.server')} inputmode="url" value={v.host} placeholder="{kind === 'smtp' ? 'smtp' : kind === 'pop3' ? 'pop' : 'imap'}.example.com" {...state('host')} onchange={(host) => onchange({ ...v, host })} {onleave} />
  <Field label={t('connection.port')} inputmode="numeric" value={v.port} {...state('port')} onchange={(port) => onchange({ ...v, port })} {onleave} />
</div>
{@render blame(['host', 'port'])}
<div class="pair">
  <SelectField label={t('connection.encryption')} value={v.tls} options={encryption} {...state('tls')} hint={portHint(kind, v)} onchange={(tls) => onchange(withTls(kind, v, tls))} />
  {#if !oauth}<SelectField label={t('connection.authentication')} value={v.auth} options={methods} {...state('auth')} onchange={(auth) => onchange({ ...v, auth })} />{/if}
</div>
{@render blame(['tls', 'auth'])}
<Field label={t('common.userName')} value={username} autocomplete="username" error={errors[`${part}.username`]} hint={kind === 'smtp' && !username.trim() ? t('connection.withoutOneMailIsSentWithout') : null} onchange={onusername} />

<style>
  .host { display: grid; grid-template-columns: minmax(0, 1fr) 108px; gap: 12px; }
  .pair { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
</style>
