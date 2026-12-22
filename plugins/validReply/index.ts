import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const msgCache = new Map<string, Record<string, any>>();
const deletedReplies = new Set<string>();
const inFlight = new Set<string>();
const waiters = new Map<string, Array<{ channelId: string; messageId: string }>>();
/** Replies whose message Discord left out, fetched once the reply is hovered. */
const unresolved = new Map<string, { channelId: string; refChannelId: string; refId: string; }>();
const MAX_UNRESOLVED = 1000;
let running = false;

function rememberMessage(msg: Record<string, any>): void {
    if (typeof msg?.channel_id !== "string" || typeof msg?.id !== "string") return;
    const key = `${msg.channel_id}:${msg.id}`;
    deletedReplies.delete(key);
    if (msgCache.size >= 1500) {
        const oldest = msgCache.keys().next().value;
        if (oldest !== undefined) msgCache.delete(oldest);
    }
    msgCache.set(key, msg);
}

function addWaiter(key: string, channelId?: string, messageId?: string): void {
    if (!channelId || !messageId) return;
    const list = waiters.get(key) ?? [];
    if (!list.some(w => w.channelId === channelId && w.messageId === messageId)) {
        list.push({ channelId, messageId });
        waiters.set(key, list);
    }
}

function prefetchReply(channelId: string, messageId: string, parentChannelId?: string, parentMessageId?: string): void {
    const key = `${channelId}:${messageId}`;
    if (msgCache.has(key)) return;
    addWaiter(key, parentChannelId, parentMessageId);
    if (inFlight.has(key)) return;
    inFlight.add(key);
    RestAPI.get<any>({ url: `/channels/${channelId}/messages?limit=1&around=${messageId}` })
        .then(res => {
            if (!running) return;
            const list = Array.isArray(res.body) ? res.body : [];
            if (!list.length) return;
            const found = list.find((m: any) => m?.id === messageId);
            // Discord answers with the closest message. Null is what it sends for a deleted one.
            for (const w of waiters.get(key) ?? []) {
                unresolved.delete(w.messageId);
                updateMessage(w.channelId, w.messageId, { referenced_message: found ?? null });
            }
            if (found) {
                rememberMessage(found);
            } else {
                if (deletedReplies.size >= 500) {
                    const oldest = deletedReplies.values().next().value;
                    if (oldest !== undefined) deletedReplies.delete(oldest);
                }
                deletedReplies.add(key);
            }
        })
        .catch(() => {})
        .finally(() => {
            inFlight.delete(key);
            waiters.delete(key);
        });
}

function hydrateReply(msg: Record<string, any>, fetchMissing = true): boolean {
    // Null already says that the message was deleted.
    if (!msg?.message_reference?.message_id || msg.referenced_message !== undefined) return false;
    if (msg.message_reference.type === 1) return false;
    const chId = String(msg.message_reference.channel_id ?? msg.channel_id ?? "");
    const refId = String(msg.message_reference.message_id);
    if (!chId || !refId) return false;
    const key = `${chId}:${refId}`;
    const cached = msgCache.get(key) ?? MessageStore.getMessage(chId, refId);
    if (cached) {
        msg.referenced_message = cached;
        return true;
    }
    if (deletedReplies.has(key)) {
        msg.referenced_message = null;
        return true;
    }
    if (typeof msg.id === "string" && typeof msg.channel_id === "string") {
        if (unresolved.size >= MAX_UNRESOLVED) unresolved.delete(unresolved.keys().next().value!);
        unresolved.set(msg.id, { channelId: msg.channel_id, refChannelId: chId, refId });
    }
    if (fetchMissing) prefetchReply(chId, refId, typeof msg.channel_id === "string" ? msg.channel_id : undefined, typeof msg.id === "string" ? msg.id : undefined);
    return false;
}

definePlugin({
    name: "ValidReply",
    description: 'Fixes "Message could not be loaded" upon hovering over the reply',
    authors: [Devs.newwares],
    isVencord: true,
    tags: ["Chat", "Utility"],

    start() {
        running = true;
    },

    stop() {
        running = false;
        msgCache.clear();
        deletedReplies.clear();
        inFlight.clear();
        waiters.clear();
        unresolved.clear();
    },

    // Phoenix asks for hover buttons once the pointer is on a message, which is when the original fetches too.
    messagePopoverButton: {
        render(message) {
            const reply = unresolved.get(message.id);
            if (reply) prefetchReply(reply.refChannelId, reply.refId, reply.channelId, message.id);
            return null;
        },
    },

    gateway: {
        MESSAGE_DELETE(data: { channel_id?: string; id?: string }) {
            if (typeof data?.channel_id === "string" && typeof data?.id === "string") {
                const key = `${data.channel_id}:${data.id}`;
                msgCache.delete(key);
                deletedReplies.add(key);
            }
        },
        MESSAGE_DELETE_BULK(data: { channel_id?: string; ids?: string[] }) {
            if (typeof data?.channel_id === "string" && Array.isArray(data?.ids)) {
                for (const id of data.ids) {
                    if (typeof id === "string") {
                        const key = `${data.channel_id}:${id}`;
                        msgCache.delete(key);
                        deletedReplies.add(key);
                    }
                }
            }
        },
    },

    // Discord already sends the replies of a history page it can load, so none are fetched for it.
    rewriteHistory(msg: Record<string, any>) {
        rememberMessage(msg);
        if (hydrateReply(msg, false)) return msg;
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            rememberMessage(msg);
            if (hydrateReply(msg)) return msg;
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (typeof msg?.channel_id === "string" && typeof msg?.id === "string") {
                const key = `${msg.channel_id}:${msg.id}`;
                const prev = msgCache.get(key);
                if (prev) msgCache.set(key, { ...prev, ...msg });
            }
            if (hydrateReply(msg)) return msg;
        },
    },
});
