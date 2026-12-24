# The desktop program

A window around `pr-engine`, and what a mail client needs from the desktop: tray, notifications,
keychain, file dialogs, launch at login. What the interface and the shell say to each other is in
[`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md), "Between the UI and the shell".

```bash
npm --prefix ui ci && npm --prefix ui run build      # first, because the interface is built in
cargo run -p postrider -- --data-dir /tmp/try        # its own data folder, its own keychain entry
cargo test -p postrider                              # units, then the program on a virtual screen
```

`POSTRIDER_LOG=debug` tells what happens, without content of any mail. To develop against the real
engine in an ordinary browser there is [`apps/bridge`](../bridge/src/main.rs).

To build on Debian or Ubuntu: `sudo apt install clang mold libwebkit2gtk-4.1-dev`.

## Where things are

| Path | What |
| --- | --- |
| `src/main.rs` | The order in which things start. It matters: see the comments. |
| `src/shell.rs`, `src/flow.rs` | What holds the parts together, and what follows what: closing, locking, quitting. `flow` decides and does nothing, so it can be tested. |
| `src/window.rs`, `src/page.rs` | The window, and how events reach the page once it listens. |
| `src/webview/` | What the page may not do: navigate, open windows, download, ask for the camera. |
| `src/commands.rs`, `src/pictures.rs` | Everything the page can call, and the address its pictures come from. |
| `src/host.rs`, `src/keychain/`, `src/open/` | What the engine asks of the system. |
| `src/tray/`, `src/notify/`, `src/theme/`, `src/dialogs/`, `src/system/`, `src/instance/` | One folder per matter, one file per system. |
| `src/memory.rs`, `src/webview/environment.rs` | Why it is small. |
| `linux/`, `icons/` | Files of the packages. `node apps/desktop/icons/make.mjs` draws all icons from the mark in the interface. |

## Testing the finished program

`e2e/` starts the real program with a virtual screen, a window manager, private message buses, a real
GNOME Keyring, and stand-ins for the tray, notifications and system services. Nothing of the computer it
runs on is touched. `e2e/harness/mod.rs` shows how a test begins; the others are examples.

On Debian or Ubuntu it needs

    sudo apt install xvfb openbox xdotool wmctrl xclip imagemagick dbus-daemon dbus-bin \
        gnome-keyring libsecret-tools webkit2gtk-driver bubblewrap xdg-dbus-proxy

and without them the tests say what is missing and pass.

| Variable | |
| --- | --- |
| `POSTRIDER_BIN` | another build, for example the installed one. Tests that make up events (`desk.inject`) need a debug build. |
| `E2E_KEEP=1` | keep the folders with logs and pictures. After a failure they are kept anyway. |
| `E2E_SHOTS=<folder>` | collect the screenshots |

`e2e/measure.rs` prints times, memory and wake-ups of a release build. The numbers mean something only on
a computer that does nothing else.

## Packages

```bash
cd apps/desktop && npx @tauri-apps/cli@2 build       # what tauri.conf.json lists for this system
npx @tauri-apps/cli@2 build --bundles deb,rpm        # only these
```

* Build packages for Linux on the oldest system they shall run on. The program needs at least the glibc
  of the computer it was built on.
* On systems with AppArmor 4 the Debian package installs a profile that lets WebKit make its sandbox.
  Without it the program works, but the process that shows mail has no sandbox of its own.
* An AppImage never has that sandbox: Tauri's script points WebKit to programs inside the image. Prefer
  the packages. An image also carries the GIO modules of the computer it was built on, so that one needs
  `dconf-gsettings-backend`, or the program does not hear that the desktop is dark.
  The tests run against an unpacked image, too (`POSTRIDER_BIN=…/Postrider.AppDir/AppRun`); there
  `the_page_lives_in_a_sandbox` fails, and rightly so.
* The dependency table for other systems in `Cargo.toml` is written in one line on purpose; the comment
  there says why.
* `mailto:` links: `linux/postrider.desktop`, `Info.plist` and `windows/hooks.nsh` tell the system that Postrider can open
  them. None of them makes it the program for mail without being asked.
* Windows and macOS are type-checked (`cargo clippy --target …`), and have never been run.
