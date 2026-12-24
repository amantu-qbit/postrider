import { t } from '$lib/i18n/i18n.svelte';
import type { Invite, Message } from '$lib/ipc/client';
import { sameAddress } from './address';
import { fmt } from './format';
import { engine } from '$lib/i18n/engine';
import { visible } from './visible';

/** The engine says it in English. */
const repeats = (recurrence: string): string => visible(engine(recurrence));

export interface When { start: Date; text: string; over: boolean }

/** When an event takes place, in the user's own time. */
export function when(i: Pick<Invite, 'start' | 'end' | 'all_day' | 'recurrence'>, now = Date.now()): When {
  const first = once(i, now);
  // These are the times of the first one. Nothing says which one is the last, so it is never over.
  return i.recurrence ? { ...first, over: false, text: first.start.getTime() <= now ? t('message.eventSince', { recurrence: repeats(i.recurrence), date: first.text }) : t('message.eventFrom', { recurrence: repeats(i.recurrence), date: first.text }) } : first;
}
function once(i: Pick<Invite, 'start' | 'end' | 'all_day'>, now: number): When {
  // Whole days come as midnight UTC. As local midnight they can be shown like any other moment.
  const moment = (ts: number) => {
    const d = new Date(ts * 1000);
    return i.all_day ? new Date(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate()) : d;
  };
  const day = fmt({ weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' });
  const time = fmt({ hour: 'numeric', minute: '2-digit' });
  const start = moment(i.start);
  const end = i.end === null ? null : moment(i.end);
  const sameDay = end === null || start.toDateString() === end.toDateString();
  if (i.all_day) {
    // The last day belongs to the event.
    const last = end ?? start;
    const over = new Date(last.getFullYear(), last.getMonth(), last.getDate() + 1).getTime() <= now;
    return { start, over, text: sameDay ? day.format(start) : t('message.eventSpan', { start: day.format(start), end: day.format(last) }) };
  }
  const over = (end ?? start).getTime() <= now;
  if (end === null) return { start, over, text: `${day.format(start)}, ${time.format(start)}` };
  return { start, over, text: t('message.eventSpan', { start: `${day.format(start)}, ${time.format(start)}`, end: sameDay ? time.format(end) : `${day.format(end)}, ${time.format(end)}` }) };
}

const isA = (i: Invite, ...methods: string[]) => methods.includes(i.method.toUpperCase());
/** Anybody can write about somebody else's event. */
const byOrganizer = (m: Message, by: Invite['organizer']) =>
  by !== null && [m.from, ...m.also_from].some((a) => sameAddress(a.email, by.email)) && !m.warnings.some((w) => w.type === 'forged_sender');

/**
 * What the organiser of an event has written about it after they invited to it with this message: that it is at another
 * time, or called off. Whoever answers has to answer that. `messages`: the whole conversation, oldest first.
 */
export function laterWord(m: Message, messages: readonly Message[]): Message | null {
  const { invite } = m;
  if (!invite?.uid || !isA(invite, 'REQUEST')) return null;
  const after = messages.slice(messages.indexOf(m) + 1);
  return after.findLast((x) => x.invite?.uid === invite.uid && isA(x.invite, 'REQUEST', 'CANCEL') && byOrganizer(x, invite.organizer)) ?? null;
}
