import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { MessageStore, UserStore } from "@api/Stores";
import { getCachedUser } from "@api/Users";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

type Badge = [id: string, description: string, icon: string, link: string];

const BUGS = "https://support.discord.com/hc/en-us/articles/360046057772-Discord-Bugs";
const HYPESQUAD = "https://discord.com/settings/hypesquad-online";
/** The badges Discord gives for the public flags of a user, by the bit of the flag. */
const FLAG_BADGES: Record<number, Badge> = {
    0: ["staff", "Discord Staff", "5e74e9b61934fc1f67c65515d1f7e60d", "https://discord.com/company"],
    1: ["partner", "Partnered Server Owner", "3f9748e53446a137a052f3454e2de41e", "https://discord.com/partners"],
    2: ["hypesquad", "HypeSquad Events", "bf01d1073931f921909045f3a39fd264", "https://discord.com/hypesquad"],
    3: ["bug_hunter_level_1", "Discord Bug Hunter", "2717692c7dca7289b35297368a940dd0", BUGS],
    6: ["hypesquad_house_1", "HypeSquad Bravery", "8a88d63823d8a71cd5e390baa45efa02", HYPESQUAD],
    7: ["hypesquad_house_2", "HypeSquad Brilliance", "011940fd013da3f7fb926e4a1cd2e618", HYPESQUAD],
    8: ["hypesquad_house_3", "HypeSquad Balance", "3aa41de486fa12454c3761e8e223442e", HYPESQUAD],
    9: ["early_supporter", "Early Supporter", "7060786766c9c840eb3019e725d2b358", "https://discord.com/settings/premium"],
    14: ["bug_hunter_level_2", "Discord Bug Hunter", "848f79194d4be5ff5f81505cbd0ce1e6", BUGS],
    17: ["verified_developer", "Early Verified Bot Developer", "6df5892e0f35b051f8b61eace34f4967", ""],
    18: ["certified_moderator", "Moderator Programs Alumni", "fee1624003e2fee35cb398e125dc479b", "https://discord.com/safety"],
    22: ["active_developer", "Active Developer", "6bdc42827a38498929a4920da12695d9", "https://support-dev.discord.com/hc/en-us/articles/10113997751447"],
};
const NITRO: Badge = ["premium", "Subscriber", "2ba85e8026a8614b640c2837bcdfe21b", "https://discord.com/settings/premium"];

const MENTION_RE = /<@!?(\d{17,20})>/g;
const userCache = new Map<string, Record<string, any>>();
const missingUsers = new Set<string>();
const inFlight = new Set<string>();
const retryPending = new Set<string>();
const retryCounts = new Map<string, number>();
const waiters = new Map<string, Array<{ channelId: string; messageId: string }>>();
/** Messages with mentions nobody loaded yet, fetched once the message is hovered. */
const unresolved = new Map<string, { channelId: string; ids: string[]; mentions: Record<string, any>[]; }>();
const MAX_UNRESOLVED = 1000;
const retryTimers = new Set<number>();
const MAX_RETRIES = 3;
let running = false;

function cacheUser(user: Record<string, any>): void {
    if (!user || typeof user.id !== "string") return;
    missingUsers.delete(user.id);
    if (userCache.size >= 1000) {
        const oldest = userCache.keys().next().value;
        if (oldest !== undefined) userCache.delete(oldest);
    }
    userCache.set(user.id, user);
}

function resolveCachedUser(id: string): Record<string, any> | undefined {
    const cached = userCache.get(id);
    if (cached) return cached;
    const fromStore = UserStore.getUser(id);
    if (fromStore) return fromStore;
    const nativeUser = getCachedUser(id);
    if (nativeUser) {
        return {
            id: nativeUser.id,
            username: nativeUser.username,
            global_name: nativeUser.globalName,
            avatar: nativeUser.avatar,
        };
    }
    return undefined;
}

function addWaiter(userId: string, channelId?: string, messageId?: string): void {
    if (!channelId || !messageId) return;
    const list = waiters.get(userId) ?? [];
    if (!list.some(w => w.channelId === channelId && w.messageId === messageId)) {
        list.push({ channelId, messageId });
        waiters.set(userId, list);
    }
}

function fetchUser(id: string, channelId?: string, messageId?: string): void {
    if (!RestAPI || userCache.has(id) || missingUsers.has(id)) return;
    addWaiter(id, channelId, messageId);
    if (inFlight.has(id) || retryPending.has(id)) return;
    inFlight.add(id);
    RestAPI.get<Record<string, any>>({ url: `/users/${id}` })
        .then(res => {
            if (!running) return;
            retryCounts.delete(id);
            if (res.body && typeof res.body.id === "string") {
                cacheUser(res.body);
                const pending = waiters.get(id);
                if (pending) {
                    for (const w of pending) {
                        const known = unresolved.get(w.messageId);
                        const existingMsg = MessageStore.getMessage(w.channelId, w.messageId);
                        const existingMentions = [...known?.mentions ?? (Array.isArray(existingMsg?.mentions) ? existingMsg.mentions : [])];
                        if (!existingMentions.some((u: any) => u?.id === id)) {
                            existingMentions.push(res.body);
                            updateMessage(w.channelId, w.messageId, { mentions: existingMentions });
                        }
                        if (known) {
                            known.mentions = existingMentions;
                            known.ids = known.ids.filter(other => other !== id);
                            if (!known.ids.length) unresolved.delete(w.messageId);
                        }
                    }
                }
            }
            waiters.delete(id);
        })
        .catch((err: any) => {
            if (!running) return;
            if (err?.status === 429) {
                const attempts = (retryCounts.get(id) ?? 0) + 1;
                if (attempts <= MAX_RETRIES) {
                    retryCounts.set(id, attempts);
                    retryPending.add(id);
                    const delayMs = Math.max(300, Math.round(Number(err?.body?.retry_after ?? 1) * 1000));
                    const timer = setTimeout(() => {
                        retryTimers.delete(timer);
                        retryPending.delete(id);
                        if (running) fetchUser(id);
                    }, delayMs);
                    retryTimers.add(timer);
                    return;
                }
            }
            if (err?.status === 404) {
                if (missingUsers.size >= 500) {
                    const oldest = missingUsers.values().next().value;
                    if (oldest !== undefined) missingUsers.delete(oldest);
                }
                missingUsers.add(id);
            }
            retryCounts.delete(id);
            waiters.delete(id);
        })
        .finally(() => inFlight.delete(id));
}

