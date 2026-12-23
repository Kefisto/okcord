import { refreshMessageDecorations } from "@api/MessageDecorations";
import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { UserProfileStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const AUTO_MODERATION_ACTION = 24;

const settings = definePluginSettings({
    pronounsFormat: {
        type: OptionType.SELECT,
        description: "The format for pronouns to appear in chat",
        options: [
            { label: "Lowercase", value: "LOWERCASE", default: true },
            { label: "Capitalized", value: "CAPITALIZED" },
        ],
    },
    showSelf: {
        type: OptionType.BOOLEAN,
        description: "Enable or disable showing pronouns for yourself",
        default: true,
    },
});

let selfId: string | null = null;
const cache = new Map<string, string>(); // userId -> global raw pronouns ("" = none)
const guildPronouns = new Map<string, string>(); // `${guildId}:${userId}` -> guild profile pronouns

function formatPronouns(raw: string): string {
    const cleaned = raw.trim().replace(/\n+/g, "");
    return settings.store.pronounsFormat === "LOWERCASE" ? cleaned.toLowerCase() : cleaned;
}

migratePluginSettings("UserMessagesPronouns", "PronounDB");

definePlugin({
    name: "UserMessagesPronouns",
    description: "Adds pronouns to chat user messages",
    authors: [Devs.Tyman, Devs.TheKodeToad, Devs.Ven, Devs.Elvyra],
    isVencord: true,
    tags: ["Chat", "Appearance"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
    },

    stop() {
        selfId = null;
        cache.clear();
        guildPronouns.clear();
    },

    gateway: {
        READY(data: { user?: { id?: string; pronouns?: string }; user_profile?: { pronouns?: string } }) {
            if (typeof data?.user?.id === "string") {
                selfId = data.user.id;
                const ownPronouns = data.user_profile?.pronouns ?? data.user.pronouns;
                if (typeof ownPronouns === "string" && ownPronouns.trim()) {
                    cache.set(selfId, ownPronouns.trim());
                }
            }
        },
        USER_UPDATE(data: { id?: string; pronouns?: string }) {
            if (typeof data?.id === "string" && typeof data?.pronouns === "string") {
                cache.set(data.id, data.pronouns.trim());
            }
        },
        GUILD_MEMBER_UPDATE(data: { guild_id?: string; user?: { id?: string }; pronouns?: string }) {
            if (typeof data?.guild_id === "string" && typeof data?.user?.id === "string" && typeof data?.pronouns === "string") {
                const key = `${data.guild_id}:${data.user.id}`;
                const trimmed = data.pronouns.trim();
                if (trimmed) guildPronouns.set(key, trimmed);
                else guildPronouns.delete(key);
            }
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            const uid = msg?.author?.id;
            if (typeof uid !== "string") return;
            const member = typeof msg.member?.pronouns === "string" ? msg.member.pronouns.trim() : "";
            if (typeof msg.guild_id === "string" && member) guildPronouns.set(`${msg.guild_id}:${uid}`, member);
            const global = typeof msg.author.pronouns === "string" ? msg.author.pronouns.trim() : "";
            if (global) cache.set(uid, global);
        },
    },

    onProfileResponse(profile, url) {
        const uid = profile.user?.id;
        if (typeof uid !== "string") return;
        if (typeof profile.user_profile?.pronouns === "string") cache.set(uid, profile.user_profile.pronouns.trim());
        const guildId = /[?&]guild_id=(\d+)/.exec(url)?.[1];
        const member = profile.guild_member_profile?.pronouns;
        if (guildId && typeof member === "string") guildPronouns.set(`${guildId}:${uid}`, member.trim());
        setTimeout(() => refreshMessageDecorations(uid), 0);
    },

    renderMessageDecoration({ message, channel }) {
        const { author } = message;
        if (!author?.id || author.bot || author.system || message.type === AUTO_MODERATION_ACTION) return null;
        if (!settings.store.showSelf && author.id === (selfId ?? UserStore.getCurrentUser()?.id)) return null;
        const guildId = message.guild_id ?? channel?.guild_id;
        const raw = (guildId && (UserProfileStore.getGuildMemberProfile(author.id, guildId)?.pronouns || guildPronouns.get(`${guildId}:${author.id}`)))
            || UserProfileStore.getUserProfile(author.id)?.pronouns
            || cache.get(author.id);
        const text = raw && formatPronouns(raw);
        return text ? { type: "text", text: `\u2022 ${text}`, size: 12, color: "muted", tooltip: "Pronouns" } : null;
    },
});
