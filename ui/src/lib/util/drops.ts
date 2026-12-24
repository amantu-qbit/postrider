// Files dropped on the window. The browser hands over the files themselves, the desktop shell tells
// where they are. Which of the two happens depends on the system, and on some it may be both.

/** Long enough for the other one to speak up, and shorter than dropping the same files again takes. */
export const SOON = 400;

export class Drops {
  #told = -Infinity;
  #timer: ReturnType<typeof setTimeout> | undefined;

  /** The shell knows where they are. That is the better way: the engine reads them itself, however large they are. */
  paths(take: () => void): void {
    clearTimeout(this.#timer);
    this.#told = Date.now();
    take();
  }
  /** The browser has them. `both`: the shell may be about to tell as well, or has just done so. */
  files(take: () => void, both: boolean): void {
    if (!both) return take();
    if (Date.now() - this.#told < SOON) return;
    clearTimeout(this.#timer);
    this.#timer = setTimeout(take, SOON);
  }
}
export const drops = new Drops();
