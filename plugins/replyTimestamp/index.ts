import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { setReplyText, watchReplies } from "@utils/native";
import { formatCalendar, formatTime, isSameDay } from "@utils/time";
import definePlugin from "@utils/types";

import { timestampFromSnowflake } from "../shared/snowflake";

const FORWARD = 1;
const MOST_SHOWN = 500;

/** The channels of the replies shown last, by message. */
const shown = new Map<string, string>();

function showTime(channelId: string, messageId: string): void {
    const message = MessageStore.getMessage(channelId, messageId);
    const reference = message?.message_reference;
    // Null once the message is deleted.
    if (!reference?.message_id || reference.type === FORWARD || message?.referenced_message === null) return;
    const sent = timestampFromSnowflake(reference.message_id);
    setReplyText?.(messageId, isSameDay(sent, timestampFromSnowflake(messageId)) ? formatTime(sent) : formatCalendar(sent));
}

definePlugin({
    name: "ReplyTimestamp",
    description: "Shows a timestamp on replied-message previews",
    tags: ["Chat", "Appearance"],
    authors: [Devs.Kyuuhachi],
    isVencord: true,
    start() {
        watchReplies?.(true);
    },
    stop() {
        watchReplies?.(false);
        shown.clear();
    },
    gateway: {
        "equicord:reply-shown"({ channelId, messageId }) {
            shown.delete(messageId);
            if (shown.size >= MOST_SHOWN) shown.delete(shown.keys().next().value!);
            shown.set(messageId, channelId);
            showTime(channelId, messageId);
        },
        // The clock can change, and the account settings come after the first messages.
        USER_SETTINGS_PROTO_UPDATE() {
            for (const [messageId, channelId] of shown) showTime(channelId, messageId);
        },
    },
});
