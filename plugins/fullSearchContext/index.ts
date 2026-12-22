import { RestAPI } from "@api/RestAPI";
import { ChannelStore, FrecencyStore, MessageStore, PermissionStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, PermissionsBits } from "@utils/constants";
import { editMessage, openChannel, replyToMessage, speak } from "@utils/native";
import definePlugin from "@utils/types";

import { getContextMessage } from "../viewRaw/messageContext";

/** Rows only the menu of a message in the chat has. */
const CHAT_ONLY = ["Reply", "Forward", "Add Reaction", "Copy Text"];
const REACTIONS = ["👍", "❤️", "😂", "😮", "😢"];
const MOST_REACTIONS = 10;
const OPEN_TRIES = 20;
const OPEN_GAP_MS = 150;

function whenOpen(run: () => boolean | undefined, tries = OPEN_TRIES): void {
    if (tries > 0 && !run()) setTimeout(() => whenOpen(run, tries - 1), OPEN_GAP_MS);
}

function inChat(channelId: string, guildId: string | undefined, messageId: string, command: () => boolean | undefined): void {
    openChannel?.(channelId, guildId, messageId);
    // The channel has to be open with the message loaded.
    whenOpen(() => MessageStore.getMessage(channelId, messageId) !== undefined && command());
}

function react(channelId: string, messageId: string, emoji: string): void {
    void RestAPI.put(`/channels/${channelId}/messages/${messageId}/reactions/${encodeURIComponent(emoji)}/@me`).catch(() => {});
}

/** Custom favorites are only known by id, which a reaction can't be made from. */
function reactions(): string[] {
    const favorites = (FrecencyStore.getCurrentValue()?.favoriteEmojis ?? []).filter(emoji => /\p{Extended_Pictographic}/u.test(emoji));
    return [...new Set([...favorites, ...REACTIONS])].slice(0, MOST_REACTIONS);
}

definePlugin({
    name: "FullSearchContext",
    description: "Makes the message context menu in message search results have all options you'd expect",
    tags: ["Utility"],
    authors: [Devs.Ven, Devs.Aria],
    isVencord: true,
    contextMenus: {
        "message-actions"(children, context) {
            const { channelId, guildId, messageId, userId } = context;
            const labels = children.flat().map(row => row?.label);
            if (!channelId || !messageId || CHAT_ONLY.some(label => labels.includes(label))) return;

            const channel = ChannelStore.getChannel(channelId);
            const can = (permission: bigint) => !guildId || !!channel && PermissionStore.can(permission, channel);
            const rows: Equicord.ContextMenuRow[] = [];
            if (can(PermissionsBits.ADD_REACTIONS)) {
                rows.push({
                    id: "vc-full-search-react",
                    label: "Add Reaction",
                    icon: "icons/Reaction.svg",
                    children: reactions().map(emoji => ({ id: `react-${emoji}`, label: emoji, onClick: () => react(channelId, messageId, emoji) })),
                });
            }
            if (editMessage && userId === UserStore.getCurrentUser()?.id) {
                rows.push({
                    id: "vc-full-search-edit",
                    label: "Edit Message",
                    icon: "icons/Pencil.svg",
                    onClick: () => inChat(channelId, guildId, messageId, () => editMessage?.(channelId, messageId)),
                });
            }
            if (replyToMessage && can(PermissionsBits.SEND_MESSAGES)) {
                rows.push({
                    id: "vc-full-search-reply",
                    label: "Reply",
                    icon: "icons/ArrowAngleLeftUp.svg",
                    onClick: event => inChat(channelId, guildId, messageId, () => replyToMessage?.(channelId, messageId, { shift: event.shiftKey })),
                });
            }
            rows.push({
                id: "vc-full-search-copy-text",
                label: "Copy Text",
                icon: "icons/Copy.svg",
                async onClick() {
                    const content = (await getContextMessage(context))?.content;
                    if (content) copyToClipboard?.(content);
                },
            });
            if (speak) {
                rows.push({
                    id: "vc-full-search-speak",
                    label: "Speak Message",
                    async onClick() {
                        const content = (await getContextMessage(context))?.content;
                        if (content) speak?.(content);
                    },
                });
            }
            children.unshift(rows);
            if (userId && !labels.includes("Copy Author ID")) {
                children.push([{ id: "vc-full-search-copy-author-id", label: "Copy Author ID", onClick: () => copyToClipboard?.(userId) }]);
            }
        },
    },
});
