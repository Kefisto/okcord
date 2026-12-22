import { sendGatewayPayload } from "@api/Gateway";
import { dismissNotice, getCurrentNotice, listNotices, showNotice } from "@api/Notices";
import { definePluginSettings } from "@api/Settings";
import { PresenceStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { setIdleTimeout } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

/** The longest time the native setting takes, about 49 days. */
const NEVER_MS = 0xffffffff;

/** Whether Phoenix itself waits for the set time, so its presence only goes idle then. */
let nativeTimeout = false;

function applyTimeout(): void {
    const minutes = Number(settings.store.idleTimeout ?? 10);
    nativeTimeout = setIdleTimeout?.(minutes > 0 ? minutes * 60_000 : NEVER_MS) ?? false;
}

const settings = definePluginSettings({
    idleTimeout: {
        description: "Minutes before Discord goes idle (0 to disable auto-idle)",
        type: OptionType.SLIDER,
        markers: [0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60],
        stickToMarkers: false,
        default: 10,
        onChange: applyTimeout,
    },
    remainInIdle: {
        description: "When you come back to Discord, remain idle until you confirm you want to go online",
        type: OptionType.BOOLEAN,
        default: true,
        onChange(enabled) {
            if (!enabled) {
                idleSince = null;
                manualOnlineConfirmed = true;
                if (remainNoticeId) {
                    dismissNotice(remainNoticeId);
                    remainNoticeId = null;
                }
            }
        },
    },
});

const BACK_ONLINE_MESSAGE = "Welcome back! Click the button to go online. Click the X to stay idle until reload.";

let manualOnlineConfirmed = false;
let idleSince: number | null = null;
let remainNoticeId: string | null = null;

function confirmBackOnline(): void {
    manualOnlineConfirmed = true;
    idleSince = null;
    if (remainNoticeId) {
        dismissNotice(remainNoticeId);
        remainNoticeId = null;
    }
    const current = PresenceStore.getStatus();
    try {
        sendGatewayPayload(3, {
            status: "online",
            since: null,
            activities: Array.isArray(current?.activities) ? current.activities : [],
            afk: false,
        });
    } catch {}
}

definePlugin({
    name: "CustomIdle",
    description: "Allows you to set the time before Discord goes idle (or disable auto-idle)",
    tags: ["Activity", "Customisation"],
    authors: [Devs.newwares],
    isVencord: true,
    settings,

    start() {
        manualOnlineConfirmed = false;
        idleSince = null;
        remainNoticeId = null;
        applyTimeout();
    },

    stop() {
        setIdleTimeout?.(null);
        nativeTimeout = false;
        if (remainNoticeId) {
            dismissNotice(remainNoticeId);
            remainNoticeId = null;
        }
        idleSince = null;
        manualOnlineConfirmed = false;
    },

    gatewaySendBefore: {
        PRESENCE_UPDATE(d: Record<string, any>) {
            if (!d || typeof d !== "object") return;
            const timeoutMinutes = Number(settings.store.idleTimeout ?? 10);

            // Auto-idle disabled (0): block automatic afk/idle transitions
            if (!nativeTimeout && timeoutMinutes === 0 && (d.afk === true || (d.status === "idle" && d.since != null))) {
                d.afk = false;
                if (d.status === "idle") d.status = "online";
                d.since = null;
                return d;
            }

            // Custom timeout > 0: track idle start and gate premature idle transitions
            if (d.status === "idle" || (!nativeTimeout && d.afk === true)) {
                const now = Date.now();
                const thresholdMs = timeoutMinutes * 60_000;
                if (!nativeTimeout && d.since && typeof d.since === "number" && now - d.since < thresholdMs) {
                    d.status = "online";
                    d.afk = false;
                    d.since = null;
                    return d;
                }
                if (idleSince === null) idleSince = now;
                manualOnlineConfirmed = false;
                return;
            }

            // Remain in idle until confirmed
            if (idleSince !== null && d.status === "online") {
                if (!settings.store.remainInIdle) {
                    idleSince = null;
                    if (remainNoticeId) {
                        dismissNotice(remainNoticeId);
                        remainNoticeId = null;
                    }
                    return;
                }
                if (!manualOnlineConfirmed) {
                    d.status = "idle";
                    d.afk = true;
                    d.since = idleSince;
                    const alreadyQueued =
                        getCurrentNotice()?.message === BACK_ONLINE_MESSAGE ||
                        listNotices().some(n => n.message === BACK_ONLINE_MESSAGE);
                    if (!remainNoticeId && !alreadyQueued) {
                        remainNoticeId = showNotice({
                            message: BACK_ONLINE_MESSAGE,
                            buttonText: "Exit idle",
                            color: "DEFAULT",
                            callback: () => confirmBackOnline(),
                        });
                    }
                    return d;
                }
            }
        },
    },
});
