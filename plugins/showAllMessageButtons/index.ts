import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { expandMessageButtons, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

// Phoenix's own Delete and Pin come with its expanded buttons.
const hidden = !!expandMessageButtons;

const settings = definePluginSettings({
    noShiftDelete: {
        type: OptionType.BOOLEAN,
        description: "Remove requirement to hold shift for deleting a message.",
        default: true,
        hidden,
    },
    noShiftPin: {
        type: OptionType.BOOLEAN,
        description: "Remove requirement to hold shift for pinning a message.",
        default: true,
        hidden,
    },
    noQuickReacts: {
        default: true,
        restartNeeded: true,
        type: OptionType.BOOLEAN,
        description: "Hide quick reacts. By default, showing the full menu hides quick react buttons.",
    },
});

definePlugin({
    name: "ShowAllMessageButtons",
    description: "Always show all message buttons no matter if you are holding the shift key or not.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Nuckyz],
    isVencord: true,
    settings,

    start() {
        expandMessageButtons?.(true);
    },
    stop() {
        expandMessageButtons?.(false);
    },

    messagePopoverButton: {
        icon: "icons/Pin.svg",
        render(message) {
            if (expandMessageButtons || !settings.store.noShiftPin) return null;
            return {
                label: message.pinned ? "Unpin Message" : "Pin Message",
                icon: "icons/Pin.svg",
                async onClick(event) {
                    if (!event.channelId || !event.messageId) {
                        showToast?.("ShowAllMessageButtons: select a message first.", "warning");
                        return;
                    }
                    const msg = await getContextMessage(event);
                    const isPinned = Boolean(msg?.pinned);
                    const req = isPinned
                        ? RestAPI.del(`/channels/${event.channelId}/pins/${event.messageId}`)
                        : RestAPI.put(`/channels/${event.channelId}/pins/${event.messageId}`);
                    void req
                        .then(() => updateMessage(event.channelId!, event.messageId!, { pinned: !isPinned }))
                        .catch(() => showToast?.("ShowAllMessageButtons: failed to update pin status.", "danger"));
                },
            };
        },
    },
});
