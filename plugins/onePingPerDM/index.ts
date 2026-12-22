import { playAudio } from "@api/AudioPlayer";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

/** The sounds Phoenix plays for a new message, with a sound pack's prefix or without. */
const MESSAGE_SOUND = /(?:^|_)message[123]$/;
/** Phoenix plays the sound right after it takes the message. */
const SOUND_WINDOW_MS = 1500;
const FORCED_SOUND_DELAY_MS = 400;

const settings = definePluginSettings({
    channelToAffect: {
        type: OptionType.SELECT,
        description: "Select the type of DM for the plugin to affect",
        options: [
            { label: "Both", value: "both_dms", default: true },
            { label: "User DMs", value: "user_dm" },
            { label: "Group DMs", value: "group_dm" },
        ],
    },
    allowMentions: {
        type: OptionType.BOOLEAN,
        description: "Receive audio pings for @mentions",
        default: false,
    },
    allowEveryone: {
        type: OptionType.BOOLEAN,
        description: "Receive audio pings for @everyone and @here in group DMs",
        default: false,
    },
    ignoreUsers: {
        type: OptionType.STRING,
        description: "User IDs (comma + space) whose pings should NEVER be throttled",
        restartNeeded: true,
        default: "",
    },
    alwaysPlaySound: {
        type: OptionType.BOOLEAN,
        description: "Play the message notification sound even when its disabled",
        restartNeeded: true,
        default: false,
    },
});

let selfId: string | null = null;
const dmTypes = new Map<string, number>(); // 1 = DM, 3 = Group DM
const unreadDms = new Set<string>();
let mutedAt = 0;
let lastSoundAt = 0;
let playingForced = false;
let forcedTimer: number | undefined;

function parseIgnored(): Set<string> {
    const out = new Set<string>();
    for (const part of String(settings.store.ignoreUsers ?? "").split(",")) {
        const id = part.trim();
        if (id) out.add(id);
    }
    return out;
}

function playNotificationIfForced(): void {
    if (!settings.store.alwaysPlaySound) return;
    const asked = Date.now();
    clearTimeout(forcedTimer);
    forcedTimer = setTimeout(() => {
        // Phoenix has played its own.
        if (lastSoundAt >= asked) return;
        playingForced = true;
        try {
            playAudio("message1");
        } finally {
            playingForced = false;
        }
    }, FORCED_SOUND_DELAY_MS);
}

function isNewer(a: unknown, b: unknown): boolean {
    try {
        return BigInt(String(a ?? 0)) > BigInt(String(b ?? 0));
    } catch {
        return false;
    }
}

/** DMs that were unread before Discord started have had their ping already. */
function seedUnread(channels: Record<string, any>[], readState: unknown): void {
    const entries: Record<string, any>[] = Array.isArray(readState) ? readState : (readState as any)?.entries ?? [];
    const read = new Map(entries.filter(entry => !entry?.read_state_type).map(entry => [String(entry?.id), entry?.last_message_id]));
    for (const channel of channels) {
        if (typeof channel?.id === "string" && read.has(channel.id) && isNewer(channel.last_message_id, read.get(channel.id))) unreadDms.add(channel.id);
    }
}

function hydrateFromStores(): void {
    const me = UserStore.getCurrentUser();
    if (typeof me?.id === "string") selfId = me.id;
    for (const ch of ChannelStore.getChannels()) {
        if (typeof ch?.id === "string" && (ch.type === 1 || ch.type === 3)) {
            dmTypes.set(ch.id, ch.type);
        }
    }
}

definePlugin({
    name: "OnePingPerDM",
    description: "If unread messages are sent by a user in DMs multiple times, you'll only receive one audio ping. Read the messages to reset the limit",
    authors: [Devs.ProffDea],
    isVencord: true,
    isModified: true,
    tags: ["Notifications", "Customisation"],
    settings,

    start() {
        hydrateFromStores();
    },

    stop() {
        selfId = null;
        dmTypes.clear();
        unreadDms.clear();
        clearTimeout(forcedTimer);
        mutedAt = lastSoundAt = 0;
    },

    audioProcessor(data) {
        if (playingForced || !MESSAGE_SOUND.test(data.audio)) return;
        lastSoundAt = Date.now();
        if (lastSoundAt - mutedAt < SOUND_WINDOW_MS) data.volume = 0;
    },

    gateway: {
        READY(data: { user?: { id?: string }; private_channels?: { id?: string; type?: number }[]; read_state?: unknown }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            dmTypes.clear();
            unreadDms.clear();
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) {
                    if (typeof ch?.id === "string" && (ch.type === 1 || ch.type === 3)) {
                        dmTypes.set(ch.id, ch.type);
                    }
                }
                seedUnread(data.private_channels, data.read_state);
            }
        },
        CHANNEL_CREATE(ch: { id?: string; type?: number }) {
            if (typeof ch?.id === "string" && (ch.type === 1 || ch.type === 3)) {
                dmTypes.set(ch.id, ch.type);
            }
        },
        CHANNEL_UPDATE(ch: { id?: string; type?: number }) {
            if (typeof ch?.id === "string" && (ch.type === 1 || ch.type === 3)) {
                dmTypes.set(ch.id, ch.type);
            }
        },
        CHANNEL_DELETE(ch: { id?: string }) {
            if (typeof ch?.id === "string") {
                dmTypes.delete(ch.id);
                unreadDms.delete(ch.id);
            }
        },
        MESSAGE_ACK(data: { channel_id?: string }) {
            if (typeof data?.channel_id === "string") unreadDms.delete(data.channel_id);
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (!msg?.channel_id || !msg?.author?.id) return;
            mutedAt = 0;
            const currentUserId = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? String(UserStore.getCurrentUser()!.id) : null);
            if (currentUserId && msg.author.id === currentUserId) {
                unreadDms.delete(msg.channel_id);
                return;
            }
            const chType = dmTypes.get(msg.channel_id) ?? ChannelStore.getChannel(msg.channel_id)?.type;
            if (chType !== 1 && chType !== 3) return;
            if (chType === 1 && settings.store.channelToAffect === "group_dm") return;
            if (chType === 3 && settings.store.channelToAffect === "user_dm") return;
            if (parseIgnored().has(msg.author.id)) {
                playNotificationIfForced();
                return;
            }
            if (
                settings.store.allowMentions &&
                currentUserId &&
                Array.isArray(msg.mentions) &&
                msg.mentions.some((u: any) => u?.id === currentUserId)
            ) {
                playNotificationIfForced();
                return;
            }
            if (settings.store.allowEveryone && msg.mention_everyone) {
                playNotificationIfForced();
                return;
            }

            if (unreadDms.has(msg.channel_id)) {
                // The notification stays, only its sound is dropped.
                mutedAt = Date.now();
                return;
            }
            unreadDms.add(msg.channel_id);
            playNotificationIfForced();
        },
    },

    onBeforeRestRequest(req) {
        // Reset unread throttle when Phoenix sends an ack for a DM channel.
        if (req.method === "POST") {
            const m = req.url.match(/\/channels\/([^/?#]+)\/messages\/[^/?#]+\/ack(?:\?|$)/);
            if (m) unreadDms.delete(m[1]);
        }
    },
});
