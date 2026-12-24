// Files on their way into a message. One after the other: ten large ones at once would only be in
// each other's way, and in memory.
import { rpc, RpcError, shell, type AttachSource, type DraftAttachment } from '$lib/ipc/client';
import { usedPictures } from '$lib/util/pictures';
import { fileSize, plural } from '$lib/util/format';
import { sentence } from '$lib/util/signin';
import type { OpenDraft } from './draft.svelte';

export interface Upload {
  readonly key: number;
  readonly name: string;
  /** Not known for a file the engine reads itself. */
  readonly size: number | null;
  /** It goes into the text instead of the list. */
  readonly inline: boolean;
  /** From 0 to 1, or `null` while there is nothing to measure. */
  progress: number | null;
  error: string | null;
}
type Load = (progress: (part: number) => void) => Promise<AttachSource>;
/** Says where a picture goes in the text, which it does before it counts as arrived. */
type Placed = (a: DraftAttachment) => void | Promise<void>;
/** `lost`: the user gave up on it, and it is still in the text. `stop` lets the next one begin without it. */
interface Job { upload: Upload; load: Load; placed?: Placed; lost?: () => void; stop: () => void; stopped: Promise<void> }

/** Hardly any server takes more. The whole file has to go through the memory of the window, several times over. */
export const TOO_LARGE = 50_000_000;

/** Reads a file without holding up the window: the browser does it in the background. */
function readFile(file: File, progress: (part: number) => void): Promise<AttachSource> {
  return new Promise((resolve, reject) => {
    // A file chosen in the dialog of the desktop is read by the engine, which asks the server.
    if (file.size > TOO_LARGE) return reject(new RpcError({ kind: 'quota', message: `Larger than ${fileSize(TOO_LARGE)}, which is too much for ${shell().onFileDrop ? 'dropping or pasting. Attach it with the paperclip' : 'most mail servers. Share it in another way and send a link'}.` }));
    const r = new FileReader();
    r.onprogress = (e) => { if (e.lengthComputable) progress(e.loaded / e.total); };
    r.onload = () => {
      const url = r.result as string;
      resolve({ type: 'bytes', name: file.name || 'file', mime: file.type || 'application/octet-stream', base64: url.slice(url.indexOf(',') + 1) });
    };
    r.onerror = () => reject(new RpcError({ kind: 'invalid', message: 'This is a folder or cannot be read. Pack a folder into a ZIP file first.' }));
    r.readAsDataURL(file);
  });
}

