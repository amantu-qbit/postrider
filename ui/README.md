# The interface

Svelte 5 (runes) and TypeScript, no UI framework and no state library. It runs in the system's
webview, talks to the engine through one typed channel, and holds nothing the engine does not already
have. What the engine promises is in [`docs/ARCHITECTURE.md`](../docs/ARCHITECTURE.md); what each
method and field means is in the comments of `src/lib/ipc/api.gen.ts`, generated from `crates/types`.

```bash
npm ci
npx vite --mode demo          # http://127.0.0.1:5173, simulated engine, no account needed
npm run check                 # texts and types; warnings are errors
npm test                      # units, in jsdom
PORT=5173 npm run e2e         # the demo in Chromium; starts its own server if none runs on PORT
SLOW=1 PORT=5173 npm run e2e  # the same with an engine that answers late, see "The demo engine"
PATIENT=1 …                   # with either of them: six times the patience, on a computer that is busy
npm run gen                   # after a change in crates/types
npm run i18n:engine           # after a change of what the engine or the desktop program says
npm run icons                 # after a change in scripts/icons.mjs
```

## Where things are

| Path | What |
| --- | --- |
| `src/App.svelte`, `src/views/` | Whole screens. Everything but the list is loaded when first needed. |
| `src/lib/components/` | Parts. `Icon`, `IconButton`, `Popover`, `Notice`, `SecretField`, `LabelChip` are the building blocks. |
| `src/lib/components/form/` | `Section`, `Setting`, `Toggle`, `Select`, `Choices` for settings that take effect at once: see `views/settings/General.svelte`. `Form` in a page and `FormDialog` on top of it, with `Field`, `SelectField`, `RichField`, `Colors` and `Radios` inside, for input that is saved as a whole: see `views/settings/security/`. Every one of these fields stands in a `Frame`: its label, and below it what is wrong or good to know. `Failure` for what went wrong in a form, `Empty` for a page without anything on it, `SearchField` above a long list, `Sortable` for one whose order matters, `Progress` for how far something is. |
| `src/lib/components/account/` | What adding an account and changing one have in common, so that both use the same words: `ServerForm` for the connection (its defaults and checks are in `util/servers.ts`), `ClientFields` for a registration of one's own with a provider (`util/clients.ts`), `CertificateView` for a certificate that proves nothing (`util/certificate.ts`), `Refusal` and `Reasons` for what a server said (`util/signin.ts`), `Password` and `SendingPassword`, `InBrowser` while the user signs in at the provider's page, `ProxyDialog`, which tries a proxy before it is used, `Waiting`, and `Careful` for a button that a double click must not press. |
| `src/views/CalendarView.svelte`, `src/lib/components/calendar/` | The calendar, loaded when it is first opened. `state/calendar.svelte.ts` holds what it shows and what is being done, `util/calendar.ts` where things go on the screen. |
| `src/views/setup/` | Adding an account, one component per step. `state/setup.svelte.ts` decides which one is shown, `AddAccount.svelte` is the frame. What must never happen to a password on the way is in `state/setup.walk.test.ts`, which tries it in any order; `WALK=17 npx vitest run setup.walk` repeats one attempt. |
| `src/lib/components/compose/` | The parts of `Composer.svelte`. `state/draft.svelte.ts` holds one message being written, and what it takes that nothing of it gets lost. |
| `src/lib/state/` | One small class or module per concern, exported as a single instance. |
| `src/lib/util/` | Pure functions, each with a test next to it. |
| `src/lib/i18n/` | Every text, one file per language, and `t()`. [`docs/TRANSLATING.md`](../docs/TRANSLATING.md) says how to write and translate them. |
| `src/lib/ipc/` | `rpc(method, params)`, the generated types, and three transports: Tauri, the test bridge, the demo. |
| `src/lib/ipc/demo/` | An engine in memory. Only in builds with `--mode demo`. |
| `e2e/` | Browser tests against the demo. |
| `e2e/real/` | The same with the real engine and real servers, see "With real servers". |
| `scripts/notices.ts` | Collects the licences of all packages and crates in every build, for the page *About*. The build fails if one is missing, or if `cargo metadata` does not run. |

State that already exists, so that it is not built twice:

* `app`: settings, accounts, mailboxes, sync status, outbox, tab counts; `app.save({…})` changes
  settings, `app.on(event => …)` hears every engine event and returns the way to stop.
