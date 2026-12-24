// One line about the connections of all accounts together. Quiet when all is well, and specific when
// something needs the user.
import { t } from '$lib/i18n/i18n.svelte';
import type { IconName } from '$lib/components/icons.gen';
import type { ApiError, SyncStatus } from '$lib/ipc/client';
import { PROTON, isDown } from './bridge';
import { ago } from './format';

export interface Line {
  icon: IconName;
  text: string;
  tone?: 'warn' | 'error';
  spin?: boolean;
  /** From 0 to 1, while older mail is downloaded. */
  progress?: number;
  /** What a click does: put this account right, ask the servers at once, or say what damage means. */
  action?: { label: string; to: 'accounts' | 'sync' | 'damage'; account?: number };
}
/**
 * `announces`: the server says so when something is new. How long ago it was asked means nothing then.
 * `program`: what stands between here and the server, on this computer (`programOf`).
 */
export interface Connected { name: string; status: SyncStatus | undefined; announces?: boolean; program?: string | null }

/** Passes by itself, as the engine sees it. */
export const passing = (e: ApiError): boolean => e.kind === 'network' || e.kind === 'timeout' || e.kind === 'rate_limited';
/** Nothing improves until the user has done something about the account. */
export const needsUser = (e: ApiError): boolean => e.kind === 'auth' || e.kind === 'certificate' || e.kind === 'tls_required';

/** Trying again proves nothing yet: until it has worked, what was wrong still is. Otherwise the line would flicker at every attempt. */
function trouble(s: SyncStatus | undefined): 'offline' | 'busy' | 'error' | null {
  if (!s || (s.state !== 'offline' && s.state !== 'error' && !(s.state === 'connecting' && s.error))) return null;
  // Nothing has been tried yet.
  if (!s.error) return s.state === 'offline' ? 'offline' : null;
  if (s.error.kind === 'rate_limited') return 'busy';
  return passing(s.error) ? 'offline' : 'error';
}

/** Whether the server is being asked what is new. Older mail that arrives behind that is no part of the answer. */
export const asks = (s: SyncStatus | undefined): boolean => s?.state === 'connecting' || s?.state === 'syncing';

/** Parts of the database cannot be read any more. The store says it in these words (`is_damage` in crates/store); with everything
 * else that is wrong with the disk, the mail is whole. */
export const isDamage = (e: ApiError): boolean => e.kind === 'storage' && e.message === 'The local database is damaged';
export const damaged: Line = { icon: 'warning', tone: 'error', get text() { return t('sync.someOfTheMailOnThis'); }, action: { get label() { return t('sync.whatNow'); }, to: 'damage' } };

/** Whether the server answers, as far as anybody knows. */
export const reachable = (s: SyncStatus | undefined): boolean => s !== undefined && trouble(s) === null;

/** `busy`: the user has just asked for it. */
export function lineOf(all: readonly Connected[], busy = false, now = Date.now()): Line {
  const retry = { label: t('sync.retry'), to: 'sync' } as const;
  const failed = all.find((x) => trouble(x.status) === 'error');
  if (failed) {
    const error = failed.status!.error!;
    const { kind, message } = error;
    const fix = { label: t('sync.fix'), to: 'accounts', account: failed.status!.account_id } as const;
    if (kind === 'auth') return { icon: 'key', tone: 'error', text: t('sync.signInToNameAgain', { name: failed.name }), action: fix };
    if (isDamage(error)) return damaged;
    // That is not about the account, and the others have it as well.
    if (kind === 'storage') return { icon: 'warning', tone: 'error', text: t('sync.whyNothingNewCanBeStored', { why: message }), action: retry };
    if (kind === 'certificate' || kind === 'tls_required') return { icon: 'shieldoff', tone: 'error', text: t('sync.nameTheConnectionIsNotSecure', { name: failed.name }), action: fix };
    return { icon: 'warning', tone: 'warn', text: `${failed.name}: ${message}`, action: retry };
  }
  const off = all.filter((x) => trouble(x.status) !== null);
  if (off.length > 0) {
    const [first] = off;
    const program = off.every((x) => x.program === first!.program && isDown(x.status?.error)) ? first!.program : null;
    const text = program ? (program === PROTON ? t('sync.protonMailBridgeIsNotRunning') : t('sync.theProgramThatYourMailGoes'))
      : off.length === all.length && (all.length > 1 || trouble(first!.status) === 'offline') ? t('sync.offlineChangesAreSentLater')
        : off.length > 1 ? t('sync.countOfTotalAccountsAreOffline', { count: off.length, total: all.length })
          : trouble(first!.status) === 'busy' ? t('sync.theServerOfNameIsBusy', { name: first!.name }) : t('sync.nameIsOfflineChangesAreSent', { name: first!.name });
    return { icon: 'offline', tone: 'warn', text, action: retry };
  }
  const loading = all.flatMap(({ status: s }) => (s?.state === 'backfilling' && s.total ? [{ done: s.done ?? 0, total: s.total }] : []));
  if (loading.length > 0) {
    const [done, total] = [loading.reduce((n, x) => n + x.done, 0), loading.reduce((n, x) => n + x.total, 0)];
    return { icon: 'download', text: t('sync.olderMailCountOfTotal', { count: done, total }), progress: done / total };
  }
  if (busy || all.some((x) => x.status && x.status.state !== 'idle')) return { icon: 'refresh', text: t('sync.syncing'), spin: true };
  const last = Math.min(...all.map((x) => (x.announces ? null : x.status?.last_sync) ?? Infinity));
  return { icon: 'refresh', text: Number.isFinite(last) ? t('sync.upToDateAgo', { ago: ago(last, now) || t('sync.longAgo') }) : t('sync.upToDate'), action: { label: t('sync.syncNow'), to: 'sync' } };
}
