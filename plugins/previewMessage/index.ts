import { addChatBarButton } from "@api/ChatButtons";
import { sendBotMessage } from "@api/Commands";
import { DraftStore, DraftType, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { draftUploads, watchDraftUploads } from "@utils/native";
import definePlugin from "@utils/types";

let removeBtn: (() => void) | undefined;

function preview(channelId?: string) {
    if (!channelId) return;
    const content = DraftStore.getDraft(channelId, DraftType.ChannelMessage);
    // Phoenix finds the file behind the address for as long as it waits in the message box.
    const attachments = draftUploads?.(channelId).map(({ url, ...upload }) => ({ ...upload, url, proxy_url: url })) ?? [];
    if (!content && !attachments.length) return;
    sendBotMessage(channelId, { content, attachments, author: UserStore.getCurrentUser() });
}

function update(channelId: string | null | undefined, draft = channelId ? DraftStore.getDraft(channelId, DraftType.ChannelMessage) : "") {
    setVisible(draft.length > 0 || !!channelId && !!draftUploads?.(channelId).length);
}

function setVisible(visible: boolean) {
    if (visible === !!removeBtn) return;
    if (!visible) {
        removeBtn?.();
        removeBtn = undefined;
        return;
    }
    removeBtn = addChatBarButton("preview-message", {
        chat: "any",
        icon: "icons/Eye.svg",
        tooltip: "Preview Message",
        color: "default",
        onClick: event => preview(event.channelId),
    });
}

definePlugin({
    name: "PreviewMessage",
    description: "Lets you preview your message before sending it.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Aria],
    isVencord: true,

    start() {
        watchDraftUploads?.(true);
        update(SelectedChannelStore.getChannelId());
    },

    stop() {
        watchDraftUploads?.(false);
        setVisible(false);
    },

    gateway: {
        "equicord:draft-change"({ channelId, draft }: { channelId: string; draft: string; }) {
            update(channelId, draft);
        },
        "equicord:draft-uploads"({ channelId }: { channelId: string; }) {
            update(channelId);
        },
    },
});
