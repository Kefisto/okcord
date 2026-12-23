import { pickFiles, readClipboardFiles } from "@api/Files";
import { addKeyListener, type KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, MessageStore, PermissionStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { log } from "@utils/Logger";
import { clipboardHasFiles, editingMessage, showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { uploadFiles } from "@utils/upload";
import { getRestMessage } from "../viewRaw/messageContext";

async function chooseAttachments(channelId: string, messageId: string, existingAttachmentCount: number) {
    const files = await pickFiles({ accept: "*/*", multiple: true });
    if (files?.length) await addAttachments(channelId, messageId, existingAttachmentCount, files);
}

async function addAttachments(channelId: string, messageId: string, existingAttachmentCount: number, files: { name: string; bytes: Uint8Array; }[]) {
    if (files.length + existingAttachmentCount > 10) {
        const remaining = 10 - existingAttachmentCount;
        if (remaining <= 0) {
            showToast?.("You cannot add more attachments to this message.", "critical");
            return;
        }

        showToast?.(`You can only add ${remaining} more ${remaining === 1 ? "attachment" : "attachments"} to this message.`, "critical");
        return;
    }

    showToast?.("Uploading, this can take a while...");

    try {
        const added = await uploadFiles(channelId, files);
        // Discord deletes every attachment missing from the list, and other plugins may hide some from the cache.
        const message = await getRestMessage(channelId, messageId);
        if (!message) throw new Error("The message is gone.");
        if ((message.attachments?.length ?? 0) + files.length > 10) throw new Error("The message has too many attachments.");
        await RestAPI.patch({
            url: `/channels/${channelId}/messages/${messageId}`,
            body: { attachments: [...message.attachments ?? [], ...added] },
        });
    } catch (e) {
        log.error("Failed to add attachments", e);
        showToast?.("Failed to add the attachments.", "critical");
        return;
    }

    showToast?.(`${files.length === 1 ? "Attachment" : "Attachments"} added successfully!`, "success");
}

function canAddAttachments(msg: Record<string, any>) {
    return (
        [0, 19].includes(msg.type) &&
        !(Number(msg.flags) & (1 << 13)) &&
        UserStore.getCurrentUser()?.id === msg.author?.id &&
        (msg.attachments?.length ?? 0) < 10
    );
}

/** Phoenix would put what is pasted into the message box, also while a message is being edited. */
function onKeyDown(event: KeyboardEvent): void {
    if (event.repeat || !event.ctrlKey || event.altKey || event.shiftKey || event.code !== "KeyV") return;
    const channelId = SelectedChannelStore.getChannelId();
    const messageId = channelId && editingMessage?.(channelId);
    if (!messageId || !clipboardHasFiles?.()) return;
    const message = MessageStore.getMessage(channelId, messageId);
    if (!message || !canAddAttachments(message)) return;
    event.preventDefault();
    void readClipboardFiles().then(
        files => files.length ? addAttachments(channelId, messageId, message.attachments?.length ?? 0, files) : undefined,
        error => {
            log.error("Failed to read the clipboard", error);
            showToast?.("Failed to read the clipboard.", "critical");
        },
    );
}

definePlugin({
    name: "AddAttachments",
    description: "Allows you to add new attachments while editing messages",
    authors: [Devs.Lumap],
    isVencord: true,

    start() {
        if (editingMessage) addKeyListener("keydown", onKeyDown);
    },

    stop() {
        removeKeyListener("keydown", onKeyDown);
    },

    messagePopoverButton: {
        icon: "icons/Upload.svg",
        render(msg) {
            if (!canAddAttachments(msg)) return null;

            const channel = ChannelStore.getChannel(msg.channel_id);
            if (channel?.type !== 1 && channel?.type !== 3 && !PermissionStore.can(PermissionsBits.SEND_MESSAGES, channel)) return null;

            return {
                label: "Add Attachments",
                icon: "icons/Upload.svg",
                onClick: () => void chooseAttachments(msg.channel_id, msg.id, msg.attachments?.length ?? 0)
            };
        },
    },
});
