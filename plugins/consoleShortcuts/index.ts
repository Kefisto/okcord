import { PlainSettings, Settings, SettingsStore } from "@api/Settings";
import * as Stores from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { getDebugInfo, relaunch, setExperiment, showToast, toggleDevTools } from "@utils/native";
import definePlugin from "@utils/types";

const MAX_OUTPUT = 20_000;
const MAX_ENTRIES = 50;

const { ChannelStore, GuildStore, MessageStore, PresenceStore, RelationshipStore, SelectedChannelStore, UserStore } = Stores;

const channelId = () => SelectedChannelStore.getChannelId() ?? undefined;
const channel = () => {
    const id = channelId();
    return id ? ChannelStore.getChannel(id) : undefined;
};
const guildId = (): string | undefined => channel()?.guild_id;
const guild = () => {
    const id = guildId();
    return id ? GuildStore.getGuild(id) : undefined;
};

const getters: Record<string, () => unknown> = {
    me: () => UserStore.getCurrentUser(),
    meId: () => UserStore.getCurrentUser()?.id,
    channel,
    channelId,
    guild,
    guildId,
    messages: () => {
        const id = channelId();
        return id ? MessageStore.getMessages(id) : [];
    },
    guilds: () => GuildStore.getGuilds(),
    channels: () => ChannelStore.getChannels(guildId()),
    friends: () => RelationshipStore.getFriends(),
    blocked: () => RelationshipStore.getBlocked(),
    status: () => PresenceStore.getStatus(),
    debugInfo: () => getDebugInfo?.(),
    PlainSettings: () => PlainSettings,
};

/** Experiments set from the console, taken back when the plugin stops. */
const experiments = new Set<string>();

const values: Record<string, unknown> = {
    // UserStore, ChannelStore and the others, as webpack's common modules have them.
    ...Stores,
    Stores: { ...equicord.stores, ...Stores },
    findStore: (name: string) => (Stores as Record<string, unknown>)[name],
    openModal,
    showToast,
    RestAPI: equicord.RestAPI,
    Api: equicord,
    UI: equicord.ui,
    Gateway: equicord.gateway,
    DataStore: equicord.dataStore,
    Settings,
    SettingsStore,
    PluginsApi: equicord.PluginManager,
    plugins: equicord.PluginManager.plugins,
    Storage: equicord.storage,
    Styles: equicord.styles,
    Commands: equicord.commands,
    Messages: equicord.messages,
    Notices: equicord.notices,
    Notifications: equicord.notifications,
    Badges: equicord.badges,
    SettingsSync: equicord.settingsSync,
    Audio: equicord.audio,
    Users: equicord.users,
    Files: equicord.files,
    UserSettings: equicord.userSettings,
    Native: equicord.native,
    toggleDevTools: () => toggleDevTools?.(),
    restart: () => relaunch?.(),
    reload: () => relaunch?.(),
    setExperiment(id: string, bucket: number | null) {
        if (!setExperiment) throw new Error("Discord's experiments were not found on this build");
        setExperiment(id, bucket);
        if (bucket === null) experiments.delete(id);
        else experiments.add(id);
    },
    preEnable: (plugin: string) => Settings.plugins[plugin].enabled = true,
};

const global = globalThis as Record<string, any>;
const installed: string[] = [];

function define(target: object, key: string, descriptor: PropertyDescriptor) {
    Object.defineProperty(target, key, { configurable: true, enumerable: true, ...descriptor });
}

function format(value: unknown): string {
    if (typeof value === "string") return JSON.stringify(value);
    if (typeof value === "function") return `[Function: ${value.name || "anonymous"}]`;
    if (value instanceof Error) return `${value.name}: ${value.message}`;
    if (typeof value !== "object" || value === null) return typeof value === "bigint" ? `${value}n` : String(value);
    const above: object[] = [];
    try {
        const text = JSON.stringify(value, function (this: object, _, inner) {
            if (typeof inner === "bigint") return `${inner}n`;
            if (typeof inner === "function") return `[Function: ${inner.name || "anonymous"}]`;
            if (inner instanceof Map) return Object.fromEntries(inner);
            if (inner instanceof Set) return [...inner];
            if (typeof inner !== "object" || inner === null) return inner;
            while (above.length && above.at(-1) !== this) above.pop();
            if (above.includes(inner)) return "[Circular]";
            above.push(inner);
            return inner;
        }, 2);
        return text ?? String(value);
    } catch (e) {
        return `[${e instanceof Error ? e.message : String(e)}]`;
    }
}

/** Phoenix has no browser console, so the shortcuts come with a place to type them in. */
function openConsole() {
    let code = "";
    let runs = 0;
    const entries: { code: string; result: string; failed?: boolean; }[] = [];

    const body = (): Equicord.UiNode => ({
        type: "stack",
        gap: 10,
        children: [
            { type: "notice", color: "danger", text: "Anything you run here has access to your account. Only run code you wrote or understand." },
            {
                type: "scroll",
                id: `console-output-${entries.length}`,
                height: 320,
                gap: 8,
                children: entries.length
                    ? entries.map((entry): Equicord.UiNode => ({
                        type: "stack",
                        gap: 2,
                        children: [
                            { type: "text", text: `> ${entry.code}`, color: "muted" },
                            entry.failed ? { type: "text", text: entry.result, color: "danger" } : { type: "code", text: entry.result, language: "json" },
                        ],
                    })).reverse()
                    : [{ type: "text", text: "Type an expression, for example `channel` or `shortcutList`.", color: "muted" }],
            },
            {
                type: "row",
                gap: 8,
                children: [
                    { type: "input", id: `console-code-${runs}`, value: code, multiline: true, placeholder: "me", action: "code" },
                    { type: "button", id: "console-run", label: "Run", variant: "primary", action: "run" },
                ],
            },
        ],
    });

    const modal = openModal({
        title: "Console",
        size: "xl",
        body: body(),
        async onAction(action, value) {
            if (action === "code") {
                code = value ?? "";
                return;
            }
            const source = code.trim();
            if (!source) return;
            code = "";
            runs++;
            const entry: typeof entries[number] = { code: source, result: "..." };
            entries.push(entry);
            if (entries.length > MAX_ENTRIES) entries.shift();
            modal.update({ body: body() });
            try {
                // Indirect, so it runs in the global scope the shortcuts are in.
                const result = await (0, eval)(source);
                global.$_ = result;
                entry.result = format(result).slice(0, MAX_OUTPUT);
            } catch (e) {
                entry.result = e instanceof Error ? `${e.name}: ${e.message}` : String(e);
                entry.failed = true;
            }
            modal.update({ body: body() });
        },
    });
}

definePlugin({
    name: "ConsoleShortcuts",
    description: "Adds shorter Aliases for many things on the window. Run `shortcutList` for a list. Open the console from the toolbox.",
    tags: ["Developers", "Console", "Shortcuts", "Utility"],
    authors: [Devs.Ven],
    isVencord: true,

    toolboxActions: {
        "Open Console": openConsole,
    },

    start() {
        const list = {};
        const install = (key: string, descriptor: PropertyDescriptor) => {
            if (key !== "shortcutList") define(list, key, descriptor);
            if (key in global) return;
            define(global, key, descriptor);
            installed.push(key);
        };
        install("shortcutList", { value: list });
        for (const [key, get] of Object.entries(getters)) install(key, { get });
        for (const [key, value] of Object.entries(values)) install(key, { value, writable: true });
    },

    stop() {
        for (const key of installed.splice(0)) delete global[key];
        delete global.$_;
        for (const id of experiments) setExperiment?.(id, null);
        experiments.clear();
    },
});