export class Files {
  uploads = $state<Upload[]>([]);
  readonly busy = $derived(this.uploads.filter((u) => u.error === null).length);
  readonly failed = $derived(this.uploads.filter((u) => u.error !== null));
  /** What to do about those. */
  readonly problem = $derived(this.failed.length === 1 ? `“${this.failed[0]!.name}” is not attached. Try again or remove it.` : `${plural(this.failed.length, 'file')} are not attached. Try again or remove them.`);
  readonly total = $derived.by(() => this.#entry.draft.attachments.reduce((n, a) => n + a.size, 0));
  /** What is listed: everything but the pictures that have their place in the text. */
  readonly listed = $derived.by(() => this.#entry.draft.attachments.filter((a) => a.content_id === null || !this.#entry.pictures.has(a.content_id)));

  #entry: OpenDraft;
  #call: typeof rpc;
  #jobs = new Map<number, Job>();
  #line: Promise<void> = Promise.resolve();
  /** Files being taken out. Each says whether it worked. */
  readonly #removals = new Set<Promise<boolean>>();
  /** Whoever waits until nothing is on its way any more. */
  #waiting: (() => void)[] = [];
  #seq = 0;

  constructor(entry: OpenDraft, call: typeof rpc) {
    this.#entry = entry;
    this.#call = call;
  }

  /** With `placed` it is a picture for the text, and that says where it goes. */
  add(files: Iterable<File>, placed?: Placed): void {
    for (const file of files) this.#enqueue(file.name || 'file', file.size, (progress) => readFile(file, progress), placed);
  }
  addPaths(paths: readonly string[], placed?: Placed): void {
    for (const path of paths) this.#enqueue(path.split(/[\\/]/).pop() || path, null, () => Promise.resolve({ type: 'path', path }), placed);
  }
  /** What a page had written into its text instead of a file. */
  addData(name: string, mime: string, base64: string, placed: Placed, lost: () => void): void {
    this.#enqueue(name, Math.floor(base64.length * 0.75), () => Promise.resolve({ type: 'bytes', name, mime, base64 }), placed, lost);
  }
  /** From a message that is here already. */
  addPart(name: string, message_id: number, part: string, placed?: Placed, lost?: () => void): void {
    this.#enqueue(name, null, () => Promise.resolve({ type: 'part', message_id, part }), placed, lost);
  }

  #enqueue(name: string, size: number | null, load: Load, placed?: Placed, lost?: () => void): void {
    const upload: Upload = { key: ++this.#seq, name, size, inline: placed !== undefined, progress: null, error: null };
    let stop = () => {};
    const stopped = new Promise<void>((done) => (stop = done));
    this.#jobs.set(upload.key, { upload, load, placed, lost, stop, stopped });
    this.uploads.push(upload);
    this.#run(upload.key);
  }
  #run(key: number): void {
    this.#line = this.#line.then(() => {
      const job = this.#jobs.get(key);
      const shown = this.uploads.find((u) => u.key === key);
      return job && shown ? Promise.race([this.#bring(job, shown), job.stopped]) : undefined;
    });
  }
  async #bring(job: Job, shown: Upload): Promise<void> {
    const there = () => this.#jobs.has(shown.key);
    try {
      const source = await job.load((part) => (shown.progress = part));
      if (!there()) return;
      shown.progress = null;
      const a = await this.#call('drafts.attach', { draft_id: this.#entry.draft.id, source, inline: job.placed !== undefined });
      // Taken back while it was on its way.
      if (!there()) return void this.#call('drafts.detach', { draft_id: this.#entry.draft.id, attachment_id: a.id }).catch(() => {});
      this.#entry.attached(a);
      await job.placed?.(a);
      this.#clear(shown.key);
    } catch (e) {
      shown.error = sentence(RpcError.from(e).message);
      shown.progress = null;
      this.#tell();
    }
  }
  retry(key: number): void {
    const u = this.uploads.find((x) => x.key === key);
    if (!u) return;
    u.error = null;
    this.#run(key);
  }
  /** Stops waiting for it, or clears it away after it failed. */
  dismiss(key: number): void {
    this.#jobs.get(key)?.lost?.();
    this.#clear(key);
  }
  #clear(key: number): void {
    this.#jobs.get(key)?.stop();
    this.#jobs.delete(key);
    this.uploads = this.uploads.filter((u) => u.key !== key);
    if (this.#entry.complaint?.at === 'files' && this.failed.length === 0) this.#entry.complaint = null;
    this.#tell();
  }
  #tell(): void {
    if (this.busy === 0) for (const done of this.#waiting.splice(0)) done();
  }
  remove(a: DraftAttachment): Promise<void> {
    const work = this.#detach(a);
    const out = work.then(() => true, () => false);
    this.#removals.add(out);
    void out.then(() => this.#removals.delete(out));
    return work;
  }
  async #detach(a: DraftAttachment): Promise<void> {
    const draft = this.#entry.draft;
    this.#entry.change({ attachments: draft.attachments.filter((x) => x.id !== a.id) });
    try {
      await this.#call('drafts.detach', { draft_id: draft.id, attachment_id: a.id });
    } catch (e) {
      if (RpcError.from(e).kind === 'not_found') return;
      this.#entry.change({ attachments: [...this.#entry.draft.attachments, a] });
      throw e;
    }
  }
  /**
   * When nothing is on its way any more, whether it arrived or not. Resolves with whether everything
   * that was taken out meanwhile is out: the engine would send what it still has.
   */
  async settled(): Promise<boolean> {
    let out = true;
    for (;;) {
      if (this.busy > 0) await new Promise<void>((done) => this.#waiting.push(done));
      else if (this.#removals.size > 0) out = (await Promise.all(this.#removals)).every(Boolean) && out;
      else return out;
    }
  }
  /** Pictures that were deleted from the text would be sent without anybody seeing them. Resolves with whether none is left. */
  async tidy(): Promise<boolean> {
    const { attachments, html, quote_html } = this.#entry.read();
    const used = usedPictures(html + (quote_html ?? ''));
    let out = true;
    for (const a of attachments) if (a.content_id !== null && this.#entry.pictures.has(a.content_id) && !used.has(a.content_id)) await this.remove(a).catch(() => (out = false));
    return out;
  }
}