* `list`, `selection`, `cursor`, `conversation`: what is shown, chosen and read. Rows are told apart by
  `list.key(row)`, because two messages of one conversation can wait to be sent. `cursor` stays with its
  conversation when others come and go, and `conversation.handle` is what the keys do in the open one.
* `nameOf(mailbox)` is what a mailbox is called everywhere; servers call the inbox `INBOX`. `called(who)` in
  `util/visible.ts` is the same for people, without characters that turn a name around.
* `act(action, target?)` does something to conversations and offers to undo it. For everything else there is
  `state/undo.ts`: `begin()` before the first call, then `report(text, tokens)` for what returns undo tokens or
  `offer(text, back, undone)` for what is taken back by another call, and `end()` in any case;
  `offerUndo(work, text, back, undone)` is all of it for a single call. The keys for undo go back step by step and
  begin with what was *begun* last, also before the engine has answered; as long as it has not, pressing them again
  means the same. `beyondUndo()` keeps them from what is older than something that cannot be undone.
* `composers.start(from, place)` / `composers.show(draft, place)`: open a message for writing.
* `toasts.show`, `toasts.error(e)`, `attempt(promise)` for work nobody waits for; `{@attach toasts.keepOff(…)}` on
  what they should not cover;
  `dialogs.confirm`, `dialogs.ask`, `dialogs.tell`; `floating.openMenu`, `floating.openPicker`.
* `loaded(ask, …events)`: what only one page needs, fetched again when an event says it has changed.
  `LoadError` says so if that fails.
* `holdWhile(() => dirty)`: nobody leaves the page with unsaved input without being asked. For a `Form`
  in a page; a `FormDialog` does it by itself.
* `router.settings(tab)`, `router.openView(view)`, `router.openThread(id)`; `backToMail()` in `nav.ts` goes to
  where the user was before the settings. The address of a search holds a number, not what was searched for.
* `new BrowserSignIn()`: signing in at the provider's page, for a new account or once more for an old one.
* `new Connection(account, …)`: other servers, another password or a new permission for an account that exists.
  `Setup` is the same for a new one.
* `ContactList`: a list of any length that knows how long it is and asks only for the pages that are looked at.
* `exporting`, `importing`, `applying`, `leaving`: work that takes minutes and goes on when its page is left. The
  page asks them what is running when it is opened again. `exporting.start(account, mailbox | null)` asks for a folder
  and writes mail into it, `importing.into(mailbox)` asks for files and puts their mail into it.
* `parse` and `build` in `util/query.ts` turn a search into the fields of a form and back, and leave alone what no field
  is for. The form, the chips below a search and the filters use them, and `util/when.ts` for the periods.
* `explain(error, config)` in `util/signin.ts`: why a server refused, in plain words, and next to which field.
  `sentence(error.message)` where the engine's message stands between other sentences: it has no full stop.
* `commands.ts`: every keyboard shortcut. The key handler, the palette and the help read this list.
  Those that only count inside a message are in `writing.ts`.
* `shell()`: pickers for files, folders and new files, the badge.

## Rules

* **Nothing pretends.** A control that cannot do anything now is not shown, or is disabled and says
  why. "Nothing here" is only said when that is known (`Coverage`). "Sent" means the server has it.
* **Every call can fail.** Show what went wrong in our words, the server's own words behind *Details*
  (`error.detail`), keep what the user typed, and offer the next step. Fields report their own errors
  next to themselves; toasts are for things that happened elsewhere.
* **Undo beats asking.** Ask first only for what cannot be undone, and then say what will be lost.
* **Mail is hostile.** Its HTML is only ever shown in `BodyFrame`, never inserted into the page. The
  one exception is the editor (`RichText`), whose content goes through `util/sanitize.ts` on its way
  in. No `{@html}` with anything that came from a message, a server or a file.
* **Passphrases and passwords** live in the field and the request, nowhere else: not in stores, URLs,
  logs or `localStorage`. The field is cleared when the request succeeded.
* **A double click is one click.** Many people double click everything. The second half must not archive the
  conversation that has moved up, close the question that has just opened, or press what was behind a menu: `onlyMeant`
  in `util/events.ts` sees to that for the whole window. It ignores the second half when it lands on something else than
  the first, or on the same button in another state: a star that has just been given stays. Buttons that are pressed
  again and again say so with `data-steps`. Where nothing on the screen shows that the first half did something, `once()`
  or `Form` ignore the second one: a file is opened once.
