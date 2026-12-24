# Translating Postrider

A language is two files. Nothing has to be registered: when they are there, the language can be chosen in
*Settings → General*, and whoever has it as the language of their system gets it at once.

| File | What is in it |
|:--|:--|
| `ui/src/lib/i18n/<tag>.json` | The interface. The original is `en.json`. |
| `ui/src/lib/i18n/engine/<tag>.json` | Errors and hints of the mail engine, the tray icon, menus and notifications. The original is `engine/en.json`. |
| `ui/src/lib/i18n/en.notes.json` | For you to read: where a text stands, or what is meant, if that is not obvious. |

`<tag>` is as short as possible: `de`, `fr`, `ja`. A region or a script only where it makes two languages of one:
`pt-BR` and `pt-PT`, `zh-Hans` and `zh-Hant`. Norwegian is `nb`, Hebrew `he`, Indonesian `id`.

## How to do it

1. Copy both English files to the name of your language.
2. Translate the **values**. The **keys**, on the left, stay as they are, in the order they have. In `engine/` the
   keys are the English texts themselves: they stay English.
3. Check:

   ```bash
   cd ui
   npm run check:i18n -- de          # what is wrong, and what is missing
   npx vite --mode demo              # look at it: http://127.0.0.1:5173/?language=de
   ```

A text you leave out is shown in English. Leave it out rather than copy the English one, unless it really is the same
in your language ("OK", "Postrider").

## What has to stay

**Placeholders** such as `{name}` or `{count}` are filled in later. Each one has to be in your text, spelled the same, but
wherever your grammar wants it. Do not attach endings to them: a name does not decline. Turn the sentence
around instead, or put a noun in front ("the folder {name}").

**Tags** such as `<link>…</link>` or `<b>…</b>` mark a part of the sentence. Use the same ones, around the words that
mean the same. There are no others, and no HTML.

**Plurals** are an object with the forms your language has, by the rules of
[Unicode](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html):

```json
"about.countConversations": { "one": "{count} conversation", "other": "{count} conversations" }
```

Polish needs `one`, `few`, `many` and `other`, Japanese only `other`, Arabic all six. English often says it without the
number where there is only one ("Delete this message?"). You can do that too, but only in a form that stands for
exactly one number: in French `one` is also 0, in Russian also 21, so the number has to be there. For exactly
one or two there can be the forms `"=1"` and `"=2"` as well. The checker says what is missing.

**The engine's texts have no plural forms.** Where `{n}` is a number, word it so that every number fits: "Unread
conversations: {n}" instead of "{n} unread conversations".

**Names** stay: Postrider, IMAP, OAuth, Thunderbird, Proton Mail Bridge, addresses, search words such as
`from:` and `has:attachment`, names of keys as they are on the keyboards of your country. Menus of other companies' web
pages are translated only as those pages are in your language; if you are not sure, leave them in English.

**Punctuation** is that of your language: its quotation marks, its spaces before a colon, its full stops. A text without a
full stop at the end has none on purpose. Three dots are one character: `…`.

## The tone

Postrider talks like a calm friend who knows about computers.

* **Short.** Buttons are one or two words. Many texts have little room: if yours is more than a third longer than the
  English one, look for a shorter word.
* **Simple.** No jargon that is not in the English text, nothing official. "Mail could not be sent", not "An error has
  occurred during the transmission process".
* **Honest and exact.** Many texts are about what happens to mail, passwords and keys. Do not soften or add anything:
  "may have been sent" is not "was sent".
* **No blame, no exclamation marks, no "please"** where English has none.
* Buttons and menus are in the form that programs use in your language: the infinitive in German and French ("Senden",
  "Envoyer"), the imperative in English.
* Neutral about people. Use no form that supposes that the user is a man, where your language allows it without
  slashes and asterisks.

How to say "you":

