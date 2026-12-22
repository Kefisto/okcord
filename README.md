<img src="assets/icon.svg" width="64" height="64" alt="">

# Okcord

Vencord's plugins for **Discord Phoenix**, Discord's native desktop client written in Rust.

Phoenix has no Electron and no JavaScript, so Vencord does not run on it. This is a fork of [Equicord 2](https://github.com/Equicord/Equicord-2), a mod loader for Phoenix, that brings Vencord's own plugins to what they did on the old client. It is not affiliated with Vencord, Equicord or Discord.

> [!WARNING]
> **Early.** It starts and draws its settings in a live Discord, but the plugins were mostly checked offline, against a copy of the real `Discord.exe` (stable 2.0.101989). Expect bugs and crashes, and use a spare account.

## What works

| Of Vencord's 168 plugins | Count |
| --- | --- |
| Full | 104 |
| Partial, a detail is missing | 51 |
| Not possible in Phoenix | 5 |
| Only for the website, Vesktop or plugin developers | 8 |

[docs/vencord-parity.md](docs/vencord-parity.md) lists every plugin and what is missing. "Full" is judged by reading the original and by offline tests.

Windows x64 comes first. Some hooks also work on Linux x64, macOS is untested.

Added to Equicord 2:

- Plugins can change messages from history, search and pins, and profiles, before Phoenix reads them (`rewriteHistory`, `onProfileResponse`).
- Native hooks for name and mention colors, typing, reactions, replies, pinned DMs, picture addresses, a zoom lens, voice messages and more.
- SpotifyControls and oneko.
- A small settings sync server, [cloud/](cloud/README.md), that Vencord can use too.
- A test that installs all hooks together into a mapped `Discord.exe`, since a locator can pass alone and still fail once another hook changed the code it reads.

## Build and run

There are no releases yet. You need [Git](https://git-scm.com), [Rust](https://rustup.rs), [just](https://just.systems), [Node.js](https://nodejs.org) 22.18 or newer, [pnpm](https://pnpm.io) and Discord Phoenix. On Windows also the MSVC build tools.

```shell
git clone https://github.com/Kefisto/okcord
cd okcord
just setup
just build
```

Close Discord, also in the tray, then on Windows:

```shell
just launch     # starts Phoenix once with the mod, changes no Discord files
just inject     # installs it: puts version.dll next to Discord.exe and changes one byte of it
just uninject   # removes it again
```

On Linux, `just launch /path/to/discord-phoenix`.

Turn plugins on in Discord's settings under **Okcord**. If Discord crashes, start it the normal way and look at `%LOCALAPPDATA%\Okcord\okcord.log` (`~/.local/share/okcord/okcord.log` on Linux). Read a log before you post it.

The updater is off, since this fork has no releases to update from.

## По-русски

Плагины Vencord для нового Discord на Rust (Phoenix). Форк Equicord 2, к командам Vencord, Equicord и Discord отношения не имеет. В живом Discord запускается, но большинство плагинов проверено только без него, поэтому бери запасной аккаунт. Полностью готовы 104 плагина из 168, остальное расписано в [docs/vencord-parity.md](docs/vencord-parity.md). Баги пиши сюда, а не в Equicord.

## Disclaimer

Client mods are against Discord's terms of service, and an account can be disabled for using one. Discord is a trademark of Discord Inc.

## Credits and license

- [Equicord 2](https://github.com/Equicord/Equicord-2) by thororen, prism and contributors: the loader, the plugin engine and most ports. Its full history is kept here.
- [Vencord](https://github.com/Vendicated/Vencord) by Vendicated and contributors: the original plugins.
- [PhoeCord](https://github.com/Nanda070/phoecord): several hooks are adapted from it or were found by it. Those files say so.

GPL-3.0-or-later, see [LICENSE](LICENSE). Much of this fork's own code was written with Claude Code.
