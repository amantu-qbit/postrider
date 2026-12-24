// What keys and other pages can ask of the calendar. The calendar itself is only loaded when it is opened, and puts
// its answers in here; what was asked for before that waits.
import type { EventRef } from '$lib/ipc/client';
import type { Mode } from '$lib/util/calendar';
import { router } from './router.svelte';

export interface CalendarHandle {
  create(): void;
  today(): void;
  turn(by: 1 | -1): void;
  show(mode: Mode): void;
  search(): void;
  escape(): void;
}

class CalendarKeys {
  handle = $state.raw<CalendarHandle | null>(null);
  /** An event that is to be opened: from a notification, or from an invitation. The calendar takes it from here. */
  wanted = $state.raw<EventRef | null>(null);

  open(event: EventRef): void {
    this.wanted = event;
    if (router.route.page !== 'calendar') router.openCalendar();
  }
}
export const calendar = new CalendarKeys();
