import { definePluginSettings } from "@api/Settings";
import { ChannelStore, RelationshipStore, UserStore } from "@api/Stores";
import { getUserAvatarUrl } from "@utils/avatars";
import { Devs, EquicordDevs } from "@utils/constants";
import { setTypers } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const TYPING_MS = 10_000;

interface Typer {
    id: string;
    name: string;
    avatar: string;
    until: number;
}

const typing = new Map<string, Map<string, Typer>>();

const settings = definePluginSettings({
    showAvatars: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show avatars in the typing indicator",
        onChange: showAll,
    },
    showRoleColors: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show role colors in the typing indicator",
        onChange: showAll,
    },
    alternativeFormatting: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show a more useful message when several users are typing",
        onChange: showAll,
    },
    amITyping: {
        type: OptionType.BOOLEAN,
        default: false,
        // Phoenix has no line to draw while only you type.
        hidden: true,
        description: "Shows you if other people can see you typing",
    },
});

function show(channelId: string): void {
    const now = Date.now();
    const typers = typing.get(channelId);
    if (typers) {
        for (const [id, typer] of typers) if (typer.until <= now) typers.delete(id);
        if (!typers.size) typing.delete(channelId);
    }
    const shown = [...typers?.values() ?? []];
    setTypers?.(channelId, shown.length ? {
        guildId: ChannelStore.getChannel(channelId)?.guild_id ?? null,
        typers: shown.map(({ id, name, avatar }) => ({ id, name, avatar })),
        avatars: settings.store.showAvatars,
        colors: settings.store.showRoleColors,
        several: settings.store.alternativeFormatting ? Math.max(shown.length - 2, 0) : 0,
    } : null);
}

function showAll(): void {
    for (const channelId of [...typing.keys()]) show(channelId);
}

function stopTyping(channelId: string, userId: string | undefined): void {
    if (userId && typing.get(channelId)?.delete(userId)) show(channelId);
}

definePlugin({
    name: "TypingTweaks",
    description: "Show avatars and role colours in the typing indicator",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.zt, Devs.sadan, EquicordDevs.MrDiamond],
    isVencord: true,
    isModified: true,
    settings,

    stop() {
        for (const channelId of typing.keys()) setTypers?.(channelId, null);
        typing.clear();
    },

    // Before Phoenix, so its line finds the typer when it is first drawn.
    gatewayBefore: {
        TYPING_START(data: any) {
            const channelId = data?.channel_id;
            const userId = data?.user_id;
            if (typeof channelId !== "string" || typeof userId !== "string" || userId === UserStore.getCurrentUser()?.id) return;
            const relationship = RelationshipStore.getRelationship(userId);
            if (relationship?.type === 2 || relationship?.user_ignored) return;
            const user = data.member?.user ?? UserStore.getUser(userId);
            const name = data.member?.nick || (!data.guild_id && relationship?.nickname) || user?.global_name || user?.username;
            if (!name) return;
            let typers = typing.get(channelId);
            if (!typers) typing.set(channelId, typers = new Map());
            typers.set(userId, {
                id: userId,
                name,
                avatar: getUserAvatarUrl({ id: userId, avatar: user?.avatar }, 32, { guildId: data.guild_id, avatar: data.member?.avatar }),
                until: Date.now() + TYPING_MS,
            });
            show(channelId);
        },
        MESSAGE_CREATE(message: any) {
            if (typeof message?.channel_id === "string") stopTyping(message.channel_id, message.author?.id);
        },
    },
});