* **Names can lie.** Characters that cannot be seen can turn a name around, or make two look the same. Where a name
  says whom to trust (keys, certificates), it goes through `visible()` from `util/visible.ts`.
* **Keyboard first.** Everything can be reached and done without a mouse, focus is visible, goes into
  what opens and returns when it closes, also when the button it came from is gone by then
  (`util/focus.ts`). `{@attach modal}` on a `<dialog>` does that, and keeps whatever has the
  focus in sight. The browser puts everything outside of an open dialog out of reach, so what floats over the page
  goes into the `topmost()` one: `Popover` and the toasts do. Menus, tabs, dialogs and listboxes have their ARIA roles.
* **Two themes, three densities, 720 px to 4K.** Colours come from the tokens in `app.css`, never as
  literals, except colours that belong to the user (labels, accounts). Contrast at least 4.5 : 1, and 3 : 1 for
  signs and for the line around a field (`--line-3`); `src/colours.test.ts` checks every pair that is used.
  The contrast themes of Windows take all backgrounds away: what is told by one alone needs a line there
  (`forced-colors` in `app.css`).
* **Quiet.** One accent, system fonts, no decoration, movement only to explain where something went.
  Sentences in the interface are short, plain and exact, in sentence case, without exclamation marks.
* **Small.** Think twice before adding a dependency. Load heavy parts with `import()`. A row, a chip
  or an icon exists hundreds of times: no effects, no observers, no per-item listeners in them.

## Svelte habits

* `$state.raw` for what arrives from the engine and is replaced as a whole; `$state` for forms.
* `class={[…]}` and `{@attach fn}` instead of `class:` and `use:`; `{const x = $derived(…)}` in markup.
* `$effect` only to reach outside Svelte. What follows from other state is `$derived`.
* A field that shows a saved value and can be typed into takes two steps: `const saved = $derived(a.name);
  let typed = $derived(saved)`. The engine often sends the same data in a new object, and in one step
  that would throw away what is being typed.
* A property reads the state of the parent each time. After `onclose()` or an `await` it can be `null` already, so
  take what is still needed into a constant before: `const who = contact`.
* Never call a variable `state` in a component that uses `$state`.
* White space at the start and end of an element is dropped: write `{', '}` where it matters.
* `import type` for types; no `any`; `noUncheckedIndexedAccess` is on, so handle `undefined`.

## The demo engine

It keeps to the contract: revisions, conflicts, conversations for unsent mail, undo tokens, errors.
Address parameters: `?empty` first start without accounts, `?full` years of use (ten thousand contacts,
folders in folders, keys, filters), `?odd` on top of the inbox lies mail that is difficult to show or was
written to deceive (see `demo/odd.ts`), `?still` nothing happens by itself,
`?store=locked|needs_passphrase|key_missing|damaged` (the passphrase is `demo`), `?shell` files are
chosen in dialogs of the shell and not of the browser, `?slow` answers come late.

**The real engine tells what has changed while a call still runs.** Its answer comes later, perhaps after
that of another call, and describes how things were when it was written. Without `?slow` the demo answers
at once and tells afterwards, which forgives a lot: a page that shows an answer that is older than the
last event, a flag that an event resets before it is set, input that is overwritten. With `?slow` events
come first and every answer 150 ms after them. `SLOW=1` does that for all browser tests, and in unit
tests it is always so: `await connect(…)` gives them the demo engine, and `rpc` and everything in
`state/` then work with it.

`window.demo` plays the rest of the world:

