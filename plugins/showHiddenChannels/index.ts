import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import { openModal } from "@utils/modal";
import { openChannel, openExternal, setChannelLooks } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { timestampFromSnowflake } from "../shared/snowflake";

const VIEW_CHANNEL = 1n << 10n;
const CONNECT = 1n << 20n;
const ADMINISTRATOR = 1n << 3n;

const ShowMode = {
    LockIcon: 0,
    LockIconRight: 1,
    EyeIconRight: 2,
} as const;

const ChannelStyle = {
    Classic: 0,
    Muted: 1,
} as const;

/** Discord sends a channel with this flag without its real name, topic and settings. */
const OBFUSCATED = 1 << 17;

const CHANNEL_TYPES: Record<number, string> = { 0: "text", 2: "voice", 5: "announcement", 13: "stage", 15: "forum", 16: "media" };

const ChannelFilter = {
    All: 0,
    VoiceChannels: 1,
    VoiceChannelsWithUsers: 2,
} as const;

const settings = definePluginSettings({
    channelFilter: {
        description: "Which hidden channels to show. Other hidden channels only show their name and topic if Discord didn't hide them, but in voice channels you can still see who's connected.",
        type: OptionType.SELECT,
        options: [
            { label: "All hidden channels", value: ChannelFilter.All, default: true },
            { label: "Only voice and stage channels", value: ChannelFilter.VoiceChannels },
            { label: "Only voice and stage channels with users connected", value: ChannelFilter.VoiceChannelsWithUsers },
        ],
        restartNeeded: true,
    },
    channelStyle: {
        hidden: () => !setChannelLooks,
        description: "The style used to display hidden channels.",
        type: OptionType.SELECT,
        options: [
            { label: "Classic", value: ChannelStyle.Classic, default: true },
            { label: "Muted", value: ChannelStyle.Muted },
        ],
        restartNeeded: true,
    },
    showMode: {
        description: "The mode used to display hidden channels.",
        type: OptionType.SELECT,
        options: [
            { label: "Lock Icon replacing channel icon", value: ShowMode.LockIcon, default: true },
            { label: "Eye icon on the right", value: ShowMode.EyeIconRight },
            { label: "Lock icon on the right", value: ShowMode.LockIconRight },
        ],
        restartNeeded: true,
    },
    limitedFunctionality: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            return {
                type: "card",
                gap: 8,
                padding: 12,
                bordered: true,
                children: [
                    { type: "heading", title: "Limited Functionality" },
                    { type: "text", text: "Discord patched most of this plugin's functionality. Hidden channels now show up as \"No Access\" instead, and seeing things like the name, topic, or people with access is no longer possible." },
                    { type: "text", text: "There is nothing we can do to fix this. However, you can still know that channels exist and see who's connected to private voice channels." },
                    { type: "row", children: [{ type: "button", id: "shc-announcement", label: "read their announcement", variant: "secondary", size: "small", action: "announcement" }] },
                ],
            };
        },
        onAction(action: string) {
            if (action === "announcement") openExternal?.("https://docs.discord.com/developers/change-log#channel-obfuscation-for-users-and-bots");
        },
    },
});

interface HiddenChannel {
    guild_id: string;
    name: string;
    type: number;
    flags: number;
    permission_overwrites: Record<string, any>[];
    /** A role gained since lets you see it. */
    opened?: boolean;
}

const hiddenChannels = new Map<string, HiddenChannel>();
let looksTimer: number | undefined;
let lockScreen: Equicord.CustomModalHandle | undefined;
const selfRolesByGuild = new Map<string, Set<string>>();
const unknownAccessGuilds = new Set<string>();
let cachedSelfId = "";

function toBigInt(val: unknown): bigint {
    if (typeof val === "bigint") return val;
    if (typeof val === "number" && Number.isFinite(val)) return BigInt(Math.trunc(val));
    if (typeof val === "string" && /^\d+$/.test(val)) return BigInt(val);
    return 0n;
}

