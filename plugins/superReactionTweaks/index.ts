import { isPluginEnabled } from "@api/PluginManager";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { setSuperReactByDefault } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const BURST_ANIMATION_MS = 3000;
let activeBurstTimestamps: number[] = [];

const settings = definePluginSettings({
    superReactByDefault: {
        type: OptionType.BOOLEAN,
        description: "Reaction picker will default to Super Reactions",
        default: true,
        onChange: applyDefault,
    },
    unlimitedSuperReactionPlaying: {
        type: OptionType.BOOLEAN,
        description: "Remove the limit on Super Reactions playing at once",
        default: false,
    },
    superReactionPlayingLimit: {
        description: "Max Super Reactions to play at once. 0 to disable playing Super Reactions",
        type: OptionType.SLIDER,
        default: 20,
        markers: [0, 5, 10, 20, 40, 60, 80, 100],
        disabled() { return this.store.unlimitedSuperReactionPlaying; },
    },
});

function shouldPlayBurstReaction(playingCount: number): boolean {
    if (settings.store.unlimitedSuperReactionPlaying) return true;
    if (settings.store.superReactionPlayingLimit > playingCount) return true;
    return false;
}

function applyDefault(): void {
    // FakeNitro shows this client a Nitro account, and without a real one the picker would open on what cannot be sent.
    setSuperReactByDefault?.(settings.store.superReactByDefault && !isPluginEnabled("FakeNitro") && Number(UserStore.getCurrentUser()?.premium_type ?? 0) > 0);
}

definePlugin({
    name: "SuperReactionTweaks",
    description: "Customize the limit of Super Reactions playing at once, and super react by default",
    tags: ["Reactions", "Emotes"],
    authors: [Devs.FieryFlames, Devs.ant0n],
    isVencord: true,
    settings,

    start() {
        activeBurstTimestamps = [];
        applyDefault();
    },

    stop() {
        activeBurstTimestamps = [];
        setSuperReactByDefault?.(false);
    },

    gatewayBefore: {
        MESSAGE_REACTION_ADD(data: any) {
            if (!data || (!data.burst && data.type !== 1)) return;
            const now = Date.now();
            activeBurstTimestamps = activeBurstTimestamps.filter(ts => now - ts < BURST_ANIMATION_MS);
            if (!shouldPlayBurstReaction(activeBurstTimestamps.length)) {
                const next = { ...data, burst: false, type: 0 };
                delete next.burst_colors;
                return next;
            }
            activeBurstTimestamps.push(now);
        },
        MESSAGE_CREATE(data: any) {
            if (!data || !Array.isArray(data.reactions)) return;
            if (!settings.store.unlimitedSuperReactionPlaying && settings.store.superReactionPlayingLimit === 0) {
                let changed = false;
                const reactions = data.reactions.map((r: any) => {
                    if (r?.burst_colors?.length) {
                        changed = true;
                        const copy = { ...r };
                        delete copy.burst_colors;
                        return copy;
                    }
                    return r;
                });
                if (changed) return { ...data, reactions };
            }
        },
    },

    gateway: {
        READY: applyDefault,
        USER_UPDATE: applyDefault,
    },
});
