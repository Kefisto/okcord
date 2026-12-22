import * as DataStore from "@api/DataStore";
import { UserStore } from "@api/Stores";
import { openOAuth2Modal } from "@utils/discord";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";

const API_URL = "https://manti.vendicated.dev/api/reviewdb";
const AUTH_KEY = "rdb-auth";
const WARNING_FLAG = 0b00000010;
export const REVIEWS_PER_PAGE = 50;

export const enum ReviewType {
    User = 0,
    Server = 1,
    Support = 2,
    System = 3,
}

export const enum UserType {
    Banned = -1,
    Normal = 0,
    Admin = 1,
}

export const enum NotificationType {
    Info = 0,
    Ban = 1,
    Unban = 2,
    Warning = 3,
}

export interface ReviewDBUser {
    discordID: string;
    username: string;
    profilePhoto?: string;
    type?: UserType;
}

export interface ReviewDBCurrentUser extends ReviewDBUser {
    lastReviewID?: number;
    blockedUsers?: string[];
    notification?: { id: number; title: string; content: string; type: NotificationType; } | null;
}

export interface Review {
    id: number;
    comment: string;
    timestamp: number;
    score?: number;
    type?: ReviewType;
    userVote?: boolean | null;
    sender: ReviewDBUser & { badges?: { name?: string; }[]; };
}

export interface UserReviewsData {
    message?: string;
    reviews: Review[];
    reviewCount: number;
    hasOptedOut: boolean;
}

interface ReviewDBAuth {
    token?: string;
    user?: ReviewDBCurrentUser;
}

export let Auth: ReviewDBAuth = {};

const currentUserId = () => UserStore.getCurrentUser()?.id as string | undefined;

export async function initAuth() {
    const id = currentUserId();
    const saved = await DataStore.get<Record<string, ReviewDBAuth>>(AUTH_KEY);
    Auth = id && saved?.[id] || {};
}

async function updateAuth(next: ReviewDBAuth) {
    const id = currentUserId();
    if (!id) return;
    Auth = { ...Auth, ...next };
    await DataStore.update<Record<string, ReviewDBAuth>>(AUTH_KEY, saved => ({ ...saved, [id]: Auth }));
}

export async function authorize(): Promise<boolean> {
    try {
        const location = await openOAuth2Modal({
            clientId: "915703782174752809",
            redirectUri: "https://manti.vendicated.dev/api/reviewdb/auth",
            scopes: ["identify"],
        });
        if (!location) return false;
        const url = new URL(location);
        url.searchParams.append("clientMod", "equicord");
        const res = await fetch(url, { headers: { Accept: "application/json" } });
        const body = await res.json<{ token?: string; message?: string; }>().catch(() => ({} as { token?: string; message?: string; }));
        if (!res.ok || !body.token) {
            showToast?.(body.message ?? "An error occured while authorizing", "danger");
            return false;
        }
        await updateAuth({ token: body.token });
        showToast?.("Successfully logged in!", "success");
        return true;
    } catch (e) {
        log.error("Failed to authorize", e);
        showToast?.("An error occured while authorizing", "danger");
        return false;
    }
}

async function rdbRequest<T = unknown>(path: string, method: Equicord.FetchInit["method"] = "GET", body?: Equicord.Json): Promise<T | null> {
    const headers: Record<string, string> = { Accept: "application/json", Authorization: Auth.token ?? "" };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(API_URL + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) }).catch(() => null);
    if (!res) {
        showToast?.("Network error: Failed to connect to ReviewDB.", "danger");
        return null;
    }
    const data = await res.json<any>().catch(() => null);
    if (!res.ok) {
        showToast?.(data?.message ?? `ReviewDB: Request failed with status ${res.status}`, "danger");
        return null;
    }
    // Some calls answer with an empty body.
    return data ?? {};
}

export async function getReviews(id: string, options: { limit?: number; offset?: number; fetchVotes?: boolean; showWarning: boolean; }): Promise<UserReviewsData> {
    const params = new URLSearchParams();
    if (!options.showWarning) params.append("flags", String(WARNING_FLAG));
    if (options.offset) params.append("offset", String(options.offset));
    if (options.limit) params.append("limit", String(options.limit));

    const votes = options.fetchVotes && Auth.token
        ? rdbRequest<{ votes?: { reviewID: number; isUpvote: boolean; }[]; }>(`/users/${id}/reviews/votes`)
        : null;
    const res = await fetch(`${API_URL}/users/${id}/reviews?${params}`);
    if (!res.ok) {
        throw new Error(res.status === 429
            ? "You are sending requests too fast. Wait a few seconds and try again."
            : "An Error occured while fetching reviews. Please try again later.");
    }
    const data = await res.json<Partial<UserReviewsData>>();
    const voted = new Map((await votes)?.votes?.map(vote => [vote.reviewID, vote.isUpvote]));
    return {
        reviewCount: data.reviewCount ?? 0,
        hasOptedOut: data.hasOptedOut === true,
        reviews: (data.reviews ?? []).map(review => ({ ...review, userVote: voted.get(review.id) ?? null })),
    };
}

async function toastMessage(request: Promise<{ message?: string; } | null>): Promise<boolean> {
    const data = await request;
    if (data?.message) showToast?.(data.message);
    return data !== null;
}

export const addReview = (userid: string, comment: string) =>
    toastMessage(rdbRequest(`/users/${userid}/reviews`, "PUT", { userid, comment }));

export const deleteReview = (id: number) =>
    toastMessage(rdbRequest(`/users/${id}/reviews`, "DELETE", { reviewid: id }));

export const reportReview = (id: number) =>
    toastMessage(rdbRequest("/reports", "PUT", { reviewid: id }));

/** null takes the vote back. */
export async function voteReview(id: number, isUpvote: boolean | null): Promise<boolean> {
    return await (isUpvote === null
        ? rdbRequest(`/reviews/${id}/vote`, "DELETE")
        : rdbRequest(`/reviews/${id}/vote`, "POST", { isUpvote })) !== null;
}

export async function setBlocked(userId: string, blocked: boolean): Promise<boolean> {
    const action = blocked ? "block" : "unblock";
    if (!await rdbRequest("/blocks", "PATCH", { action, discordId: userId })) return false;
    showToast?.(`Successfully ${action}ed user`, "success");
    if (Auth.user) {
        const others = (Auth.user.blockedUsers ?? []).filter(id => id !== userId);
        await updateAuth({ user: { ...Auth.user, blockedUsers: blocked ? [...others, userId] : others } });
    }
    return true;
}

export const fetchBlocks = () => rdbRequest<ReviewDBUser[]>("/blocks");

export async function fetchCurrentUser(): Promise<ReviewDBCurrentUser | null> {
    const user = await rdbRequest<ReviewDBCurrentUser>("/users", "POST");
    if (user) await updateAuth({ user });
    return user;
}

export const readNotification = (id: number) => rdbRequest(`/notifications?id=${id}`, "PATCH");