function getSelfId(override?: string): string {
    if (override) return override;
    if (cachedSelfId) return cachedSelfId;
    const id = UserStore.getCurrentUser()?.id;
    return typeof id === "string" ? id : "";
}

function recordGuildSelfRoles(g: Record<string, any>, selfId?: string, mergedMembers?: any[]): void {
    const gId = typeof g?.id === "string" ? g.id : "";
    const myId = getSelfId(selfId);
    if (!gId || !myId) return;
    let member: any;
    if (Array.isArray(mergedMembers)) {
        member = mergedMembers.find(m => String(m?.user_id ?? m?.user?.id ?? "") === myId);
        if (!member && mergedMembers.length === 1 && Array.isArray(mergedMembers[0]?.roles) && !mergedMembers[0]?.user_id && !mergedMembers[0]?.user?.id) {
            member = mergedMembers[0];
        }
    }
    if (!member && Array.isArray(g.members)) {
        member = g.members.find((m: any) => String(m?.user?.id ?? m?.user_id ?? "") === myId);
    }
    if (member && Array.isArray(member.roles)) {
        selfRolesByGuild.set(gId, new Set(member.roles.map(String)));
    }
}

const Access = {
    Visible: 0,
    Hidden: 1,
    Unknown: 2,
} as const;
type Access = typeof Access[keyof typeof Access];

function selfRoleIds(gId: string, gObj: Record<string, any>, myId: string): Set<string> | undefined {
    const known = selfRolesByGuild.get(gId);
    if (known) return known;
    const members: any[] = Array.isArray(gObj.members) ? gObj.members : [];
    const selfMember = members.find(m => String(m?.user?.id ?? m?.user_id ?? "") === myId);
    if (!Array.isArray(selfMember?.roles)) return undefined;
    const roleIds = new Set<string>(selfMember.roles.map(String));
    selfRolesByGuild.set(gId, roleIds);
    return roleIds;
}

function channelAccess(
    ch: Record<string, any>,
    guild?: Record<string, any>,
    selfId?: string,
): Access {
    const myId = getSelfId(selfId);
    const gId = String(guild?.id ?? ch.guild_id ?? "");
    const gObj = guild ?? (gId ? GuildStore.getGuild(gId) : undefined);
    if (!myId || !gId || !gObj) return Access.Unknown;
    if (Number(ch.flags) & OBFUSCATED) return Access.Hidden;

    const ownerId = String(gObj.owner_id ?? gObj.properties?.owner_id ?? "");
    if (!ownerId) return Access.Unknown;
    if (ownerId === myId) return Access.Visible;

    const guildRoles: any[] = Array.isArray(gObj.roles) ? gObj.roles : [];
    const everyoneRole = guildRoles.find(r => String(r?.id ?? "") === gId);
    const rolesSet = selfRoleIds(gId, gObj, myId);
    if (!everyoneRole || !rolesSet) return Access.Unknown;

    let perms = toBigInt(everyoneRole.permissions);
    for (const r of guildRoles) {
        if (r?.id && rolesSet.has(String(r.id))) {
            perms |= toBigInt(r.permissions);
        }
    }
    if ((perms & ADMINISTRATOR) !== 0n) return Access.Visible;

    const overwrites: any[] = Array.isArray(ch.permission_overwrites) ? ch.permission_overwrites : [];
    const everyoneOw = overwrites.find(ow => ow && String(ow.id ?? "") === gId);
    if (everyoneOw) {
        perms &= ~toBigInt(everyoneOw.deny);
        perms |= toBigInt(everyoneOw.allow);
    }

    let roleDeny = 0n;
    let roleAllow = 0n;
    for (const ow of overwrites) {
        if (!ow) continue;
        const owId = String(ow.id ?? "");
        if (owId && owId !== gId && (ow.type === 0 || ow.type === "role" || ow.type === undefined) && rolesSet.has(owId)) {
            roleDeny |= toBigInt(ow.deny);
            roleAllow |= toBigInt(ow.allow);
        }
    }
    perms &= ~roleDeny;
    perms |= roleAllow;

    const userOw = overwrites.find(
        ow => ow && String(ow.id ?? "") === myId && (ow.type === 1 || ow.type === "member" || ow.type === undefined),
    );
    if (userOw) {
        perms &= ~toBigInt(userOw.deny);
        perms |= toBigInt(userOw.allow);
    }

    return (perms & VIEW_CHANNEL) !== 0n ? Access.Visible : Access.Hidden;
}

