# Changes

What is new for people who use Postrider. `release.yml` shows the part about a version with its release.

## 0.2.0

**New**

- **Calendar.** Your calendars next to your mail, in both directions: CalDAV, Google, Microsoft 365 and JMAP. Day, week,
  month and agenda, repeating events, reminders, and invitations that go into the calendar when you accept.
- **Fifteen more languages:** Arabic, Chinese (Simplified), Dutch, French, German, Hindi, Indonesian, Italian, Japanese,
  Korean, Polish, Portuguese (Brazil), Russian, Spanish and Turkish. Postrider speaks the language of your system, or the
  one you choose under *Settings → General*. The translations were made with AI and no native speaker has checked them:
  [corrections are welcome](https://github.com/amantu-qbit/postrider/blob/main/docs/TRANSLATING.md).

**Better**

- A draft that was changed on another device while it is open here is never replaced without asking.
- One recipient, server or account in trouble does not hold up other messages that wait to be sent.
- Filters notice when another device has arranged them, and when they would forward mail to an address you never entered.

**Not there yet**

- Inviting guests to your own events, and contacts from the server.

## 0.1.0

The first version. It works, but it is young: keep another way to your mail for now, and
[tell us](https://github.com/amantu-qbit/postrider/issues) what goes wrong.

**What it can do**

- All your mailboxes in one inbox: IMAP, POP3, JMAP, Microsoft 365 and Exchange. Postrider finds the servers by your
  address.
- Proton Mail works through Proton Mail Bridge: Postrider finds it on your computer and asks only for the password that
  Bridge shows. Or choose every server yourself.
- Every click works at once, also offline. New mail is pushed to you where the server can do that.
- Conversations, labels, stars, snooze, mute, tabs, filters, and search as you type.
- Undo send, send later, templates, signatures, and drafts that are the same on all devices.
- Mail is encrypted on your computer. OpenPGP and S/MIME for encryption between people. No tracking pictures, no
  telemetry.

**What to know before you start**

- The installers are not signed yet, so Windows and macOS ask before the first start. **Windows:** *More info → Run
  anyway*. **macOS:** *System Settings → Privacy & Security → Open Anyway*.
- It has been tested most on Linux. For Windows and macOS there are automatic tests only.
- Signing in through Google or Microsoft needs a client id of your own for now. An app password works without. See
  [Accounts](https://github.com/amantu-qbit/postrider/blob/main/docs/ACCOUNTS.md).
- Not there yet: calendars, contacts from the server, other languages than English.
- `SHA256SUMS` has the check sums of all files. `gh attestation verify <file> -R amantu-qbit/postrider` proves that a
  file was built from this source.
