# Custom plugins

You can add plugins that are not part of Okcord. They load without a restart and without building anything.

## Install one

**From a link:** Discord's settings, Okcord, Plugins, **Install from Link**. It takes

- a GitHub repository with one plugin in it: `https://github.com/user/plugin`
- the folder of one plugin in a bigger repository: `https://github.com/user/plugins/tree/main/myPlugin`
- a GitHub gist with one file
- an `https://` link to a `.ts` or `.js` file, also one attached to a GitHub release

The plugin is turned on right away. Its page in the plugin list has **Update** and **Remove**. Plugins never update by themselves, so nothing new runs before you ask for it.

**By hand:** press **Plugins Folder** (`%LOCALAPPDATA%\Okcord\plugins`) and put in a folder with an `index.ts`, or a single `.ts` or `.js` file. It shows up in the plugin list within seconds, turned off. To remove it, delete it from the folder.

A plugin that does not load is listed with the reason under **Your Own Plugins**. What goes wrong later is in the log. When Discord closes while it is starting, your own plugins sit out the next start.

> [!WARNING]
> A plugin can read your messages and act with your account. Only install plugins from people you trust. Nobody checks them.

## Which plugins work

Plugins written for Okcord or Equicord 2, the mods for the Rust client. **Plugins for the old Vencord or Equicord almost never do.** They change the web code of the old Discord or draw with React, and Phoenix has neither. Okcord refuses those and says what is missing.

## Write one

A plugin is a folder with an `index.ts` that calls `definePlugin`:

```ts
import definePlugin from "@utils/types";

export default definePlugin({
    name: "NoShouting",
    description: "Sends what you write in capitals in lower case.",
    authors: [{ name: "You" }],
    onBeforeMessageSend(_, message) {
        if (message.content === message.content.toUpperCase()) message.content = message.content.toLowerCase();
    },
});
```

Save it as `NoShouting\index.ts` in the plugins folder and turn it on. Each time you save the file the plugin loads again. What it logs with `console.log`, and its errors, are in `%LOCALAPPDATA%\Okcord\okcord.log`.

- [examples/wordCounter](examples/wordCounter) has a setting, a slash command and a second file. Its link works in **Install from Link**.
- [plugins.md](plugins.md) lists what a plugin can do and which built-in plugin does it. The rules there are for plugins that become part of Okcord.
- [equicord.d.ts](../crates/equicord-loader/equicord.d.ts) has the types. For completion in your editor, write the plugin in `plugins/` of a clone of this repository.

What the compiler takes:

- TypeScript and JavaScript, `.json` files, and imports of other files in the same folder. Types are removed, not checked.
- `@api/*` and `@utils/*`, the modules in [plugins/shared](../plugins/shared). There are no npm packages: bundle what you need into one `.js` file with esbuild.
- No TypeScript namespaces, and one name per `export const`: `export const a = 1, b = 2` does not work.
- No JSX and no CSS files, the interface is made of [nodes](plugins.md#modals) and styles from `@api/Styles`.
- At most 400 files and 4 MB.

A plugin with the name of a built-in one takes its place when you put it into the folder by hand. From a link that is refused.