function warnUnknownAccess(gId: string): void {
    if (unknownAccessGuilds.has(gId)) return;
    unknownAccessGuilds.add(gId);
    log.warn(`guild ${gId || "(none)"}: own roles, guild roles or owner not known yet, its channels stay as Discord sent them`);
}

function isVoiceChannel(type: unknown): boolean {
    return type === 2 || type === 13;
}

function isPrivateChannel(type: unknown): boolean {
    return type === 1 || type === 3;
}

function passesChannelFilter(ch: Record<string, any>, occupiedChannels?: Set<string>): boolean {
    if (!ch || isPrivateChannel(ch.type) || !Array.isArray(ch.permission_overwrites)) return false;
    const isVoice = isVoiceChannel(ch.type);
    const filter = Number(settings.store.channelFilter) || ChannelFilter.All;
    if (filter === ChannelFilter.VoiceChannels) return isVoice;
    if (filter === ChannelFilter.VoiceChannelsWithUsers) {
        if (!isVoice) return false;
        const chId = String(ch.id ?? "");
        return occupiedChannels
            ? occupiedChannels.has(chId)
            : VoiceStateStore.getVoiceStatesForChannel(chId).length > 0;
    }
    return true;
}

function revealChannel(
    ch: Record<string, any>,
    guildId?: string,
    occupiedChannels?: Set<string>,
    guild?: Record<string, any>,
    selfId?: string,
): boolean {
    const id = String(ch?.id ?? "");
    if (!passesChannelFilter(ch, occupiedChannels)) {
        if (id) hiddenChannels.delete(id);
        return false;
    }

    const gId = String(guildId ?? guild?.id ?? ch.guild_id ?? "");
    const gObj = guild ?? (gId ? GuildStore.getGuild(gId) : undefined);

    const hasViewDeny = ch.permission_overwrites.some((ow: any) => ow && (toBigInt(ow.deny) & VIEW_CHANNEL) !== 0n);
    const guildRoles: any[] = Array.isArray(gObj?.roles) ? gObj.roles : [];
    const everyoneRole = gId ? guildRoles.find(r => String(r?.id ?? "") === gId) : undefined;
    const baseLacksView = everyoneRole ? (toBigInt(everyoneRole.permissions) & VIEW_CHANNEL) === 0n : false;

    if (!hasViewDeny && !baseLacksView && !(Number(ch.flags) & OBFUSCATED)) {
        if (id) hiddenChannels.delete(id);
        return false;
    }

    switch (channelAccess(ch, gObj, selfId)) {
        case Access.Hidden:
            break;
        case Access.Unknown:
            warnUnknownAccess(gId);
            if (id) hiddenChannels.delete(id);
            return false;
        case Access.Visible:
            if (id) hiddenChannels.delete(id);
            return false;
    }

    const originalOverwrites = ch.permission_overwrites.filter(Boolean).map((ow: Record<string, any>) => ({ ...ow }));
    let clearedDeny = false;
    for (const ow of ch.permission_overwrites) {
        if (!ow) continue;
        const deny = toBigInt(ow.deny);
        if ((deny & VIEW_CHANNEL) !== 0n) {
            ow.deny = (deny & ~VIEW_CHANNEL).toString();
            clearedDeny = true;
        }
    }
    if (!clearedDeny && baseLacksView && gId) {
        const everyoneOw = ch.permission_overwrites.find((ow: any) => ow && String(ow.id ?? "") === gId);
        if (everyoneOw) {
            everyoneOw.allow = (toBigInt(everyoneOw.allow) | VIEW_CHANNEL).toString();
        } else {
            ch.permission_overwrites.push({
                id: gId,
                type: 0,
                allow: VIEW_CHANNEL.toString(),
                deny: "0",
            });
        }
    }

    if (id && gId) {
        hiddenChannels.set(id, {
            guild_id: gId,
            name: String(ch.name ?? ""),
            type: Number(ch.type),
            flags: Number(ch.flags) || 0,
            permission_overwrites: originalOverwrites,
        });
    }
    // Phoenix leaves a channel with this flag out of its list.
    if (Number(ch.flags) & OBFUSCATED) {
        ch.flags = Number(ch.flags) & ~OBFUSCATED;
        ch.name = "No Access";
    }
    // Phoenix would try to join it otherwise.
    const myId = getSelfId(selfId);
    if (isVoiceChannel(ch.type) && myId) {
        const own = ch.permission_overwrites.find((ow: any) => ow && String(ow.id ?? "") === myId);
        if (own) {
            own.allow = (toBigInt(own.allow) & ~CONNECT).toString();
            own.deny = (toBigInt(own.deny) | CONNECT).toString();
        } else {
            ch.permission_overwrites.push({ id: myId, type: 1, allow: "0", deny: CONNECT.toString() });
        }
    }
    const mode = Number(settings.store.showMode) || ShowMode.LockIcon;
    const iconInName = mode === ShowMode.LockIcon || !setChannelLooks;
    if (iconInName && typeof ch.name === "string" && !ch.name.includes("🔒") && !ch.name.includes("👁")) {
        ch.name = mode === ShowMode.LockIcon
            ? `🔒-${ch.name}`
            : mode === ShowMode.EyeIconRight
                ? `${ch.name}-👁`
                : `${ch.name}-🔒`;
    }
    return true;
}