function hydrateMentions(msg: Record<string, any>, fetchMissing = true): boolean {
    if (typeof msg?.content !== "string" || !msg.content.includes("<@")) return false;
    const existing = new Set<string>();
    if (Array.isArray(msg.mentions)) {
        for (const u of msg.mentions) {
            if (typeof u?.id === "string") {
                existing.add(u.id);
                cacheUser(u);
            }
        }
    }
    let changed = false;
    const missing: string[] = [];
    MENTION_RE.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = MENTION_RE.exec(msg.content)) !== null) {
        const id = m[1];
        if (existing.has(id)) continue;
        const cached = resolveCachedUser(id);
        if (cached) {
            if (!Array.isArray(msg.mentions)) msg.mentions = [];
            msg.mentions.push(cached);
            existing.add(id);
            changed = true;
        } else if (!missing.includes(id)) {
            missing.push(id);
        }
    }
    if (typeof msg.id !== "string" || typeof msg.channel_id !== "string") return changed;
    if (missing.length) {
        if (unresolved.size >= MAX_UNRESOLVED) unresolved.delete(unresolved.keys().next().value!);
        unresolved.set(msg.id, { channelId: msg.channel_id, ids: missing, mentions: Array.isArray(msg.mentions) ? [...msg.mentions] : [] });
        if (fetchMissing) fetchUnresolved(msg.id);
    } else unresolved.delete(msg.id);
    return changed;
}

/** What the user alone tells of a profile Discord does not show, as you share no server. */
function profileOf(user: Record<string, any>): Record<string, any> {
    const flags = Number(user.public_flags) || 0;
    const badges = Object.entries(FLAG_BADGES).filter(([bit]) => flags & 1 << Number(bit)).map(([, badge]) => badge);
    if (user.premium_type || !user.bot && (user.banner || user.avatar?.startsWith?.("a_"))) badges.push(NITRO);
    return {
        user,
        badges: badges.map(([id, description, icon, link]) => link ? { id, description, icon, link } : { id, description, icon }),
        guild_badges: [],
        connected_accounts: [],
        mutual_guilds: [],
        mutual_friends: [],
        mutual_friends_count: 0,
        widgets: [],
        application_role_connections: [],
        premium_since: null,
        premium_guild_since: null,
        premium_type: user.premium_type ?? null,
        legacy_username: null,
        user_profile: { bio: "", pronouns: "", accent_color: user.accent_color ?? null, banner: user.banner ?? null },
    };
}

function fetchUnresolved(messageId: string): void {
    const entry = unresolved.get(messageId);
    for (const id of entry?.ids ?? []) fetchUser(id, entry!.channelId, messageId);
}

definePlugin({
    name: "ValidUser",
    description: "Fix mentions for unknown users showing up as '@unknown-user' (hover over a mention to fix it)",
    authors: [Devs.Ven, Devs.Dolfies],
    isVencord: true,
    tags: ["Chat", "Utility"],

    start() {
        running = true;
    },

    stop() {
        running = false;
        for (const t of retryTimers) clearTimeout(t);
        retryTimers.clear();
        userCache.clear();
        missingUsers.clear();
        inFlight.clear();
        retryPending.clear();
        retryCounts.clear();
        waiters.clear();
        unresolved.clear();
    },

    // Phoenix asks for hover buttons once the pointer is on a message, which is when the original fetches too.
    messagePopoverButton: {
        render(message) {
            fetchUnresolved(message.id);
            return null;
        },
    },

    gateway: {
        USER_UPDATE(u: Record<string, any>) {
            if (u && typeof u.id === "string") cacheUser(u);
        },
    },

    // A page has up to 50 messages, so users nobody loaded yet are only fetched when their message is hovered.
    rewriteHistory(msg: Record<string, any>) {
        if (msg.author?.id) cacheUser(msg.author);
        if (hydrateMentions(msg, false)) return msg;
    },

    gatewayBefore: {
        "equicord:profile-refused"(reply: { url: string; body: unknown; }) {
            const id = /^\/users\/(\d+)\/profile/.exec(reply.url)?.[1];
            const user = id && userCache.get(id);
            // Fetched now, it is there when the profile is opened again.
            if (!user) return void (id && fetchUser(id));
            return { ...reply, body: profileOf(user) };
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (msg?.author?.id) cacheUser(msg.author);
            if (hydrateMentions(msg)) return msg;
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (hydrateMentions(msg)) return msg;
        },
    },
});