```js
demo.fail('drafts.save', { kind: 'network', message: 'No connection.' }, 2) // the next two calls fail
demo.answer('accounts.discover', { provider: 'x', candidates: [] })         // what the next call returns
demo.hold('drafts.attach')                 // no answers any more, until demo.release('drafts.attach')
demo.slow('drafts.save', 2000)             // this takes two seconds from now on; 0: as before
demo.delivery('failed', 'sent')            // what happens to the next messages: also waiting, uncertain, rejected
demo.draftElsewhere(id, { subject: 'x' })  // edited on another device; null: deleted there
demo.draftLeft('Tides', '<p>Text</p>')     // another device has left a draft on the server
demo.receive('Saturday?', 'New text')      // mail arrives; from whom and to whom can follow
demo.join('Saturday?', 'Boots')            // two conversations have become one
demo.texts('Saturday?', false)             // its texts are not on this device; true: they have come
demo.crowd(100_000)                        // so many conversations more in every list, to scroll through
demo.ask('rules.save', { … })              // another window of the app asks for something; the answer comes back
demo.status({ state: 'offline' })          // of all accounts, or of one: demo.status({…}, 2)
demo.stored({ account: { id: 2, … } })     // an account or settings that are different from the start: POP3, OAuth
demo.coverage('partial')                   // the server may have more than is shown
demo.browser()                             // the user is done in the browser; with an error: it did not work
demo.settings({ undo_send_secs: 0 })       // as if changed in the settings
demo.choose('/home/robin/robin.p12', null) // what the next file dialogs answer; null: closed without a choice
demo.drop(['/home/me/a.pdf'], x, y)        // with ?shell: files dropped on the window
demo.emit(event)                           // any engine event
demo.close()                               // closes the window as the desktop does; true: it went, false: it had to stay
demo.calls                                 // what the interface asked for, newest last
demo.active                                // how often automatic locking was put off
```

Addresses for setting up an account: `…@gmail.com`, `@outlook.com`, `@fastmail.com`, `@icloud.com`,
`@proton.me` (a program on this computer), `@tuta.com` (lets no program in), `@pop.example`,
`@exchange.example`, `@hosted.example` (servers that need the user's confirmation), `@company.example` (signs in
at a page of its own, for which a client id is needed), `@nothing.example` (nothing found), `@offline.example`. Certificates: `@selfsigned.example`, `@intranet.example` (from the
authority of a company), `@pinned.example` (no exception). Any other domain works at once. The password
`wrong` is refused, `smtp` is refused by the outgoing server, `sieve` by the server for filters, if there
is one. Signing in with the browser goes well after three seconds unless `demo.browser` is faster. The
first account that is added gets all the mail of the demo.
A private key (a `.p12` file, or text with `PRIVATE KEY`) makes `keys.import` answer `auth` until the
password is `demo`; a file with `old` in its name has two keys in it that are left out.
Proxies: `silent.example` does not answer, nothing can be reached through `closed.example`, and the password `wrong`
is not accepted.

If the interface needs something the demo cannot do yet, extend the demo within the contract. If the
contract itself lacks something, change `crates/types` first.

`node scripts/shot.mjs <folder> <steps.json>` takes pictures of any state; look at them, in both
themes, before calling something finished.

## With real servers

`npm run e2e:real` needs `testbed/up`, a built interface (`npm run build`) and `cargo build -p pr-bridge`; `PR_BRIDGE` names
another program, `POSTRIDER_TESTBED_RUN` the folder of servers that run for another checkout. Every story starts an
engine of its own with an empty folder, and makes up its users: `new User('full')` is one on a server that can do
everything, `'minimal'` on one with nothing but IMAP4rev1, `'stalwart'` on one with JMAP. Their `elsewhere(device)` is
another program that uses the same mailbox, and `messages(folder)` is what the server really has. Things go wrong like
this:

| What | How |
| --- | --- |
| The line to a server | `Wire` in `wire.ts`: `delay`, `cut`, `down` and `up`, `silence` and `speak`, `forget` (an old connection never answers again), `breakAfter` (the server has done it, but nobody hears so), `instead` (a hotel answers). A user keeps the wires in `user.wires`. |
| A password that is not valid any more | `Gate` in `gate.ts`, a server that lets in whoever knows today's password. |
| The program | `app.end('SIGKILL')` and `app.start()`; `app.another(page)` is a second one with the same data. |
| The keychain, the computer | `app.start({ keychain: 'broken' })`, `app.happens('keychain', 'missing')`, `app.happens('wake')`. |
| The disk | `app.startOnADiskOf(60)` and `app.fillDisk(true)`. Only the administrator of the computer can do that. |

What happens in any order is the subject of `cargo test -p pr-bridge --test histories`: a user, another device, a line that
breaks and a program that is killed do something to the same mailbox at random, and in the end both sides must have
the same mail. The comment at the top of `apps/bridge/tests/histories/main.rs` says how to repeat one.