/** The row's dimmed style and the icon on its right are drawn by Phoenix's own row. */
function applyLooks(): void {
    const mode = Number(settings.store.showMode) || ShowMode.LockIcon;
    const dimmed = Number(settings.store.channelStyle) === ChannelStyle.Muted;
    const icon = mode === ShowMode.EyeIconRight ? "icons/EyeSlash.svg" : mode === ShowMode.LockIconRight ? "icons/Lock.svg" : undefined;
    if (!icon && !dimmed) {
        setChannelLooks?.(null);
        return;
    }
    const look = { dimmed, icon, tooltip: "Hidden Channel" };
    setChannelLooks?.(Object.fromEntries([...hiddenChannels].filter(([, { opened }]) => !opened).map(([id]) => [id, look])));
}

function applyLooksSoon(): void {
    clearTimeout(looksTimer);
    looksTimer = setTimeout(applyLooks, 50);
}

function duration(seconds: number): string {
    if (!seconds) return "Off";
    const parts = ([[86_400, "day"], [3_600, "hour"], [60, "minute"], [1, "second"]] as const).map(([size, name]) => {
        const count = Math.floor(seconds / size);
        seconds %= size;
        return count ? `${count} ${name}${count === 1 ? "" : "s"}` : "";
    });
    return parts.filter(Boolean).join(", ");
}

