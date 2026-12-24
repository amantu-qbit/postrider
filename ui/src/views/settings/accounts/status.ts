// How an account is doing, in one line, and what helps if something is wrong.
import type { IconName } from '$lib/components/icons.gen';
import type { Account, ApiError, SyncStatus } from '$lib/ipc/client';
import { isDown, programOf } from '$lib/util/bridge';
import { ago, count } from '$lib/util/format';
import { secrets } from '$lib/util/signin';
import { passing } from '$lib/util/syncline';

/** What the user can do about a problem. The first one is the most likely to help. */
export type Fix = 'password' | 'browser' | 'certificate' | 'servers' | 'retry' | 'proxy';

export interface State {
  icon: IconName;
  text: string;
  /** How long ago that was found out. It changes by itself, so it is not a part of what is read aloud. */
  when?: string;
  tone?: 'warn' | 'danger';
  spin?: boolean;
  /** From 0 to 1, while older mail is downloaded. */
  progress?: number;
  problem?: { error: ApiError; fixes: Fix[] };
}

/** `proxy`: one is used, so it can be the reason. `sending`: why the server for that refuses us, which nobody notices who only gets mail. */
export function stateOf(account: Account, status: SyncStatus | undefined, now = Date.now(), proxy = false, sending: ApiError | null = null): State {
  if (!account.enabled) return { icon: 'offline', text: 'Off. Its mail is neither shown nor updated.' };
  if (!status) return { icon: 'refresh', text: 'Not checked yet' };
  // Trying again proves nothing yet: until it has worked, what was wrong still is.
  const state = status.state === 'connecting' && status.error ? (passing(status.error) ? 'offline' : 'error') : status.state;
  if (sending && state !== 'offline' && state !== 'error') return { icon: 'warning', text: 'Mail cannot be sent', tone: 'danger', problem: { error: sending, fixes: fixes(account, sending, proxy) } };
  switch (state) {
    case 'offline': {
      const program = isDown(status.error) ? programOf(account) : null;
      if (program) return { icon: 'offline', text: `${program} is not running. New mail comes as soon as you start it.` };
      return { icon: 'offline', text: 'Offline. Continues when there is a connection.' };
    }
    case 'connecting': return { icon: 'refresh', text: 'Connecting…', spin: true };
    case 'syncing': return { icon: 'refresh', text: 'Checking for new mail…', spin: true };
    case 'backfilling': {
      const { done, total } = status;
      if (!total) return { icon: 'download', text: 'Downloading older mail…' };
      return { icon: 'download', text: `Downloading older mail, ${count(done ?? 0)} of ${count(total)}`, progress: Math.min(1, (done ?? 0) / total) };
    }
    case 'idle': {
      // A server that announces changes has nothing new until it says so, however long ago that was.
      const when = status.last_sync === null || account.caps.push ? '' : ago(status.last_sync, now);
      return { icon: 'check', text: 'Up to date', ...(when && { when: `checked ${when}` }) };
    }
    case 'error': {
      const error = status.error ?? { kind: 'internal', message: 'Something went wrong while checking for mail.' } satisfies ApiError;
      return { icon: 'warning', text: title(error), tone: serious(error) ? 'danger' : 'warn', problem: { error, fixes: fixes(account, error, proxy) } };
    }
  }
}

/** Nothing arrives until the user does something. Everything else may pass by itself. */
const serious = (e: ApiError): boolean => e.kind === 'auth' || e.kind === 'certificate' || e.kind === 'tls_required' || e.kind === 'permission';

function title(e: ApiError): string {
  if (e.kind === 'auth') return 'Not signed in';
  if (e.kind === 'certificate' || e.kind === 'tls_required') return 'No secure connection';
  return serious(e) ? 'Not working' : 'Interrupted';
}

function fixes(account: Account, e: ApiError, proxy: boolean): Fix[] {
  // With Microsoft Graph there is no server to choose.
  const servers: Fix[] = account.config.incoming.protocol === 'graph' ? [] : ['servers'];
  switch (e.kind) {
    case 'auth': return [account.config.sign_in.type === 'oauth' ? 'browser' : 'password', ...servers];
    case 'certificate': return e.certificate ? ['certificate', ...servers] : [...servers, 'retry'];
    case 'tls_required': case 'unsupported': return [...servers, 'retry'];
    case 'network': case 'timeout': return ['retry', ...(proxy ? ['proxy' as const] : []), ...servers];
    case 'not_found': case 'protocol': return ['retry', ...servers];
    default: return ['retry'];
  }
}

export function fixName(fix: Fix, account: Account): string {
  return { password: `Enter ${secrets[account.config.sign_in.type]}`, browser: 'Sign in again', certificate: 'Show certificate', servers: 'Check servers', retry: 'Try again', proxy: 'Proxy settings' }[fix];
}
