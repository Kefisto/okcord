import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { setReplyText, watchReplies } from "@utils/native";
import { formatCalendar, formatTime, isSameDay } from "@utils/time";
import definePlugin from "@utils/types";

import { timestampFromSnowflake } from "../shared/snowflake";

const FORWARD = 1;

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
    },
    gateway: {
        "equicord:reply-shown"({ channelId, messageId }) {
            const message = MessageStore.getMessage(channelId, messageId);
            const reference = message?.message_reference;
            // Null once the message is deleted.
            if (!reference?.message_id || reference.type === FORWARD || message?.referenced_message === null) return;
            const sent = timestampFromSnowflake(reference.message_id);
            setReplyText?.(messageId, isSameDay(sent, timestampFromSnowflake(messageId)) ? formatTime(sent) : formatCalendar(sent));
        },
    },
});
