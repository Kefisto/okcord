import { RelationshipStore, UserStore } from "@api/Stores";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import {
    addReview, Auth, authorize, deleteReview, fetchBlocks, getReviews, reportReview, Review, ReviewDBUser, REVIEWS_PER_PAGE,
    ReviewType, setBlocked, UserReviewsData, UserType, voteReview,
} from "./api";
import { settings } from "./settings";

const LONG_COMMENT = 200;

function photo(user: ReviewDBUser, size: number): Equicord.UiNode {
    return user.profilePhoto
        ? { type: "image", src: user.profilePhoto, size, radius: size / 2 }
        : { type: "avatar", userId: user.discordID, name: user.username, size };
}

export function openReviewsModal(targetId: string, name: string, type: ReviewType) {
    let data: UserReviewsData | undefined;
    let error = "";
    let page = 1;
    let comment = "";
    let sent = 0;
    let busy = false;
    let closed = false;
    let authorizing = false;
    let pending: { question: string; label: string; run(): Promise<unknown>; } | undefined;
    const expanded = new Set<number>();

    const myId = String(UserStore.getCurrentUser()?.id ?? "");
    const shown = () => {
        const all = data?.reviews ?? [];
        const blocked = settings.store.hideBlockedUsers
            ? new Set(RelationshipStore.getBlocked().map(relationship => String(relationship.id)))
            : null;
        const visible = blocked ? all.filter(review => !blocked.has(review.sender.discordID)) : all;
        return [
            ...visible.filter(review => review.type === ReviewType.System),
            ...visible.filter(review => review.type !== ReviewType.System),
        ];
    };
    const find = (id: string | undefined) => data?.reviews.find(review => String(review.id) === id);

    async function refetch() {
        const wanted = page;
        try {
            const next = await getReviews(targetId, {
                offset: (page - 1) * REVIEWS_PER_PAGE,
                limit: REVIEWS_PER_PAGE,
                fetchVotes: true,
                showWarning: settings.store.showWarning,
            });
            if (wanted !== page) return;
            data = next;
            error = "";
        } catch (e) {
            if (wanted !== page) return;
            error = e instanceof Error ? e.message : String(e);
        }
        refresh();
    }

    const iconAction = (icon: string, action: string, color?: string): Equicord.UiNode => ({
        type: "row", radius: 4, padding: 2, action,
        children: [{ type: "icon", icon, size: 16, color: color ?? "muted" }],
    });

    function reviewNode(review: Review, index: number): Equicord.UiNode {
        const { sender } = review;
        const score = review.score ?? 0;
        const isBlocked = Auth.user?.blockedUsers?.includes(sender.discordID) ?? false;
        const long = review.comment.length > LONG_COMMENT && !expanded.has(review.id);
        const button = (kind: string, icon: string, tooltip: string, color?: "danger"): Equicord.UiNode => ({
            type: "button", id: `rdb-${kind}-${index}`, label: "", icon, tooltip, color, size: "small", action: `${kind}:${review.id}`,
        });
        const isSystem = review.type === ReviewType.System;
        const real = review.id !== 0;
        return {
            type: "row", align: "start", gap: 10, padding: 8, borderBottom: true,
            children: [
                ...(real ? [{
                    type: "stack" as const, align: "center" as const, gap: 0, width: 28,
                    children: [
                        iconAction("icons/ChevronSmallUp.svg", `up:${review.id}`, review.userVote === true ? "positive" : undefined),
                        { type: "text" as const, text: String(score), size: 13, weight: 600, color: score > 0 ? "positive" : score < 0 ? "danger" : "muted" },
                        iconAction("icons/ChevronSmallDown.svg", `down:${review.id}`, review.userVote === false ? "danger" : undefined),
                    ],
                }] : []),
                photo(sender, 36),
                {
                    type: "stack", gap: 3, flexGrow: 1,
                    children: [
                        {
                            type: "row", gap: 6, wrap: true,
                            children: [
                                { type: "user_mention", userId: sender.discordID, name: sender.username },
                                ...(isSystem ? [{ type: "badge" as const, text: "System", bg: "brand" }] : []),
                                ...(isBlocked ? [{ type: "badge" as const, text: "You have blocked this user", color: "danger" }] : []),
                                ...(sender.badges ?? []).flatMap(badge => badge.name ? [{ type: "badge" as const, text: badge.name }] : []),
                                ...(!settings.store.hideTimestamps && !isSystem && review.timestamp
                                    ? [{ type: "text" as const, text: new Date(review.timestamp * 1000).toLocaleDateString(), size: 12, color: "muted" }]
                                    : []),
                            ],
                        },
                        { type: "text", text: long ? `${review.comment.slice(0, LONG_COMMENT)}...` : review.comment },
                        ...(long ? [{
                            type: "row" as const, action: `more:${review.id}`,
                            children: [{ type: "text" as const, text: "Read more", size: 12, color: "link" }],
                        }] : []),
                    ],
                },
                ...(real ? [{
                    type: "row" as const, gap: 2,
                    children: [
                        ...(sender.discordID !== myId ? [button("report", "icons/Flag.svg", "Report Review")] : []),
                        ...(targetId === myId && sender.discordID !== myId
                            ? [button("block", "icons/Deny.svg", isBlocked ? "Unblock user" : "Block user")]
                            : []),
                        ...(targetId === myId || sender.discordID === myId || Auth.user?.type === UserType.Admin
                            ? [button("delete", "icons/Trash.svg", "Delete Review", "danger")]
                            : []),
                    ],
                }] : []),
            ],
        };
    }

    function body(): Equicord.UiNode {
        const reviews = shown();
        const own = reviews.find(review => review.sender.discordID === myId);
        const others = reviews.filter(review => review !== own);
        const pages = Math.max(1, Math.ceil((data?.reviewCount ?? 0) / REVIEWS_PER_PAGE));
        const empty = error
            || !data && "Loading reviews..."
            || data?.hasOptedOut && "This user has opted out of ReviewDB."
            || !reviews.length && `Looks like nobody reviewed this ${type === ReviewType.User ? "user" : "server"} yet. You could be the first!`;
        return {
            type: "stack", gap: 10,
            children: [
                ...(pending ? [{
                    type: "card" as const,
                    children: [
                        { type: "text" as const, text: pending.question },
                        {
                            type: "row" as const, justify: "end" as const,
                            children: [
                                { type: "button" as const, id: "rdb-no", label: "Nevermind", variant: "secondary" as const, size: "small" as const, action: "no" },
                                { type: "button" as const, id: "rdb-yes", label: pending.label, variant: "danger" as const, size: "small" as const, action: "yes" },
                            ],
                        },
                    ],
                }] : []),
                {
                    type: "scroll", id: `rdb-reviews-${page}`, height: 340, gap: 2,
                    children: empty
                        ? [{ type: "text", text: empty, color: error ? "danger" : "muted" }]
                        : others.map(reviewNode),
                },
                ...(own ? [reviewNode(own, REVIEWS_PER_PAGE)] : []),
                ...(!data || data.hasOptedOut ? [] : Auth.token ? [{
                    type: "row" as const, gap: 8,
                    children: [
                        { type: "input" as const, id: `rdb-comment-${sent}`, value: comment, multiline: true, placeholder: `${own ? "Update review for" : "Review"} @${name}`, action: "comment" },
                        { type: "button" as const, id: "rdb-send", label: own ? "Update" : "Send", variant: "primary" as const, disabled: busy, action: "send" },
                    ],
                }] : [{
                    type: "row" as const, justify: "between" as const,
                    children: [
                        { type: "text" as const, text: "You need to authorize to review users!", color: "muted" },
                        { type: "button" as const, id: "rdb-authorize", label: "Authorize with ReviewDB", variant: "primary" as const, action: "authorize" },
                    ],
                }]),
                ...(pages > 1 ? [{
                    type: "row" as const, justify: "center" as const,
                    children: [
                        { type: "button" as const, id: "rdb-back", label: "Back", variant: "secondary" as const, size: "small" as const, disabled: page <= 1, action: "page:-1" },
                        { type: "text" as const, text: `Page ${page} of ${pages}`, color: "muted" },
                        { type: "button" as const, id: "rdb-next", label: "Next", variant: "secondary" as const, size: "small" as const, disabled: page >= pages, action: "page:1" },
                    ],
                }] : []),
            ],
        };
    }

    function refresh() {
        if (closed) return;
        modal.update({
            title: data?.reviewCount ? `${name}'s Reviews (${data.reviewCount} Reviews)` : `${name}'s Reviews`,
            body: body(),
        });
    }

    async function vote(review: Review, isUpvote: boolean) {
        if (review.sender.discordID === myId) {
            showToast?.("You cannot vote on your own review.", "danger");
            return;
        }
        const before = review.userVote ?? null;
        const next = before === isUpvote ? null : isUpvote;
        if (!await voteReview(review.id, next)) return;
        const worth = (value: boolean | null) => value === null ? 0 : value ? 1 : -1;
        review.userVote = next;
        review.score = (review.score ?? 0) + worth(next) - worth(before);
    }

    function ask(question: string, label: string, run: () => Promise<unknown>) {
        pending = { question, label, run };
    }

    async function act(action: string) {
        const [kind, argument] = action.split(":");
        const review = find(argument);
        if (kind === "more" && review) expanded.add(review.id);
        else if (kind === "no") pending = undefined;
        else if (kind === "page") {
            page += Number(argument);
            data = data && { ...data, reviews: [] };
            await refetch();
        } else if (!Auth.token) {
            // Voting, reporting, deleting, blocking and writing all need an account. Only one modal shows at a time, so
            // this one comes back once Discord's is answered.
            if (authorizing) return;
            authorizing = true;
            showToast?.("Opening authorization window...");
            void authorize().then(() => openReviewsModal(targetId, name, type));
        } else if (kind === "yes" && pending) {
            const { run } = pending;
            pending = undefined;
            await run();
        } else if (kind === "send") {
            const text = comment.trim();
            if (text && await addReview(targetId, text)) {
                comment = "";
                sent++;
                await refetch();
            }
        } else if (!review) return;
        else if (kind === "up" || kind === "down") await vote(review, kind === "up");
        else if (kind === "report") {
            ask("Do you really want to report this review?", "Report", () => reportReview(review.id));
        } else if (kind === "delete") {
            ask("Do you really want to delete this review?", "Delete", async () => {
                if (await deleteReview(review.id)) await refetch();
            });
        } else if (kind === "block") {
            const { discordID } = review.sender;
            if (Auth.user?.blockedUsers?.includes(discordID)) await setBlocked(discordID, false);
            else {
                ask(
                    "Do you really want to block this user? They will be unable to leave further reviews on your profile. You can unblock users in the plugin settings.",
                    "Block",
                    () => setBlocked(discordID, true),
                );
            }
        }
    }

    const modal = openModal({
        title: `${name}'s Reviews`,
        size: "lg",
        body: body(),
        onAction(action, value) {
            if (action === "comment") {
                comment = value ?? "";
                return;
            }
            if (busy) return;
            busy = true;
            const done = act(action);
            refresh();
            void done.finally(() => {
                busy = false;
                refresh();
            });
        },
        onClose() {
            closed = true;
        },
    });
    void refetch();
}

