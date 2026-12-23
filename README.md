<img src="assets/icon.svg" width="64" height="64" alt="">

# Okcord

Vencord's plugins for **Discord Phoenix**, Discord's native desktop client written in Rust.

Phoenix has no Electron and no JavaScript, so Vencord does not run on it. This is a fork of [Equicord 2](https://github.com/Equicord/Equicord-2), a mod loader for Phoenix, that brings Vencord's own plugins to what they did on the old client. It is not affiliated with Vencord, Equicord or Discord.

> [!WARNING]
> **Early.** 158 plugins run together in a live Discord on Windows, and about fifty were tried there by hand. The rest only passed tests against a copy of the real `Discord.exe` (stable 2.0.101989). Expect bugs, and use a spare account.

## What works

| Of Vencord's 168 plugins | Count |
| --- | --- |
| Full | 113 |
| Partial, a detail is missing | 42 |
| Not possible in Phoenix | 5 |
| Only for the website, Vesktop or plugin developers | 8 |

[docs/vencord-parity.md](docs/vencord-parity.md) lists every plugin and what is missing. "Full" is judged by reading the original, by tests and for some by trying them.

Windows x64 comes first. Linux x64 is experimental: it starts and draws, but plugins that change a message before it is sent do nothing there yet, since Phoenix sends it through code the loader does not hook. macOS is untested.

Added to Equicord 2:

- Plugins can change messages from history, search and pins, and profiles, before Phoenix reads them (`rewriteHistory`, `onProfileResponse`).
- Native hooks for name and mention colors, typing, reactions, replies, pinned DMs, picture addresses, a zoom lens, voice messages and more.
- Plugins see the whole login: the loader makes Discord wait until they run and asks for the servers in full.
- The menus get their plugin entries in every language Discord has, not only in English.
- SpotifyControls and oneko.
- A small settings sync server, [cloud/](cloud/README.md), that Vencord can use too.
- A test that installs all hooks together into a mapped `Discord.exe`, since a locator can pass alone and still fail once another hook changed the code it reads.

## Download

**Windows x64:** get `okcord-win-x64.zip` from the [latest release](https://github.com/Kefisto/okcord/releases/latest), unpack it and run `try-once.bat`. It closes a running Phoenix first, so a call ends. It starts Phoenix once with the mod and changes no files. `install.bat` keeps it, `uninstall.bat` takes it out again.

You need Discord Phoenix, the mod does nothing for the old client. The files are not signed, so Windows may warn about an unknown publisher. The mod updates itself, checked against the checksum GitHub has of the release, and the new version runs from the next start of Discord on (Settings, Updater, to turn it off). When Discord goes down twice in a row while starting, it starts once without the mod, and an update that did it is taken back. After a Discord update the mod can be gone, run `install.bat` again then.

Turn plugins on in Discord's settings under **Okcord**. If Discord crashes, run `uninstall.bat` and look at `%LOCALAPPDATA%\Okcord\okcord.log`. Read a log before you post it.

## Custom plugins

Settings, Okcord, Plugins, **Install from Link** takes a link to a plugin on GitHub. A folder with an `index.ts` in the plugins folder works too, the mod compiles the TypeScript itself. [docs/custom-plugins.md](docs/custom-plugins.md) says how to install and write them. They have to be made for the Rust client, plugins for the old Vencord almost never work.

## Build it yourself

You need [Git](https://git-scm.com), [Rust](https://rustup.rs), [just](https://just.systems), [Node.js](https://nodejs.org) 22.18 or newer, [pnpm](https://pnpm.io) and Discord Phoenix. On Windows also the MSVC build tools.

```shell
git clone https://github.com/Kefisto/okcord
cd okcord
just setup
just build
```

On Windows, a running Phoenix is closed first:

```shell
just launch     # starts Phoenix once with the mod, changes no Discord files
just inject     # installs it: puts version.dll next to Discord.exe and changes one byte of it
just uninject   # removes it again
```

On Linux, `just launch /path/to/discord-phoenix`.

The log on Linux is `~/.local/share/okcord/okcord.log`. The updater inside the mod only works on Windows.

## По-русски

Плагины Vencord для нового Discord на Rust (Phoenix). Скачать: [okcord-win-x64.zip](https://github.com/Kefisto/okcord/releases/latest), распаковать и запустить `try-once.bat`, а если всё нравится, `install.bat`. Открытый Discord скрипты закроют сами. Убрать мод: `uninstall.bat`.

Свои плагины: Настройки, Okcord, Plugins, **Install from Link**, туда вставляется ссылка на плагин с GitHub. Или положи папку с `index.ts` в папку плагинов, мод сам всё соберёт. Нужны плагины для Discord на Rust, плагины для старого Vencord почти никогда не подойдут. Подробнее: [docs/custom-plugins.md](docs/custom-plugins.md).

Форк Equicord 2, к командам Vencord, Equicord и Discord отношения не имеет. В живом Discord вместе работают 158 плагинов, около пятидесяти проверены руками, остальные только тестами, поэтому бери запасной аккаунт. Полностью готовы 113 плагинов из 168, остальное расписано в [docs/vencord-parity.md](docs/vencord-parity.md). Баги пиши сюда, а не в Equicord.

## Disclaimer

Client mods are against Discord's terms of service, and an account can be disabled for using one. Discord is a trademark of Discord Inc.

## Credits and license

- [Equicord 2](https://github.com/Equicord/Equicord-2) by thororen, prism and contributors: the loader, the plugin engine and most ports. Its full history is kept here.
- [Vencord](https://github.com/Vendicated/Vencord) by Vendicated and contributors: the original plugins.
- [PhoeCord](https://github.com/Nanda070/phoecord): several hooks are adapted from it or were found by it. Those files say so.

GPL-3.0-or-later, see [LICENSE](LICENSE). Much of this fork's own code was written with Claude Code.
