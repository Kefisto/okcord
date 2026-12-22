import { definePluginSettings } from "@api/Settings";
import { UserStore, VoiceStateStore } from "@api/Stores";
import { addUserAreaButton, updateUserAreaButton } from "@api/UserArea";
import { Devs, EquicordDevs } from "@utils/constants";
import { setVoicePanelPrefix } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const TIMER_ID = "call-timer";

const settings = definePluginSettings({
    format: {
        type: OptionType.SELECT,
        description: "Compact or human readable format:",
        options: [
            { label: "30d 23:00:42", value: "stopwatch", default: true },
            { label: "30d 23h 00m 42s", value: "human" },
        ],
        onChange: () => draw(),
    },
    showInHoverCard: {
        type: OptionType.BOOLEAN,
        description: "Show how long a user has been connected to their voice channel in their profile",
        default: true,
    },
});

/** When we saw a user enter a channel, for voice states that come without connected_at. */
const seen = new Map<string, { channelId: string; at: number; }>();
let running = false;
let removeTimer: (() => void) | undefined;
let interval: number | undefined;

function formatDuration(ms: number, human: boolean): string {
    const total = Math.max(0, Math.floor(ms / 1000));
    const days = Math.floor(total / 86_400);
    const hours = Math.floor(total / 3600) % 24;
    const minutes = Math.floor(total / 60) % 60;
    const seconds = total % 60;
    const pad = (value: number) => human ? String(value) : String(value).padStart(2, "0");
    const parts = [
        (days || hours) && pad(hours) + (human ? "h" : ""),
        (days || hours || minutes || !human) && pad(minutes) + (human ? "m" : ""),
        pad(seconds) + (human ? "s" : ""),
    ].filter(Boolean);
    return (days ? `${days}d ` : "") + parts.join(human ? " " : ":");
}

function connectedAt(userId: string): number | null {
    const state = VoiceStateStore.getVoiceStateForUser(userId);
    if (!state?.channel_id) return null;
    const raw = state.connected_at;
    const at = typeof raw === "number" ? raw < 1e12 ? raw * 1000 : raw : Date.parse(String(raw ?? ""));
    if (Number.isFinite(at)) return at;
    const entered = seen.get(userId);
    return entered?.channelId === String(state.channel_id) ? entered.at : null;
}

function elapsed(at: number): string {
    return formatDuration(Date.now() - at, settings.store.format === "human");
}

function clearTimer(): void {
    clearInterval(interval);
    interval = undefined;
    removeTimer?.();
    removeTimer = undefined;
    setVoicePanelPrefix?.(null);
}

function draw(): void {
    const me = UserStore.getCurrentUser()?.id;
    const at = running && me ? connectedAt(String(me)) : null;
    if (at === null) return clearTimer();
    interval ??= setInterval(draw, 1000);
    if (setVoicePanelPrefix?.(elapsed(at))) return;
    const node: Equicord.UiNode = { type: "text", text: elapsed(at), size: 12, color: "muted" };
    if (removeTimer) updateUserAreaButton(TIMER_ID, { node });
    else removeTimer = addUserAreaButton(TIMER_ID, { node });
}

definePlugin({
    name: "CallTimer",
    description: "Adds a timer to vcs",
    authors: [Devs.Ven, EquicordDevs.MaxHerbold, Devs.D3SOX],
    isVencord: true,
    isModified: true,
    tags: ["Voice", "Utility"],
    settings,

    start() {
        running = true;
        draw();
    },

    stop() {
        running = false;
        clearTimer();
        seen.clear();
    },

    renderProfileSection: {
        render({ userId }) {
            const at = settings.store.showInHoverCard ? connectedAt(userId) : null;
            return at === null ? null : { type: "text", text: `In voice for ${elapsed(at)}`, size: 12 };
        },
    },

    gateway: {
        READY() {
            seen.clear();
            draw();
        },
        VOICE_STATE_UPDATE(state: { user_id?: string; channel_id?: string | null; }) {
            if (typeof state?.user_id !== "string") return;
            if (!state.channel_id) seen.delete(state.user_id);
            else if (seen.get(state.user_id)?.channelId !== state.channel_id) seen.set(state.user_id, { channelId: state.channel_id, at: Date.now() });
            if (state.user_id === String(UserStore.getCurrentUser()?.id ?? "")) draw();
        },
    },
});
