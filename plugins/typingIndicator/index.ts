import { isPluginEnabled } from "@api/PluginManager";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, RelationshipStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { getUserAvatarUrl } from "@utils/avatars";
import { Devs } from "@utils/constants";
import { openChannel, redrawChannelRows, setChannelTyping, watchChannelRows } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const IndicatorMode = {
    Dots: 1,
    Avatars: 2,
} as const;

const TYPING_MS = 10_000;
const FRAME_MS = 200;

interface Typer {
    name: string;
    avatar: string;
    until: number;
}

const typing = new Map<string, Map<string, Typer>>();
const shown = new Set<string>();
const muted = new Set<string>();
let frames: number | undefined;

const settings = definePluginSettings({
    includeCurrentChannel: {
        type: OptionType.BOOLEAN,
        description: "Whether to show the typing indicator for the currently selected channel",
        default: true,
        onChange: showAll,
    },
    includeMutedChannels: {
        type: OptionType.BOOLEAN,
        description: "Whether to show the typing indicator for muted channels.",
        default: false,
        onChange: showAll,
    },
    includeIgnoredUsers: {
        type: OptionType.BOOLEAN,
        description: "Whether to show the typing indicator for ignored users.",
        default: false,
        onChange: showAll,
    },
    includeBlockedUsers: {
        type: OptionType.BOOLEAN,
        description: "Whether to show the typing indicator for blocked users.",
        default: false,
        onChange: showAll,
    },
    indicatorMode: {
        type: OptionType.SELECT,
        description: "How should the indicator be displayed?",
        options: [
            { label: "Avatars and animated dots", value: IndicatorMode.Dots | IndicatorMode.Avatars, default: true },
            { label: "Animated dots", value: IndicatorMode.Dots },
            { label: "Avatars", value: IndicatorMode.Avatars },
        ],
        onChange: showAll,
    },
});

function isIncluded(userId: string): boolean {
    if (userId === UserStore.getCurrentUser()?.id) return false;
    const relationship = RelationshipStore.getRelationship(userId);
    return (settings.store.includeBlockedUsers || relationship?.type !== 2)
        && (settings.store.includeIgnoredUsers || !relationship?.user_ignored);
}

function typingText([a, b, c, ...others]: string[]): string {
    if (!b) return `${a} is typing...`;
    if (!c) return `${a} and ${b} are typing...`;
    if (!others.length) return `${a}, ${b}, and ${c} are typing...`;
    return isPluginEnabled("TypingTweaks") ? `${a}, ${b}, and ${others.length + 1} others are typing...` : "Several people are typing...";
}

function show(channelId: string): void {
    const now = Date.now();
    const typers = typing.get(channelId);
    if (typers) {
        for (const [id, typer] of typers) if (typer.until <= now) typers.delete(id);
        if (!typers.size) typing.delete(channelId);
    }
    const hidden = !settings.store.includeMutedChannels && muted.has(channelId)
        || !settings.store.includeCurrentChannel && SelectedChannelStore.getChannelId() === channelId;
    const included = hidden ? [] : [...typers ?? []].filter(([id]) => isIncluded(id)).map(([, typer]) => typer);
    const avatars = included.map(({ avatar }) => avatar);
    if (!avatars.length && !shown.has(channelId)) return;
    const mode = settings.store.indicatorMode;
    if (avatars.length) shown.add(channelId);
    else shown.delete(channelId);
    setChannelTyping?.(channelId, avatars.length ? {
        avatars: mode & IndicatorMode.Avatars ? avatars : [],
        dots: (mode & IndicatorMode.Dots) !== 0,
        tooltip: typingText(included.map(({ name }) => name)),
    } : null);
    animate();
}

function showAll(): void {
    for (const channelId of new Set([...typing.keys(), ...shown])) show(channelId);
}

/** Moves the dots and drops who stopped typing, only while an indicator shows. */
function animate(): void {
    if (!shown.size) {
        clearInterval(frames);
        frames = undefined;
        return;
    }
    frames ??= setInterval(() => {
        const now = Date.now();
        for (const channelId of [...shown]) {
            if ([...typing.get(channelId)?.values() ?? []].some(typer => typer.until <= now)) show(channelId);
        }
        if (shown.size && settings.store.indicatorMode & IndicatorMode.Dots) redrawChannelRows?.();
    }, FRAME_MS);
}

function readMuted(entry: any): void {
    for (const { channel_id, muted: isMuted, mute_config } of entry?.channel_overrides ?? []) {
        const end = mute_config?.end_time;
        if (isMuted && (!end || Date.parse(end) > Date.now())) muted.add(channel_id);
        else muted.delete(channel_id);
    }
}

definePlugin({
    name: "TypingIndicator",
    description: "Adds an indicator if someone is typing on a channel.",
    tags: ["Notifications", "Appearance", "Servers"],
    authors: [Devs.Nuckyz, Devs.fawn, Devs.Sqaaakoi],
    isVencord: true,
    isModified: true,
    settings,

    start() {
        watchChannelRows?.(true);
    },

    stop() {
        watchChannelRows?.(false);
        clearInterval(frames);
        frames = undefined;
        typing.clear();
        shown.clear();
    },

    gateway: {
        READY(data: any) {
            const entries = data?.user_guild_settings?.entries ?? data?.user_guild_settings;
            muted.clear();
            if (Array.isArray(entries)) entries.forEach(readMuted);
        },
        USER_GUILD_SETTINGS_UPDATE(entry: any) {
            readMuted(entry);
            showAll();
        },
        TYPING_START(data: any) {
            if (typeof data?.channel_id !== "string" || typeof data.user_id !== "string") return;
            const user = data.member?.user ?? UserStore.getUser(data.user_id);
            let typers = typing.get(data.channel_id);
            if (!typers) typing.set(data.channel_id, typers = new Map());
            typers.set(data.user_id, {
                name: data.member?.nick || user?.global_name || user?.username || "Someone",
                avatar: getUserAvatarUrl({ id: data.user_id, avatar: user?.avatar }, 32, { guildId: data.guild_id, avatar: data.member?.avatar }),
                until: Date.now() + TYPING_MS,
            });
            show(data.channel_id);
        },
        MESSAGE_CREATE(message: any) {
            if (message?.author?.id && typing.get(message.channel_id)?.delete(message.author.id)) show(message.channel_id);
        },
        "equicord:channel-select": showAll,
        "equicord:channel-row-click"({ channelId }: { channelId: string; }) {
            if (shown.has(channelId)) openChannel?.(channelId, ChannelStore.getChannel(channelId)?.guild_id ?? null);
        },
    },
});
