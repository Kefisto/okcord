import { updateMessage } from "@api/MessageUpdater";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

type Message = Record<string, any>;

const SPOILER_OR_CODE = /```[\s\S]*?```|`[^`]+`|\|\|([\s\S]+?)\|\|/g;
const SPOILER_FILE = "SPOILER_";
const IS_SPOILER = 1 << 3;
// Phoenix takes 64 local updates at a time.
const MOST_AT_ONCE = 50;

/** What the spoilers of a message were, for when it is edited. */
const revealed = new Map<string, { content: string; shown: string; }>();

const withoutMarkers = (content: string) => content.replace(SPOILER_OR_CODE, (all, inner?: string) => inner ?? all);

const isSpoiler = (attachment: any) => attachment?.filename?.startsWith(SPOILER_FILE) || (attachment?.flags & IS_SPOILER) !== 0;

function reveal(message: Message): boolean {
    const patch: Message = {};
    const content = message.content ?? "";
    const shown = withoutMarkers(content);
    if (shown !== content) {
        patch.content = shown;
        revealed.set(message.id, { content, shown });
    }
    if (message.attachments?.some(isSpoiler)) {
        patch.attachments = message.attachments.map((attachment: any) => isSpoiler(attachment) ? {
            ...attachment,
            filename: attachment.filename.replace(SPOILER_FILE, ""),
            flags: attachment.flags & ~IS_SPOILER,
        } : attachment);
    }
    return Object.keys(patch).length > 0 && updateMessage(message.channel_id, message.id, patch);
}

function hideAgain(message: { content: string; }, { content, shown }: { content: string; shown: string; }): void {
    if (message.content === shown) {
        message.content = content;
        return;
    }
    for (const [all, inner] of content.matchAll(SPOILER_OR_CODE)) {
        // Only where it is clear which part of the new text was the spoiler.
        if (inner && message.content.split(inner).length === 2) message.content = message.content.replace(inner, () => all);
    }
}

definePlugin({
    name: "RevealAllSpoilers",
    description: "Reveal all spoilers in a message by Ctrl-clicking a spoiler, or in the chat with Ctrl+Shift-click",
    tags: ["Accessibility", "Chat", "Shortcuts", "Utility"],
    authors: [Devs.whqwert],
    isVencord: true,
    stop() {
        revealed.clear();
    },
    onMessageClick(message, _channel, event) {
        if (!event.ctrlKey && !event.metaKey) return;
        // Only on a message that has one, like the original.
        if (!reveal(message) || !event.shiftKey) return;
        let count = 1;
        for (const other of MessageStore.getMessages(message.channel_id)) {
            if (count >= MOST_AT_ONCE) break;
            if (other.id !== message.id && reveal(other)) count++;
        }
    },
    onBeforeMessageEdit(_channelId, messageId, message) {
        const spoilers = revealed.get(messageId);
        if (spoilers) hideAgain(message, spoilers);
        revealed.delete(messageId);
    },
});