export function openBlockModal() {
    let blocks: ReviewDBUser[] | null | undefined;
    let busy = false;
    const body = (): Equicord.UiNode => {
        const message = !Auth.token ? "You are not logged into ReviewDB!"
            : blocks === undefined ? "Loading..."
                : blocks === null ? "Failed to fetch blocks."
                    : !blocks.length && "No blocked users.";
        if (message) return { type: "text", text: message };
        return {
            type: "scroll", id: "rdb-blocks", maxHeight: 420,
            children: blocks!.map((user, index) => ({
                type: "row", gap: 10, padding: 6, justify: "between",
                children: [
                    { type: "row", gap: 10, children: [photo(user, 32), { type: "text", text: user.username }] },
                    { type: "button", id: `rdb-unblock-${index}`, label: "Unblock", variant: "secondary", size: "small", disabled: busy, action: user.discordID },
                ],
            })),
        };
    };
    const modal = openModal({
        title: "Blocked Users",
        size: "md",
        body: body(),
        async onAction(id) {
            if (busy) return;
            busy = true;
            modal.update({ body: body() });
            if (await setBlocked(id, false)) blocks = blocks?.filter(user => user.discordID !== id);
            busy = false;
            modal.update({ body: body() });
        },
    });
    if (Auth.token) {
        void fetchBlocks().then(found => {
            blocks = found;
            modal.update({ body: body() });
        });
    }
}
