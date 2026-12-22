import { refreshMessageDecorations } from "@api/MessageDecorations";
import { definePluginSettings } from "@api/Settings";
import { GuildStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const DisplayStyle = {
    Tooltip: "tooltip",
    Inline: "ssalggnikool",
} as const;

const settings = definePluginSettings({
    displayStyle: {
        description: "How to display the timeout duration",
        type: OptionType.SELECT,
        options: [
            { label: "In the Tooltip", value: DisplayStyle.Tooltip },
            { label: "Next to the timeout icon", value: DisplayStyle.Inline, default: true },
        ],
    },
});

const timeouts = new Map<string, number>(); // guildId:userId -> epoch ms
let countdown: number | undefined;

function recordMember(guildId: string, m: Record<string, any>): void {
    const uid = m?.user?.id ?? m?.user_id;
    if (typeof uid !== "string" || !uid) return;
    const key = `${guildId}:${uid}`;
    if (typeof m.communication_disabled_until === "string") {
        const until = Date.parse(m.communication_disabled_until);
        if (Number.isFinite(until) && until > Date.now()) {
            timeouts.set(key, until);
            return;
        }
    }
    timeouts.delete(key);
}

function hydrateFromStores(): void {
    for (const g of GuildStore.getGuilds()) {
        if (typeof g?.id === "string" && Array.isArray(g.members)) {
            for (const m of g.members) recordMember(g.id, m);
        }
    }
}

function formatRemaining(ms: number): string {
    const sec = Math.max(1, Math.floor(ms / 1000));
    const d = Math.floor(sec / 86400);
    const h = Math.floor((sec % 86400) / 3600);
    const m = Math.floor((sec % 3600) / 60);
    const s = sec % 60;
    if (d > 0) return `${d}d ${h}h`;
    if (h > 0) return `${h}h ${m}m`;
    if (m > 0) return `${m}m ${s}s`;
    return `${s}s`;
}

function recordAuthor(msg: Record<string, any>): void {
    if (typeof msg?.guild_id !== "string" || typeof msg.author?.id !== "string") return;
    if (msg.member && "communication_disabled_until" in msg.member) recordMember(msg.guild_id, { ...msg.member, user: msg.author });
}

function tick(): void {
    for (const [key, until] of timeouts) {
        if (until <= Date.now()) timeouts.delete(key);
        refreshMessageDecorations(key.slice(key.indexOf(":") + 1));
    }
}

definePlugin({
    name: "ShowTimeoutDuration",
    description: "Shows how much longer a user's timeout will last, either in the timeout icon tooltip or next to it",
    authors: [Devs.Ven, Devs.Sqaaakoi],
    isVencord: true,
    tags: ["Servers", "Utility"],
    settings,

    start() {
        hydrateFromStores();
        countdown = setInterval(tick, 1000);
    },

    stop() {
        clearInterval(countdown);
        timeouts.clear();
    },

    gateway: {
        READY(data: { guilds?: Record<string, any>[]; }) {
            if (!Array.isArray(data?.guilds)) return;
            for (const g of data.guilds) {
                if (typeof g?.id === "string" && Array.isArray(g.members)) {
                    for (const m of g.members) recordMember(g.id, m);
                }
            }
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (typeof g?.id === "string" && Array.isArray(g.members)) {
                for (const m of g.members) recordMember(g.id, m);
            }
        },
        GUILD_MEMBER_ADD(m: Record<string, any>) {
            if (typeof m?.guild_id === "string") recordMember(m.guild_id, m);
        },
        GUILD_MEMBER_UPDATE(m: Record<string, any>) {
            if (typeof m?.guild_id === "string") recordMember(m.guild_id, m);
        },
        GUILD_MEMBER_REMOVE(m: Record<string, any>) {
            const guildId = typeof m?.guild_id === "string" ? m.guild_id : "";
            const uid = m?.user?.id ?? m?.user_id;
            if (guildId && typeof uid === "string") timeouts.delete(`${guildId}:${uid}`);
        },
        GUILD_DELETE(g: Record<string, any>) {
            const guildId = typeof g?.id === "string" ? g.id : "";
            if (!guildId) return;
            const prefix = `${guildId}:`;
            for (const key of timeouts.keys()) {
                if (key.startsWith(prefix)) timeouts.delete(key);
            }
        },
        GUILD_MEMBERS_CHUNK(data: Record<string, any>) {
            if (typeof data?.guild_id === "string" && Array.isArray(data.members)) {
                for (const m of data.members) recordMember(data.guild_id, m);
            }
        },
        GUILD_MEMBER_LIST_UPDATE(data: Record<string, any>) {
            const guildId = typeof data?.guild_id === "string" ? data.guild_id : "";
            if (!guildId || !Array.isArray(data?.ops)) return;
            for (const op of data.ops) {
                if (op?.item?.member) recordMember(guildId, op.item.member);
                if (Array.isArray(op?.items)) {
                    for (const item of op.items) {
                        if (item?.member) recordMember(guildId, item.member);
                    }
                }
            }
        },
        MESSAGE_CREATE: recordAuthor,
        MESSAGE_UPDATE: recordAuthor,
    },

    renderMessageDecoration({ message, channel }) {
        const guildId = message.guild_id ?? channel?.guild_id;
        const until = guildId && timeouts.get(`${guildId}:${message.author?.id}`);
        const left = until ? until - Date.now() : 0;
        if (left <= 0) return null;
        const text = `${formatRemaining(left)} timeout remaining`;
        return settings.store.displayStyle === DisplayStyle.Tooltip
            ? { type: "info_icon", id: `timeout-${message.id}`, tooltip: text }
            : { type: "text", text, size: 12, color: "danger" };
    },
});
