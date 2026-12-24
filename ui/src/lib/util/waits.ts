// Work that takes long and stands still for a while.
import type { Waits } from '$lib/ipc/client';
import { fmt } from './format';
import { sentence } from './signin';

/** Why nothing moves, for somebody who wonders whether it hangs. It is never a matter of days. */
export function standstill({ why, until }: Waits): string {
  const next = until === null ? 'by itself' : `at ${fmt({ hour: 'numeric', minute: '2-digit' }).format(until * 1000)}`;
  return `${sentence(why.message)} It goes on ${next}.`;
}
