import { addChatBarButton, openChatBarButtonMenu, removeChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { removeCancelledMessage } from "@api/MessageEvents";
import { isPluginEnabled } from "@api/PluginManager";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, GuildStore, SelectedChannelStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { holdPickedStickers, showToast } from "@utils/native";
import definePlugin from "@utils/types";

const BUTTON = "sticker-paste";
const MESSAGES = /^\/channels\/(\d+)\/messages(?:\?|$)/;

// Phoenix has its own way to keep a sticker in the message box. Where that is not found the send is held here, and the
// sticker goes out with your next message.
const held = new Map<string, string[]>();
let shown = false;

function stickerName(id: string): string {
    for (const guild of GuildStore.getGuilds()) {
        const sticker = guild.stickers?.find((entry: any) => entry?.id === id);
        if (sticker) return sticker.name;
    }
    return "Sticker";
}

/** FakeNitro turns a sticker of another server into a link while it is sent, which a held one would get past. */
function goesToFakeNitro(channelId: string, stickerIds: readonly string[]): boolean {
    if (!isPluginEnabled("FakeNitro")) return false;
    const here = ChannelStore.getChannel(channelId)?.guild_id;
    return GuildStore.getGuilds().some(guild => guild.id !== here && guild.stickers?.some((entry: any) => stickerIds.includes(entry?.id)));
}

function release(channelId: string): void {
    held.delete(channelId);
    showHeld();
}

function sendNow(channelId: string): void {
    const stickers = held.get(channelId);
    release(channelId);
    if (!stickers) return;
    RestAPI.post({ url: `/channels/${channelId}/messages`, body: { content: "", sticker_ids: stickers } })
        .catch(() => showToast?.("Failed to send the sticker.", "critical"));
}

/** A button in the message box stands for the sticker while it waits. */
function showHeld(channelId = SelectedChannelStore.getChannelId()): void {
    const stickers = channelId ? held.get(channelId) : undefined;
    if (!stickers) {
        if (shown) removeChatBarButton(BUTTON);
        shown = false;
        return;
    }
    const tooltip = `${stickers.map(stickerName).join(", ")} will be sent with your message`;
    if (shown) return void updateChatBarButton(BUTTON, { tooltip });
    shown = true;
    addChatBarButton(BUTTON, {
        icon: "icons/StickerMinus.svg",
        label: "Sticker",
        tooltip,
        active: true,
        color: "brand",
        onClick({ channelId = SelectedChannelStore.getChannelId() }) {
            if (!channelId) return;
            openChatBarButtonMenu(BUTTON, [
                { id: "send", label: "Send Sticker Now", action: () => sendNow(channelId) },
                { id: "remove", label: "Remove Sticker", action: () => release(channelId) },
            ]);
        },
    });
}

definePlugin({
    name: "StickerPaste",
    description: "Makes picking a sticker in the sticker picker insert it into the chatbox instead of instantly sending",
    tags: ["Emotes", "Chat"],
    authors: [Devs.ImBanana],
    isVencord: true,

    start() {
        holdPickedStickers?.(true);
    },

    stop() {
        holdPickedStickers?.(false);
        held.clear();
        shown = false;
    },

    gateway: {
        "equicord:channel-select"({ channelId }: { channelId: string; }) {
            showHeld(channelId);
        },
    },

    onBeforeMessageSend(channelId, message, { stickerIds, uploads }) {
        if (holdPickedStickers || !stickerIds.length || message.content.trim() || uploads.length || goesToFakeNitro(channelId, stickerIds)) return;
        held.set(channelId, [...stickerIds]);
        removeCancelledMessage(channelId, message);
        showHeld(channelId);
        return { cancel: true };
    },

    onBeforeRestRequest({ method, url, body }) {
        const channelId = method === "POST" && body ? MESSAGES.exec(url)?.[1] : undefined;
        const stickers = channelId ? held.get(channelId) : undefined;
        if (!channelId || !stickers || body.sticker_ids?.length) return;
        body.sticker_ids = stickers;
        release(channelId);
    },
});