function channelDetails(channel: Record<string, any>, hidden: HiddenChannel): [string, string][] {
    const parent = channel.parent_id ? ChannelStore.getChannel(String(channel.parent_id)) : undefined;
    const category = !channel.parent_id ? "None" : parent && !(Number(parent.flags) & OBFUSCATED) ? String(parent.name) : "Hidden Category Name";
    const details: [string, string][] = [
        ["Category", category],
        ["Created", new Date(timestampFromSnowflake(String(channel.id))).toLocaleString()],
    ];
    if (hidden.flags & OBFUSCATED) return details;
    if (hidden.type !== 5) details.push(["Slowmode", duration(Number(channel.rate_limit_per_user) || 0)]);
    if (isVoiceChannel(hidden.type)) {
        const bitrate = Math.round((Number(channel.bitrate) || 64_000) / 1000);
        details.push(["Bitrate", `${bitrate} kbps`], ["User limit", channel.user_limit ? `${channel.user_limit} users` : "Unlimited"]);
        if (hidden.type === 2) details.push(["Region", String(channel.rtc_region ?? "Automatic")]);
    } else if (hidden.type !== 13) {
        details.push(["Hides inactive threads after", duration((Number(channel.default_auto_archive_duration) || 4320) * 60)]);
    }
    if (channel.nsfw) details.push(["Age-restricted", "Yes"]);
    return details;
}

/** Vencord shows this in place of the chat. Phoenix has no room of its own for it, so it opens over the empty chat. */
function showLockScreen(channelId: string): void {
    const hidden = hiddenChannels.get(channelId);
    if (!hidden || channelAccess(hidden) !== Access.Hidden) return;
    const channel = ChannelStore.getChannel(channelId) ?? { id: channelId };
    const typeName = CHANNEL_TYPES[hidden.type] ?? "unknown";
    const obfuscated = (hidden.flags & OBFUSCATED) !== 0;
    const connected = isVoiceChannel(hidden.type) ? VoiceStateStore.getVoiceStatesForChannel(channelId) : [];
    const userIds = connected.map(state => String(state.user_id)).filter(id => /^\d+$/.test(id));
    const section = (title: string, children: Equicord.UiNode[]): Equicord.UiNode =>
        ({ type: "stack", gap: 6, children: [{ type: "text", text: title, size: 16, weight: 600 }, ...children] });
    lockScreen?.close();
    lockScreen = openModal({
        title: obfuscated || !hidden.name ? `Hidden ${typeName} channel` : hidden.name,
        size: "sm",
        body: {
            type: "stack",
            gap: 16,
            children: [
                ...!obfuscated && channel.topic ? [{ type: "markdown" as const, text: String(channel.topic) }] : [],
                {
                    type: "text",
                    color: "muted",
                    text: obfuscated
                        ? "You don't have access, so Discord hides its name and contents."
                        : `You don't have access to this ${typeName} channel.`,
                },
                ...isVoiceChannel(hidden.type)
                    ? [section(`Connected${userIds.length ? ` - ${userIds.length}` : ""}`, userIds.length
                        ? userIds.map(userId => {
                            const user = UserStore.getUser(userId);
                            return { type: "user_mention" as const, userId, name: user?.global_name || user?.username || "Unknown user" };
                        })
                        : [{ type: "text", text: "Nobody is connected right now.", color: "muted" }])]
                    : [],
                section("Details", channelDetails(channel, hidden).map(([label, value]) => ({
                    type: "row" as const,
                    justify: "between" as const,
                    gap: 12,
                    children: [{ type: "text" as const, text: label, color: "muted" }, { type: "text" as const, text: value }],
                }))),
            ],
        },
        onClose() {
            lockScreen = undefined;
        },
    });
}

function patchGuild(g: Record<string, any>, selfId?: string, mergedMembers?: any[]): boolean {
    recordGuildSelfRoles(g, selfId, mergedMembers);
    if (!Array.isArray(g?.channels)) return false;
    const occupied = new Set<string>();
    if (Array.isArray(g.voice_states)) {
        for (const vs of g.voice_states) {
            if (typeof vs?.channel_id === "string") occupied.add(vs.channel_id);
        }
    }
    let changed = false;
    for (const ch of g.channels) {
        if (revealChannel(ch, g.id, occupied, g, selfId)) changed = true;
    }
    return changed;
}

