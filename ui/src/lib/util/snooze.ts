// Suggested times for snoozing and for sending later. Local time; pure, for the sake of testing.
import { t } from '$lib/i18n/i18n.svelte';
import { fmt } from './format';

export interface Suggestion { label: string; at: number; hint: string }

const at = (d: Date, days: number, hour: number) => new Date(d.getFullYear(), d.getMonth(), d.getDate() + days, hour);
const daysUntil = (d: Date, weekday: number) => ((weekday - d.getDay() + 7) % 7 || 7);

export function suggestions(nowMs: number, purpose: 'snooze' | 'send'): Suggestion[] {
  const now = new Date(nowMs);
  const out: [string, Date][] = [];
  const morning = 8;
  if (purpose === 'snooze' && now.getHours() >= 5 && now.getHours() < 17) out.push([t('time.laterToday'), at(now, 0, Math.min(18, now.getHours() + 4))]);
  // After midnight, "tomorrow" means the coming morning to most people. Say so.
  if (now.getHours() < 5) out.push([t('time.thisMorning'), at(now, 0, morning)]);
  out.push([t('time.tomorrowMorning'), at(now, 1, morning)]);
  if (purpose === 'send') out.push([t('time.tomorrowAfternoon'), at(now, 1, 13)]);
  if (purpose === 'snooze' && now.getDay() >= 1 && now.getDay() <= 4) out.push([t('time.thisWeekend'), at(now, daysUntil(now, 6), morning)]);
  if (daysUntil(now, 1) > 1) out.push([now.getDay() === 0 ? t('time.mondayMorning') : t('time.nextWeek'), at(now, daysUntil(now, 1), morning)]);
  const f = fmt({ weekday: 'short', hour: 'numeric', minute: '2-digit' });
  return out.filter(([, d]) => d.getTime() > nowMs + 60_000).map(([label, d]) => ({ label, at: Math.floor(d.getTime() / 1000), hint: f.format(d) }));
}
