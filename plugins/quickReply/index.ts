import { addKeyListener, type KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { isPluginEnabled } from "@api/PluginManager";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, PermissionStore, RelationshipStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { closeEditor, closeReply, drawnWithin, editMessage, openChannel, replyToMessage } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const MentionOptions = {
    DISABLED: 0,
    ENABLED: 1,
    NO_REPLY_MENTION_PLUGIN: 2,
} as const;

const EPHEMERAL = 1 << 6;
const HISTORY = 100;
const DRAW_MS = 300;
// The message types Discord lets you reply to.
const REPLYABLE = new Set([0, 19, 20, 23]);

const settings = definePluginSettings({
    shouldMention: {
        type: OptionType.SELECT,
        description: "Ping reply by default",
        options: [
            { label: "Follow NoReplyMention plugin (if enabled)", value: MentionOptions.NO_REPLY_MENTION_PLUGIN, default: true },
            { label: "Enabled", value: MentionOptions.ENABLED },
            { label: "Disabled", value: MentionOptions.DISABLED },
        ],
    },
    ignoreBlockedAndIgnored: {
        type: OptionType.BOOLEAN,
        description: "Ignore messages by blocked/ignored users when navigating",
        default: true,
    },
});

let replyingTo: string | null = null;
let editing: string | null = null;

function reset(): void {
    replyingTo = null;
    editing = null;
}

function isHidden(userId: string): boolean {
    const relationship = RelationshipStore.getRelationship(userId);
    return relationship?.type === 2 || relationship?.user_ignored === true;
}

/** The message above or below `from`, the newest one when there is none, null past the end. */
function nextMessage(channelId: string, from: string | null, up: boolean, own: boolean): Record<string, any> | null {
    const me = UserStore.getCurrentUser()?.id;
    const skipHidden = settings.store.ignoreBlockedAndIgnored || isPluginEnabled("NoBlockedMessages");
    const messages = MessageStore.getMessages(channelId, HISTORY)
        .filter(message => !message.deleted
            && (!own || message.author?.id === me)
            && REPLYABLE.has(message.type ?? 0) && !((message.flags ?? 0) & EPHEMERAL)
            && !(skipHidden && isHidden(message.author?.id)))
        .sort((a, b) => BigInt(a.id) < BigInt(b.id) ? -1 : 1);
    const at = from === null ? -1 : messages.findIndex(message => message.id === from);
    if (at < 0) return messages.at(-1) ?? null;
    return messages[up ? at - 1 : at + 1] ?? null;
}

/** The reply draws the messages in view again, so one that is not drawn soon after is off screen. */
function jumpIfOffScreen(channel: Record<string, any>, messageId: string): void {
    setTimeout(() => {
        if (drawnWithin?.(messageId, DRAW_MS) === false) openChannel?.(channel.id, channel.guild_id, messageId);
    }, DRAW_MS);
}

function onKeydown(event: KeyboardEvent): void {
    const up = event.key === "ArrowUp";
    if (!up && event.key !== "ArrowDown") return;
    if (!event.ctrlKey || event.altKey || event.metaKey) return;
    const channelId = SelectedChannelStore.getChannelId();
    const channel = channelId && ChannelStore.getChannel(channelId);
    if (!channelId || !channel) return;
    if (channel.guild_id && !PermissionStore.can(PermissionsBits.SEND_MESSAGES, channel)) return;
    event.preventDefault();

    if (event.shiftKey) {
        const message = nextMessage(channelId, editing, up, true);
        if (!message) {
            // Where the editor can't be closed it stays open, and so does the place in the list.
            if (closeEditor?.(channelId)) editing = null;
            return;
        }
        editing = message.id;
        if (editMessage?.(channelId, message.id)) jumpIfOffScreen(channel, message.id);
        return;
    }
    const message = nextMessage(channelId, replyingTo, up, false);
    if (!message) {
        if (closeReply?.(channelId)) replyingTo = null;
        return;
    }
    replyingTo = message.id;
    const { shouldMention } = settings.store;
    const replied = replyToMessage?.(channelId, message.id, shouldMention === MentionOptions.NO_REPLY_MENTION_PLUGIN
        ? {}
        : { mention: shouldMention === MentionOptions.ENABLED });
    if (replied) jumpIfOffScreen(channel, message.id);
}

definePlugin({
    name: "QuickReply",
    description: "Reply to (ctrl + up/down) and edit (ctrl + shift + up/down) messages via keybinds",
    tags: ["Chat", "Shortcuts"],
    authors: [Devs.fawn, Devs.Ven, Devs.pylix],
    isVencord: true,
    settings,

    start() {
        addKeyListener("keydown", onKeydown);
    },

    stop() {
        removeKeyListener("keydown", onKeydown);
        reset();
    },

    gateway: {
        "equicord:channel-select": reset,
        MESSAGE_CREATE(message: any) {
            if (message?.author?.id === UserStore.getCurrentUser()?.id) replyingTo = null;
        },
        MESSAGE_UPDATE(message: any) {
            if (message?.id === editing) editing = null;
        },
    },
});