definePlugin({
    name: "ShowHiddenChannels",
    description: "Shows hidden channels. Discord heavily limited this functionality. More info in the plugin settings.",
    authors: [Devs.BigDuck, Devs.AverageReactEnjoyer, Devs.D3SOX, Devs.Ven, Devs.Nuckyz, Devs.Nickyux, Devs.Rini, EquicordDevs.Oggetto],
    isVencord: true,
    isModified: true,
    tags: ["Servers", "Utility"],
    settings,

    start: applyLooksSoon,

    stop() {
        clearTimeout(looksTimer);
        setChannelLooks?.(null);
        lockScreen?.close();
        hiddenChannels.clear();
        selfRolesByGuild.clear();
        unknownAccessGuilds.clear();
        cachedSelfId = "";
    },

    onBeforeRestRequest(request) {
        if (request.method !== "GET") return;
        const match = request.url.match(/\/channels\/(\d+)\/messages\b/);
        const hidden = match ? hiddenChannels.get(match[1]) : undefined;
        if (!hidden) return;
        switch (channelAccess(hidden)) {
            case Access.Hidden:
                return { cancel: true };
            case Access.Unknown:
                warnUnknownAccess(hidden.guild_id);
                return;
            case Access.Visible:
                return;
        }
    },

    gateway: {
        READY: applyLooksSoon,
        GUILD_CREATE: applyLooksSoon,
        CHANNEL_CREATE: applyLooksSoon,
        "equicord:channel-row-click"({ channelId }: { channelId: string; }) {
            if (hiddenChannels.has(channelId)) openChannel?.(channelId, ChannelStore.getChannel(channelId)?.guild_id ?? null);
        },
        CHANNEL_UPDATE: applyLooksSoon,
        "equicord:channel-select"({ channelId }: { channelId: string; }) {
            showLockScreen(channelId);
        },
        CHANNEL_DELETE(ch: Record<string, any>) {
            if (ch?.id) hiddenChannels.delete(String(ch.id));
        },
        GUILD_DELETE(g: Record<string, any>) {
            const guildId = String(g?.id ?? "");
            if (!guildId) return;
            selfRolesByGuild.delete(guildId);
            for (const [chId, hidden] of hiddenChannels) {
                if (hidden.guild_id === guildId) hiddenChannels.delete(chId);
            }
        },
        GUILD_MEMBER_UPDATE(m: Record<string, any>) {
            const gId = typeof m?.guild_id === "string" ? m.guild_id : "";
            const uid = String(m?.user?.id ?? m?.user_id ?? "");
            const myId = getSelfId();
            if (gId && myId && uid === myId && Array.isArray(m?.roles)) {
                selfRolesByGuild.set(gId, new Set(m.roles.map(String)));
                const guild = GuildStore.getGuild(gId);
                for (const hidden of hiddenChannels.values()) {
                    if (hidden.guild_id === gId) hidden.opened = channelAccess(hidden, guild) === Access.Visible;
                }
                applyLooksSoon();
            }
        },
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (typeof data?.user?.id === "string") cachedSelfId = data.user.id;
            if (!Array.isArray(data?.guilds)) return;
            const mergedMembers = Array.isArray(data.merged_members) ? data.merged_members : [];
            let changed = false;
            for (let i = 0; i < data.guilds.length; i++) {
                const g = data.guilds[i];
                const mm = Array.isArray(mergedMembers[i]) ? mergedMembers[i] : undefined;
                if (patchGuild(g, cachedSelfId || undefined, mm)) changed = true;
            }
            if (changed) return data;
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (patchGuild(g, cachedSelfId || undefined)) return g;
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (revealChannel(ch, undefined, undefined, undefined, cachedSelfId || undefined)) return ch;
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            if (revealChannel(ch, undefined, undefined, undefined, cachedSelfId || undefined)) return ch;
        },
    },
});
