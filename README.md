<div align="center">

<img src="docs/pictures/logo.png" width="112" alt="">

# Postrider

**One fast, private inbox for all your mail.**

Encrypted on your computer. Light on memory. Free and open source.

[![CI](https://github.com/amantu-qbit/postrider/actions/workflows/ci.yml/badge.svg)](https://github.com/amantu-qbit/postrider/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/amantu-qbit/postrider?include_prereleases&label=release&color=2853cc)](https://github.com/amantu-qbit/postrider/releases)
[![Licence: MIT](https://img.shields.io/badge/licence-MIT-2853cc)](LICENSE)
![Windows, macOS, Linux](https://img.shields.io/badge/Windows%20·%20macOS%20·%20Linux-2853cc)

[**Download**](#download) · [Features](#features) · [Privacy](#private-by-design) · [Accounts](docs/ACCOUNTS.md) · [Develop](docs/DEVELOPING.md)

<br>

<img src="docs/pictures/inbox.png" width="880" alt="The inbox: two accounts side by side, tabs, labels and conversations">

</div>

## Download

Get the newest version from the [**releases page**](https://github.com/amantu-qbit/postrider/releases).

| System | File |
|:--|:--|
| 🪟 **Windows** 10 and 11 | `.exe` |
| 🍎 **macOS** | `.dmg`, for Apple and Intel processors |
| 🐧 **Linux** | `.deb` for Ubuntu 22.04, Debian 12 and newer, `.rpm` for Fedora, `.AppImage` for others |

> [!NOTE]
> Postrider is new. So far only the Linux version has been tested, and the installers are not signed yet, so your system
> asks before the first start:
>
> - **Windows:** *More info → Run anyway*
> - **macOS:** *System Settings → Privacy & Security → Open Anyway*

## Features

<table>
<tr>
<td width="50%" valign="top">

### 📬 Every mailbox, one inbox

Type your address and Postrider finds the servers. Use as many accounts as you like, together or one at a time.

</td>
<td width="50%" valign="top">

### ⚡ Instant

Every click works at once, even offline, and the server catches up later. New mail is pushed to you where the server
can do that.

</td>
</tr>
<tr>
<td valign="top">

### 🗂️ Everything in its place

Conversations, labels, stars, snooze, mute, tabs and filters. Search is immediate and knows operators such as
`from:` and `has:attachment`.

</td>
<td valign="top">

### ✍️ Write without worry

Undo send, scheduled sending, templates, signatures, and several drafts at once. Your text is saved as you type.

</td>
</tr>
<tr>
<td valign="top">

### 🔒 End-to-end encryption

OpenPGP and S/MIME are built in. Keys are made and found for you.

</td>
<td valign="top">

### ⌨️ Fast hands welcome

Keyboard shortcuts for almost everything, drag and drop, and a dark mode.

</td>
</tr>
<tr>
<td valign="top">

### 📅 Your calendar, too

Day, week, month and agenda, synced in both directions. Accept an invitation, and it is in your calendar.

</td>
<td valign="top">

### 🌍 In your language

English and fifteen others, from Arabic to Turkish. [Help to improve them](docs/TRANSLATING.md).

</td>
</tr>
</table>

<div align="center">
<br>
<img src="docs/pictures/reading.png" width="880" alt="Reading a conversation in dark mode while writing a new message">
<br><br>
<img src="docs/pictures/calendar.png" width="880" alt="A week in the calendar, with several calendars side by side">
</div>

## Private by design

- **Encrypted on your disk.** Mail, search index, attachments and passwords. The key stays in your system's keychain,
  or behind a passphrase.
- **No tracking.** Pictures from the internet load only when you ask, and messages cannot run scripts.
- **Safe connections only.** Encrypted and checked, or not made at all.
- **Nobody in between.** No telemetry, no extra account, no server of ours.

## Works with

| | |
|:--|:--|
| **Receiving** | IMAP · POP3 · JMAP · Microsoft Graph · Exchange Web Services |
| **Sending** | SMTP · JMAP · Microsoft Graph · Exchange Web Services |
| **Calendars** | CalDAV · Google · Microsoft 365 · JMAP |
| **Filters on the server** | ManageSieve · JMAP · Google · Microsoft 365 · Exchange |
| **Signing in** | Password · app password · browser (OAuth) |

Google and Microsoft accounts need a short preparation: see [**Setting up accounts**](docs/ACCOUNTS.md).

## Good to know

This is an early version. The most important gaps:

- It is tested against real mail servers (Dovecot, Postfix, Stalwart), but not yet with the big providers.
- Contacts are not synced. Calendars are, but you cannot invite guests to your own events yet.
- The translations were made with AI, and no native speaker has checked them yet.

The [full list](docs/DEVELOPING.md#known-gaps) is in the documentation. Found something else?
[Open an issue](https://github.com/amantu-qbit/postrider/issues).

## Build it yourself

You need Rust 1.98, Node 22 and, on Linux, WebKitGTK 4.1.

```bash
npm --prefix ui ci
npm --prefix ui run build
cargo build --release -p postrider
```

Everything else is in [**Developing Postrider**](docs/DEVELOPING.md).

## Licence

[MIT](LICENSE)
