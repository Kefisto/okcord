import * as DataStore from "@api/DataStore";
import { showNotification } from "@api/Notifications";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

interface SavedSession {
    name: string;
    isNew: boolean;
}

interface AuthSession {
    id_hash: string;
    approx_last_used_time?: string;
    client_info: {
        os: string;
        platform: string;
        location: string;
    };
}

let checkInterval: number | undefined;
let loadedUserId: string | undefined;
let savedSessions: Record<string, SavedSession> = {};
let sessions: AuthSession[] = [];
let loadError = false;

function dataKey(): string {
    return `BetterSessions_savedSessions_${loadedUserId}`;
}

function saveSessions(): void {
    if (loadedUserId) void DataStore.set(dataKey(), savedSessions);
}

async function checkNewSessions(): Promise<void> {
    const userId = UserStore.getCurrentUser()?.id;
    if (!userId) return;
    if (loadedUserId !== userId) {
        const saved = await DataStore.get<Record<string, SavedSession>>(`BetterSessions_savedSessions_${userId}`);
        savedSessions = saved ?? {};
        loadedUserId = userId;
    }
    const { body } = await RestAPI.get<{ user_sessions: AuthSession[]; }>({ url: "/auth/sessions" });
    sessions = body.user_sessions;
    for (const session of sessions) {
        if (savedSessions[session.id_hash]) continue;
        savedSessions[session.id_hash] = { name: "", isNew: true };
        showNotification({
            title: "BetterSessions",
            body: `New session:\n${session.client_info.os} · ${session.client_info.platform} · ${session.client_info.location}`,
            permanent: true,
        });
    }
    if (sessions.length) {
        const current = new Set(sessions.map(session => session.id_hash));
        for (const id of Object.keys(savedSessions)) {
            if (!current.has(id)) delete savedSessions[id];
        }
    }
    saveSessions();
}

async function refreshSessions(): Promise<void> {
    loadError = false;
    try {
        await checkNewSessions();
    } catch {
        loadError = true;
    }
    equicord.refreshSettingsTab();
}

function osColor(os: string): string {
    switch (os) {
        case "Windows Mobile":
        case "Windows": return "#55a6ef";
        case "Linux": return "#cdcd31";
        case "Android": return "#7bc958";
        case "Mac OS X":
        case "iOS": return "default";
        case "Horizon OS": return "#0081fb";
        default: return "#f3799a";
    }
}

function sessionCard(session: AuthSession): Equicord.UiNode {
    const { os, platform, location } = session.client_info;
    const saved = savedSessions[session.id_hash];
    const defaultName = `${os} · ${platform}`;
    const lastUsed = session.approx_last_used_time ? new Date(session.approx_last_used_time) : undefined;
    return {
        type: "card",
        gap: 6,
        children: [
            {
                type: "row",
                gap: 8,
                align: "center",
                children: [
                    { type: "icon", icon: /Android|iOS|Mobile/.test(`${os} ${platform}`) ? "equicord/platform/mobile.svg" : "equicord/platform/desktop.svg", size: 20, color: osColor(os) },
                    { type: "text", text: saved?.name ? `${saved.name}*` : defaultName, weight: 600 },
                    ...(saved?.isNew ? [{ type: "text", text: "NEW", size: 12, weight: 700, color: "brand" } as Equicord.UiNode] : []),
                ],
            },
            {
                type: "text",
                text: [saved?.name && defaultName, location, lastUsed && !isNaN(lastUsed.getTime()) && lastUsed.toLocaleString()].filter(Boolean).join(" · "),
                size: 12,
                color: "muted",
            },
            { type: "input", id: `session-name-${session.id_hash}`, value: saved?.name ?? "", placeholder: defaultName, action: `rename:${session.id_hash}` },
        ],
    };
}

const settings = definePluginSettings({
    backgroundCheck: {
        type: OptionType.BOOLEAN,
        description: "Check for new sessions in the background, and display notifications when they are detected",
        default: false,
        restartNeeded: true,
    },
    checkInterval: {
        description: "How often to check for new sessions in the background (if enabled), in minutes",
        type: OptionType.NUMBER,
        default: 20,
        min: 1,
        restartNeeded: true,
    },
    sessions: {
        type: OptionType.COMPONENT,
        description: "Your sessions, with exact timestamps and your own names",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 8,
                children: [
                    { type: "heading", title: "Sessions", description: "Exact timestamps and your own names. Discord's Devices page keeps its own names." },
                    ...(loadError ? [{ type: "text", text: "Your sessions could not be loaded.", color: "danger" } as Equicord.UiNode] : []),
                    ...sessions.map(sessionCard),
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "button", id: "sessions-refresh", label: "Refresh", variant: "secondary", size: "small", action: "refresh" },
                            { type: "button", id: "sessions-seen", label: "Mark as Seen", variant: "secondary", size: "small", disabled: !sessions.some(s => savedSessions[s.id_hash]?.isNew), action: "seen" },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "refresh") return void refreshSessions();
            if (action === "seen") {
                for (const saved of Object.values(savedSessions)) saved.isNew = false;
            } else if (action.startsWith("rename:") && typeof value === "string") {
                savedSessions[action.slice(7)] = { name: value.trim(), isNew: false };
            } else {
                return;
            }
            saveSessions();
        },
    },
});

definePlugin({
    name: "BetterSessions",
    description: "Enhances the sessions (devices) menu. Allows you to view exact timestamps, give each session a custom name, and receive notifications about new sessions.",
    authors: [Devs.amia],
    isVencord: true,
    tags: ["Notifications", "Customisation", "Utility"],
    settings,

    start() {
        void checkNewSessions().catch(() => { });
        if (settings.store.backgroundCheck) {
            checkInterval = setInterval(() => void checkNewSessions().catch(() => { }), settings.store.checkInterval * 60 * 1000);
        }
    },

    stop() {
        clearInterval(checkInterval);
        loadedUserId = undefined;
        sessions = [];
    },

    gateway: {
        READY() {
            if (!loadedUserId) void checkNewSessions().catch(() => { });
        },
    },
});
