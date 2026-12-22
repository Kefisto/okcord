import { isPluginEnabled } from "@api/PluginManager";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, PermissionStore, RelationshipStore } from "@api/Stores";
import { getUserAvatarUrl } from "@utils/avatars";
import { Devs, PermissionsBits } from "@utils/constants";
import { openUserProfile, setReactors, watchReactions } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const MAX_REACTIONS = 1000;
const FETCH_GAP_MS = 250;

interface Reaction {
    channelId: string;
    messageId: string;
    emoji: string;
    burst: boolean;
    /** Null until they are fetched. */
    users: Map<string, Reactor> | null;
}

interface Reactor {
    avatar: string;
    name: string;
}

const reactorOf = (user: any): Reactor => ({
    avatar: getUserAvatarUrl(user, 32),
    name: RelationshipStore.getRelationship(user.id)?.nickname || user.global_name || user.username || "",
});

const reactions = new Map<string, Reaction>();
let queue: Reaction[] = [];
let timer: number | undefined;

const settings = definePluginSettings({
    clickableAvatars: {
        description: "While this is enabled, clicking a reacting user's avatar will open their profile instead of adding the reaction",
        type: OptionType.BOOLEAN,
        default: true,
        onChange: showAll,
    },
    reactionLimit: {
        description: "Only show for messages with at most this many reactions",
        type: OptionType.SLIDER,
        markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        default: 8,
        onChange: showAll,
    },
    reactorLimit: {
        description: "Only show for reactions with at most this many users who reacted (0 to always show)",
        type: OptionType.NUMBER,
        default: 0,
        onChange: showAll,
    },
    disableReadOnlyChannels: {
        description: "Disable showing for messages sent in channels that you cannot send messages, such as announcement channels",
        type: OptionType.BOOLEAN,
        default: false,
        onChange: showAll,
    },
});

const keyOf = (messageId: string, emoji: string, burst: boolean) => `${messageId}:${emoji}:${burst}`;
const emojiOf = (emoji: any): string => String(emoji?.id ?? emoji?.name ?? "");

function isShown({ channelId, messageId }: Reaction): boolean {
    const channel = ChannelStore.getChannel(channelId);
    if (settings.store.disableReadOnlyChannels && channel?.guild_id
        && !PermissionStore.can(PermissionsBits.SEND_MESSAGES, channel)) return false;
    const count = MessageStore.getMessage(channelId, messageId)?.reactions?.length ?? 0;
    return count <= settings.store.reactionLimit;
}

function show(reaction: Reaction): void {
    let users = isShown(reaction) ? [...reaction.users ?? []] : [];
    if (isPluginEnabled("NoBlockedMessages")) {
        users = users.filter(([id]) => {
            const relationship = RelationshipStore.getRelationship(id);
            return relationship?.type !== 2 && !relationship?.user_ignored;
        });
    }
    const { reactorLimit } = settings.store;
    if (reactorLimit && users.length > reactorLimit) users = [];
    setReactors?.(reaction.messageId, reaction.emoji, reaction.burst, users.map(([id, reactor]) => ({ id, ...reactor })), settings.store.clickableAvatars);
}

function showAll(): void {
    for (const reaction of reactions.values()) {
        if (reaction.users) show(reaction);
        else enqueue(reaction);
    }
}

function enqueue(reaction: Reaction): void {
    if (queue.includes(reaction) || !isShown(reaction)) return;
    // The reaction drawn last is the one on screen.
    queue.unshift(reaction);
    timer ??= setTimeout(fetchNext, 0);
}

async function fetchNext(): Promise<void> {
    const reaction = queue.shift();
    if (!reaction) {
        timer = undefined;
        return;
    }
    let wait = FETCH_GAP_MS;
    try {
        const name = /^\d{15,}$/.test(reaction.emoji) ? `_:${reaction.emoji}` : reaction.emoji;
        const { body } = await RestAPI.get({
            url: `/channels/${reaction.channelId}/messages/${reaction.messageId}/reactions/${encodeURIComponent(name)}`,
            query: { limit: 100, type: reaction.burst ? 1 : 0 },
        });
        if (Array.isArray(body)) {
            reaction.users = new Map(body.map((user: any) => [user.id, reactorOf(user)]));
            show(reaction);
        }
    } catch (error: any) {
        const after = Number(error?.body?.retry_after);
        if (error?.status === 429) {
            wait = Math.max(after * 1000 || 5000, FETCH_GAP_MS);
            queue.unshift(reaction);
        }
    }
    if (timer !== undefined) timer = setTimeout(fetchNext, wait);
}

function forget(messageId: string): void {
    for (const [key, reaction] of reactions) if (reaction.messageId === messageId) reactions.delete(key);
    queue = queue.filter(reaction => reaction.messageId !== messageId);
}

definePlugin({
    name: "WhoReacted",
    description: "Renders the avatars of users who reacted to a message",
    tags: ["Reactions", "Chat", "Appearance"],
    authors: [Devs.Ven, Devs.KannaDev, Devs.newwares, Devs.paige, Devs.BioTomateDE],
    isVencord: true,
    settings,

    start() {
        watchReactions?.(true);
    },

    stop() {
        watchReactions?.(false);
        clearTimeout(timer);
        timer = undefined;
        queue = [];
        reactions.clear();
    },

    gateway: {
        "equicord:reaction-shown"({ channelId, messageId, emoji, burst }: { channelId: string | null; messageId: string; emoji: string; burst: boolean; }) {
            if (!channelId) return;
            const key = keyOf(messageId, emoji, burst);
            let reaction = reactions.get(key);
            if (!reaction) {
                if (reactions.size >= MAX_REACTIONS) reactions.delete(reactions.keys().next().value!);
                reactions.set(key, reaction = { channelId, messageId, emoji, burst, users: null });
            }
            if (reaction.users) show(reaction);
            else enqueue(reaction);
        },
        "equicord:reactor-click"({ messageId, userId }: { messageId: string; userId: string; }) {
            const channelId = [...reactions.values()].find(reaction => reaction.messageId === messageId)?.channelId;
            openUserProfile?.(userId, channelId && ChannelStore.getChannel(channelId)?.guild_id);
        },
        MESSAGE_REACTION_ADD(data: any) {
            const reaction = reactions.get(keyOf(data.message_id, emojiOf(data.emoji), data.burst === true));
            if (!reaction?.users) return;
            const user = data.member?.user ?? { ...equicord.stores.user(data.user_id), id: data.user_id };
            reaction.users.set(data.user_id, reactorOf(user));
            show(reaction);
        },
        MESSAGE_REACTION_REMOVE(data: any) {
            const reaction = reactions.get(keyOf(data.message_id, emojiOf(data.emoji), data.burst === true));
            if (reaction?.users?.delete(data.user_id)) show(reaction);
        },
        MESSAGE_REACTION_REMOVE_ALL({ message_id }: any) {
            forget(message_id);
        },
        MESSAGE_REACTION_REMOVE_EMOJI(data: any) {
            for (const burst of [false, true]) reactions.delete(keyOf(data.message_id, emojiOf(data.emoji), burst));
        },
        MESSAGE_DELETE({ id }: any) {
            forget(id);
        },
    },
});
