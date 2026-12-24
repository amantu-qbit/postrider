// Messages that came attached to others and are open for reading. Each lies on top of the one it came with.
import type { AttachedMessage, Attachment } from '$lib/ipc/client';

/** One of them, and the file it is in. */
export interface Enclosed { message: AttachedMessage; file: Pick<Attachment, 'message_id' | 'part'> }

class Attached {
  open = $state.raw<readonly Enclosed[]>([]);

  show(message: AttachedMessage, { message_id, part }: Enclosed['file']): void {
    // Asked for twice, it is still one.
    if (!this.open.some((e) => e.message.id === message.id)) this.open = [...this.open, { message, file: { message_id, part } }];
  }
  /** Closes it, with whatever was opened from it. */
  close(id: number): void {
    const at = this.open.findIndex((e) => e.message.id === id);
    if (at >= 0) this.open = this.open.slice(0, at);
  }
  clear(): void {
    this.open = [];
  }
}
export const attached = new Attached();
