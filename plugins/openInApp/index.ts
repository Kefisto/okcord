import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface Rule {
    match: RegExp;
    replace: (...matches: string[]) => string;
    shortlink?: RegExp;
}

// openExternal only opens these protocols, see natives.rs.
const RULES: Record<string, Rule> = {
    spotify: {
        match: /^https:\/\/open\.spotify\.com\/(?:intl-[a-z]{2}\/)?(track|album|artist|playlist|user|episode|prerelease)\/([^?#]+)(?:[?#].*)?$/,
        replace: (_, type, id) => `spotify://${type}/${id}`,
        shortlink: /^https:\/\/spotify\.link\/.+$/,
    },
    steam: {
        match: /^https:\/\/(steamcommunity\.com|(?:help|store)\.steampowered\.com)\/.+$/,
        replace: match => `steam://openurl/${match}`,
        shortlink: /^https:\/\/s\.team\/.+$/,
    },
    epic: {
        match: /^https:\/\/store\.epicgames\.com\/(.+)$/,
        replace: (_, id) => `com.epicgames.launcher://store/${id}`,
    },
    tidal: {
        match: /^https:\/\/(?:listen\.)?tidal\.com\/(?:browse\/)?(track|album|artist|playlist|user|video|mix)\/([a-f0-9-]+).*/,
        replace: (_, type, id) => `tidal://${type}/${id}`,
    },
    itunes: {
        match: /^https:\/\/(?:geo\.)?music\.apple\.com\/([a-z]{2}\/)?(album|artist|playlist|song|curator)\/([^/?#]+)\/?([^/?#]+)?(?:\?.*)?(?:#.*)?$/,
        replace: (_, _lang, type, name, id) => id ? `itunes://music.apple.com/us/${type}/${name}/${id}` : `itunes://music.apple.com/us/${type}/${name}`,
    },
    vrcx: {
        match: /^https:\/\/(?:www\.)?vrchat\.com\/home\/(user|world|avatar|group)\/([\w-]+).*$/,
        replace: (_, type, id) => `vrcx://${type}/${id}`,
    },
    telegram: {
        match: /^https:\/\/(?:t|telegram)\.me\/(?:(\+|joinchat\/)([\w-]+)|(\w{4,})(?:\/(\d+))?)\/?(?:\?.*)?$/,
        replace: (_, invite, hash, name, post) => invite ? `tg://join?invite=${hash}` : `tg://resolve?domain=${name}${post ? `&post=${post}` : ""}`,
    },
};

const settings = definePluginSettings({
    spotify: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Open Spotify links in the Spotify app",
    },
    steam: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Open Steam links in the Steam app",
    },
    epic: { type: OptionType.BOOLEAN, default: true, description: "Open Epic Games links in the Epic Games Launcher" },
    tidal: { type: OptionType.BOOLEAN, default: true, description: "Open Tidal links in the Tidal app" },
    itunes: { displayName: "iTunes", type: OptionType.BOOLEAN, default: true, description: "Open Apple Music links in the iTunes app" },
    vrcx: { type: OptionType.BOOLEAN, default: true, description: "Open VRChat links in the VRCX app" },
    telegram: { type: OptionType.BOOLEAN, default: true, description: "Open Telegram links in the Telegram app" },
});

function openInApp(url: string): boolean {
    for (const [key, { match, replace }] of Object.entries(RULES)) {
        if (!settings.store[key as keyof typeof settings.store] || !match.test(url)) continue;
        openExternal?.(url.replace(match, replace));
        showToast?.("Opened link in native app", "success");
        return true;
    }
    return false;
}

async function openShortlink(url: string): Promise<void> {
    let target = url;
    try {
        for (let i = 0; i < 5; i++) {
            const { headers } = await fetch(target, { method: "HEAD" });
            const next = headers.get("location");
            if (!next) break;
            target = new URL(next, target).href;
        }
    } catch (e) {
        log.error("Failed to follow a short link", e);
    }
    if (!openInApp(target)) openExternal?.(target);
}

definePlugin({
    name: "OpenInApp",
    description: "Open links in their respective apps instead of your browser",
    tags: ["Utility"],
    authors: [Devs.Ven, Devs.surgedevs],
    isVencord: true,
    isModified: true,
    settings,

    gatewayBefore: {
        "equicord:open-url"({ url }: { url: string; }) {
            if (!openExternal) return;
            const short = Object.entries(RULES).some(([key, { shortlink }]) => settings.store[key as keyof typeof settings.store] && shortlink?.test(url));
            if (short) {
                void openShortlink(url);
                return false;
            }
            if (openInApp(url)) return false;
        },
    },
});