| | |
|:--|:--|
| Informal | Danish, Dutch (je), Finnish, German (du), Hebrew, Hungarian, Indonesian (Anda), Italian (tu), Norwegian, Polish (without Pan/Pani), Spanish (tú), Swedish |
| Polite | Arabic, Bengali, Chinese (您 only in warnings, otherwise 你 or nothing), Czech (vy), French (vous), Greek, Hindi (आप), Japanese (です/ます), Korean (해요 or 하세요), Persian, Portuguese (você), Romanian, Russian (вы, small), Thai, Turkish (siz), Ukrainian (ви), Urdu, Vietnamese (bạn) |

For another language: as the large mail programs do it there, and rather friendly than stiff. Whatever you choose, keep it
everywhere.

## Words

The same thing has the same name everywhere. Take the word that the well-known mail programs use in your language, write down
your choice before you begin, and use it in both files.

| Word | What it is |
|:--|:--|
| Inbox, Sent, Drafts, Trash, Archive | The usual folders. "Archive" is also what you do: out of the inbox, but kept. Then it is a verb. |
| Spam | Unwanted mail, and its folder. Most languages say "Spam". "Report spam" tells the server. |
| Conversation | All messages that answer each other, shown as one. Not "chat", and not "thread". |
| Message, mail | One message, and mail in general. |
| Label | A coloured word on a conversation. It can have several. Not the same as a folder. |
| Folder | Where the server keeps a message, exactly one. |
| Category, tab | Primary, Social, Promotions, Updates, Forums: the parts of the inbox. |
| Star, starred | The little star next to a conversation. |
| Snooze | Out of the inbox now, back at a chosen time. Not "remind", not "postpone sending". |
| Schedule, scheduled | Mail that will be *sent* at a chosen time. |
| Mute | New answers in this conversation do not come to the inbox any more. |
| Outbox | Mail that is on its way out or waits for the connection. |
| Discard | Throw a draft away. |
| Undo | Take back what was just done, also sending. |
| Filter | A rule for new mail. |
| Template | A prepared text for writing. |
| Signature | The lines below one's own mail. A *digital signature* proves who wrote it; keep these apart. |
| Automatic reply | What the server answers while the user is away. |
| Reading pane | The part of the window that shows the open conversation next to the list. |
| Password | That of the mail account. |
| App password | A second password that a provider gives out for one program. Use the provider's word in your language. |
| Passphrase | What opens Postrider itself. A different word than for "password". |
| Key, public key, fingerprint | Of encryption. Not the keys of a keyboard. |
| Keyboard shortcut | |
| Sign in | To an account. |
| Provider, server | The company that has the mailbox, and its computer. |
| Device | This computer, or another one with the same mailbox. |

The line above an answer, `compose.onDateWhoWrote`, and the one above a forwarded message leave the house. Use exactly the wording that
other mail programs have in your language ("Am {date} schrieb {who}:", "Le {date}, {who} a écrit :"), so that they can fold
away what is quoted.

## Dates, numbers, direction

They come from the system in the form that is usual for your language; there is nothing to translate. A language that is
written from right to left turns the whole window around by itself. Write arrows in texts as they are in English.

## For developers

* Every text the user can see is in `en.json`: `t('group.key', { count })`, or `<T k="group.key" …>` for one with
  something inside. Whole sentences, never parts put together. If a text can be misunderstood without seeing
  it, add a note to `en.notes.json`.
* The engine speaks English. The interface translates what it says where it is shown, with `engine(text)`. After changing texts in the
  Rust sources, run `npm run i18n:engine`. What the desktop program says itself is listed in `apps/desktop/src/words.rs`.
* `npm run check` finds texts that are not in the catalogue, keys nobody uses, and mistakes in every language. Where a
  text is meant for no human reader, a comment `i18n: why` in the same line or the one above says so.
* `?language=qps` in the demo is a language nobody speaks, longer than English and with accents; `qps-rtl` is the same from right to left.
  `e2e/languages.spec.ts` walks through the program with both.
* In CSS, `margin-inline-start` instead of `margin-left`. An address inside of a line needs `apart(…)`.
