import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { Auth, fetchCurrentUser, getReviews, initAuth, NotificationType, readNotification, ReviewDBCurrentUser, ReviewType } from "./api";
import { openReviewsModal } from "./modals";
import { settings } from "./settings";

const previews = new Map<string, { at: number; node: Equicord.UiNode | null; }>();
let running = false;
let startupTimer: number | undefined;

function showNotification(notification: NonNullable<ReviewDBCurrentUser["notification"]>) {
    const isBan = notification.type === NotificationType.Ban;
    const modal = openModal({
        title: notification.title,
        size: "md",
        body: { type: "text", text: notification.content },
        footer: [
            ...(isBan ? [{ label: "Appeal", action: "appeal", variant: "secondary" as const }] : []),
            { label: isBan ? "Ok" : "OK", action: "ok", variant: "primary" },
        ],
        onAction(action) {
            if (action === "appeal") {
                const query = new URLSearchParams({ token: Auth.token ?? "", page: "dashboard/appeal" });
                openExternal?.(`https://reviewdb.mantikafasi.dev/api/redirect?${query}`);
            }
            modal.close();
        },
    });
    void readNotification(notification.id);
}

async function checkNewReviews() {
    startupTimer = undefined;
    if (!running || !Auth.token) return;
    const user = await fetchCurrentUser();
    if (!running || !user) return;

    const newest = user.lastReviewID;
    if (settings.store.notifyReviews && newest) {
        const seen = Storage.get<number>("lastReviewId", 0);
        if (seen && seen < newest) showToast?.("You have new reviews on your profile!");
        Storage.set("lastReviewId", newest);
    }
    if (user.notification) showNotification(user.notification);
}

async function connect() {
    await initAuth();
    clearTimeout(startupTimer);
    if (running) startupTimer = setTimeout(checkNewReviews, 4000);
}

function openUserReviews(userId: string) {
    openReviewsModal(userId, UserStore.getUser(userId)?.username ?? userId, ReviewType.User);
}

const guildPopoutPatch: NavContextMenuPatchCallback = (children, context) => {
    const guildId = context.guildId ?? (context.channelId && ChannelStore.getChannel(context.channelId)?.guild_id);
    if (!guildId) return;
    children.push({
        id: "vc-rdb-server-reviews",
        label: "View Reviews",
        icon: "icons/LinkExternalSmall.svg",
        onClick: () => openReviewsModal(guildId, GuildStore.getGuild(guildId)?.name ?? guildId, ReviewType.Server),
    });
};

const userContextPatch: NavContextMenuPatchCallback = (children, { userId }) => {
    if (!userId) return;
    children.push({
        id: "vc-rdb-user-reviews",
        label: "View Reviews",
        icon: "icons/LinkExternalSmall.svg",
        onClick: () => openUserReviews(userId),
    });
};

definePlugin({
    name: "ReviewDB",
    description: "Review other users (Adds a new settings to profiles)",
    tags: ["Friends", "Servers"],
    authors: [Devs.mantikafasi, Devs.Ven],
    isVencord: true,
    isModified: true,
    settings,

    contextMenus: {
        "guild-header-popout": guildPopoutPatch,
        "guild-context": guildPopoutPatch,
        "user-context": userContextPatch,
        "user-profile-actions": userContextPatch,
        "user-profile-overflow-menu": userContextPatch,
    },

    renderProfileCollection: {
        priority: 2,
        async render({ user }) {
            const cached = previews.get(user.id);
            if (cached && Date.now() - cached.at < 60_000) return cached.node;
            const data = await getReviews(user.id, { limit: 4, showWarning: settings.store.showWarning }).catch(() => undefined);
            if (!running) return null;
            const node: Equicord.UiNode = {
                type: "profile_collection",
                label: data?.hasOptedOut ? "User Reviews (User opted out)" : "User Reviews",
                action: data?.hasOptedOut ? "" : user.id,
                count: data?.reviewCount ?? 0,
                previews: (data?.reviews ?? []).filter(review => review.id !== 0 && review.type !== ReviewType.System).slice(0, 3).map(({ sender }) => ({
                    userId: sender.discordID,
                    src: sender.profilePhoto,
                    text: sender.username.slice(0, 1).toUpperCase() || "?",
                })),
            };
            if (previews.size >= 128) previews.delete(previews.keys().next().value!);
            // A failed request is asked again the next time the profile shows.
            if (data) previews.set(user.id, { at: Date.now(), node });
            return node;
        },
    },

    start() {
        running = true;
        void connect();
    },

    gateway: {
        READY: connect,
        "equicord:extension-click"(event: Equicord.UiClickEvent) {
            if (event.slot === "profile_collection" && event.owner === "ReviewDB" && event.action) openUserReviews(event.action);
        },
    },

    stop() {
        running = false;
        clearTimeout(startupTimer);
        startupTimer = undefined;
        previews.clear();
    },
});
