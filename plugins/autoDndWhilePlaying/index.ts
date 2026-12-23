import { definePluginSettings, Settings } from "@api/Settings";
import { PresenceStore, UserStore } from "@api/Stores";
import { getUserSettingLazy, onUserSettingsChange } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import { runningGames } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const StatusSettings = getUserSettingLazy<string>("status", "status")!;

const settings = definePluginSettings({
    statusToSet: {
        type: OptionType.SELECT,
        description: "Status to set while playing a game",
        options: [
            { label: "Online", value: "online" },
            { label: "Idle", value: "idle" },
            { label: "Do Not Disturb", value: "dnd", default: true },
            { label: "Invisible", value: "invisible" },
        ],
    },
});

let selfId: string | null = null;
let lastStatus: string | null = null;
let savedStatus: string | null = null;
let playingGame = false;
/** Whether a game runs, null until Phoenix has said so. */
let gameRuns: boolean | null = null;
let removeSettingsListener: (() => void) | null = null;

const MUSIC_RICH_PRESENCE_APP_ID = "1108588077900898414";

// Until the running games are known this goes by your activity, which a presence made by another plugin is not.
function isPluginActivity(activity: any): boolean {
    if (activity.application_id === MUSIC_RICH_PRESENCE_APP_ID) return true;
    const profiles = Settings.plugins?.CustomRPC?.profiles;
    return Array.isArray(profiles)
        && profiles.some(p => p?.appName === activity.name && (p.appID || "0") === activity.application_id);
}

function hasPlayingActivity(activities: unknown): boolean {
    if (!Array.isArray(activities)) return false;
    return activities.some((a: any) => a && Number(a.type) === 0 && !isPluginActivity(a));
}

function collectSessionActivities(sessions: unknown): unknown[] {
    if (!Array.isArray(sessions)) return [];
    const out: unknown[] = [];
    for (const s of sessions) {
        if (Array.isArray((s as any)?.activities)) {
            for (const act of (s as any).activities) out.push(act);
        }
    }
    return out;
}

function getCurrentStatus(): string {
    const fromSettings = StatusSettings.getSetting();
    if (typeof fromSettings === "string" && fromSettings) return fromSettings;
    const fromStore = PresenceStore.getStatus()?.status;
    if (typeof fromStore === "string" && fromStore) return fromStore;
    return lastStatus || "online";
}

function handleUserSettingsChange(nextStatus: string | undefined): void {
    if (!nextStatus || typeof nextStatus !== "string") return;
    if (nextStatus !== lastStatus) {
        lastStatus = nextStatus;
        savedStatus = null;
    }
}

function setStatus(next: string): void {
    lastStatus = next;
    StatusSettings.updateSetting(next).catch(() => {});
}

function handleActivities(activities: unknown): void {
    if (gameRuns === null) handlePlaying(hasPlayingActivity(activities));
}

function handleRunningGames(count: number): void {
    gameRuns = count > 0;
    // A game can be running before you are logged in, your status is only known after that.
    if (selfId) handlePlaying(gameRuns);
}

function handlePlaying(nowPlaying: boolean): void {
    if (nowPlaying === playingGame) return;
    playingGame = nowPlaying;

    const status = getCurrentStatus();
    if (nowPlaying) {
        if (status !== settings.store.statusToSet && status !== "invisible") {
            savedStatus = status;
            setStatus(settings.store.statusToSet);
        }
    } else if (savedStatus) {
        const toRestore = savedStatus;
        savedStatus = null;
        if (status !== toRestore) {
            setStatus(toRestore);
        }
    }
}

definePlugin({
    name: "AutoDNDWhilePlaying",
    description: "Automatically updates your online status (online, idle, dnd) when launching games",
    authors: [Devs.thororen],
    tags: ["Activity", "Utility"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
        lastStatus = getCurrentStatus();
        const games = runningGames?.();
        if (typeof games === "number") handleRunningGames(games);
        const initial = PresenceStore.getStatus();
        if (Array.isArray(initial?.activities)) {
            handleActivities(initial.activities);
        }
        removeSettingsListener = onUserSettingsChange(() => handleUserSettingsChange(StatusSettings.getSetting()));
    },

    stop() {
        removeSettingsListener?.();
        removeSettingsListener = null;
        selfId = null;
        lastStatus = null;
        savedStatus = null;
        playingGame = false;
        gameRuns = null;
    },

    gateway: {
        "equicord:running-games"({ count }: { count: number; }) {
            handleRunningGames(count);
        },
        READY(data: { user?: { id?: string; }; sessions?: { status?: string; activities?: unknown; }[]; }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (!lastStatus && Array.isArray(data?.sessions) && typeof data.sessions[0]?.status === "string") {
                lastStatus = data.sessions[0].status;
            }
            if (selfId && gameRuns !== null) handlePlaying(gameRuns);
            if (Array.isArray(data?.sessions) && data.sessions.length > 0) {
                handleActivities(collectSessionActivities(data.sessions));
            }
        },
        SESSIONS_REPLACE(sessions: { status?: string; activities?: unknown; }[]) {
            if (!Array.isArray(sessions) || sessions.length === 0) return;
            handleActivities(collectSessionActivities(sessions));
        },
        PRESENCE_UPDATE(data: { user?: { id?: string; }; status?: string; activities?: unknown; }) {
            const myId = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? String(UserStore.getCurrentUser()?.id) : null);
            if (!myId || data?.user?.id !== myId) return;
            if (Array.isArray(data.activities)) handleActivities(data.activities);
        },
    },

    gatewaySend: {
        PRESENCE_UPDATE(data: { status?: string; activities?: unknown; }) {
            if (Array.isArray(data?.activities)) {
                handleActivities(data.activities);
            }
        },
    },
});
