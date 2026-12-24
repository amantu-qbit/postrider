// The only way the UI talks to the engine. Three transports, one typed surface.
import type { ApiError, AppEvent, Methods } from './api.gen';

export type * from './api.gen';
export type Method = keyof Methods;
export type Req<M extends Method> = Methods[M]['req'];
export type Res<M extends Method> = Methods[M]['res'];

export interface Transport {
  call(method: Method, params: unknown): Promise<unknown>;
  listen(handler: (event: AppEvent) => void): Promise<void>;
  /** Things only the desktop shell can do. */
  shell: Shell;
}

/**
 * Saves what is being written. The window closes when the promise is settled, unless with `false`, and
 * after 1.5 s in any case. Call `stay` before asking the user something or waiting for more than the
 * disk: it lifts that limit, except at the end of the session, and brings the window to the front.
 * Users who do not want to wait ask again, and then this is called once more.
 */
export type Closing = (stay: () => void) => Promise<boolean | void>;

export interface Shell {
  /** Let the user choose files. The paths returned are the only ones the engine will read. */
  pickFiles(options: { title: string; multiple: boolean; extensions?: string[] }): Promise<string[]>;
  pickFolder(title: string): Promise<string | null>;
  /** Where to write a file that does not exist yet. */
  pickSave(options: { title: string; name: string }): Promise<string | null>;
  /** Files dropped onto the window from outside. Not used where the browser delivers File objects. */
  onFileDrop?(handler: (paths: string[], x: number, y: number) => void): void;
  /**
   * Called by the view that shows mail when it appears, which also releases the events that only it can
   * follow.
   */
  onClosing?(handler: Closing): void;
  /** The user has locked the screen, and the store follows in 1.5 s. Called by the view that shows mail. */
  onLeaving?(handler: () => void): void;
  /** "Copy link" in the context menu of a message. The frame only knows internal addresses. */
  onCopyLink?(resolve: (href: string) => string | null): void;
  /** Number shown on the dock or taskbar icon. */
  setBadge(count: number): void;
  /** Somebody is at the keyboard. Puts off automatic locking, which the engine does. */
  active(): void;
  /** Shows everything in this size, in percent. Answers with the size it has, also if no other is asked for. A browser has a zoom of its own. */
  zoom?(percent?: number): Promise<number>;
  /** Loads the page in a new process. A page that is only loaded again leaves the old one in memory for a long time. */
  renew?(): void;
  /** `null` where the window has the system's own title bar. */
}

/** Every rejected call rejects with this. */
export class RpcError extends Error implements ApiError {
  readonly kind: ApiError['kind'];
  /** The server's own words. Shown on request, never logged. */
  readonly detail?: string;
  readonly certificate?: ApiError['certificate'];
  /** Which of the account's servers it is about. */
  readonly server?: ApiError['server'];
  constructor(e: ApiError) {
    super(e.message);
    this.kind = e.kind;
    this.detail = e.detail;
    this.certificate = e.certificate;
    this.server = e.server;
  }
  static from(e: unknown): RpcError {
    if (e instanceof RpcError) return e;
    if (e && typeof e === 'object' && 'kind' in e && 'message' in e) return new RpcError(e as ApiError);
    return new RpcError({ kind: 'internal', message: e instanceof Error ? e.message : String(e) });
  }
}

/**
 * A click on a notification or a `mailto:` link opens the window and asks for something at once, while
 * the interface is still loading or locked. This keeps such events until there is a view for them.
 */
export function untilShown(handler: (event: AppEvent) => void): { pass(event: AppEvent): void; shown(): void } {
  let waiting: AppEvent[] | null = [];
  return {
    pass(event) {
      if (event.type === 'locked') waiting ??= [];
      if (waiting && (event.type === 'open_thread' || event.type === 'open_event' || event.type === 'open_composer' || event.type === 'follow_link')) waiting.push(event);
      else handler(event);
    },
    /** The view listens as soon as it is mounted, which is right after this. */
    shown: () => void setTimeout(() => {
      const late = waiting ?? [];
      waiting = null;
      late.forEach(handler);
    }),
  };
}

let transport: Transport | undefined;
let failed: ((e: RpcError) => void) | undefined;

/** `onfailed` hears of every call that is refused, whoever has made it. */
export async function connect(onEvent: (e: AppEvent) => void, onfailed?: (e: RpcError) => void): Promise<Transport> {
  failed = onfailed;
  if (__DEMO__) transport = (await import('./demo/transport')).demo();
  else if ('__TAURI_INTERNALS__' in window) transport = (await import('./tauri')).tauri();
  else transport = (await import('./bridge')).bridge();
  await transport.listen(onEvent);
  return transport;
}

export async function rpc<M extends Method>(
  method: M,
  ...params: Record<string, never> extends Req<M> ? [Req<M>?] : [Req<M>]
): Promise<Res<M>> {
  if (!transport) throw new RpcError({ kind: 'internal', message: 'not connected' });
  try {
    return (await transport.call(method, params[0] ?? {})) as Res<M>;
  } catch (e) {
    const error = RpcError.from(e);
    failed?.(error);
    throw error;
  }
}

/** Starts over, so that nothing of what was on the screen can be found any more. */
export function startAnew(): void {
  const { renew } = shell();
  if (renew) renew();
  else location.reload();
}

export function shell(): Shell {
  if (!transport) throw new Error('not connected');
  return transport.shell;
}
