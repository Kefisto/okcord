import { addMessageAccessory, removeMessageAccessory } from "@api/MessageAccessories";
import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { setEmbedScript } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

// Both scripts are Vencord's playerFilter.js and recoverEmbed.js. They run in every web embed, so each checks where it is.
const EMBED = "/^https:\\/\\/www\\.youtube(?:-nocookie)?\\.com\\/embed\\//.test(location.href)";

const PLAYER_FILTER = `if (${EMBED}) (() => {
    const installed = Symbol.for("Vencord.YoutubeAdblock");
    if (window[installed]) {
        return;
    }
    window[installed] = true;

    const playerUrl = \`\${location.origin}/youtubei/v1/player\`;
    const resolveUrl = \`\${location.origin}/youtubei/v1/navigation/resolve_url\`;
    const adFields = ["adPlacements", "playerAds", "adSlots"];
    const readText = Response.prototype.text;
    const readJson = Response.prototype.json;

    function matchesEndpoint(url, endpoint) {
        return url === endpoint || url.startsWith(\`\${endpoint}?\`);
    }

    function isPlayerResponse(url) {
        return matchesEndpoint(url, playerUrl) || matchesEndpoint(url, resolveUrl);
    }

    function removeAds(data) {
        // resolve_url prefetches the player response inside the watch endpoint
        const prefetchedPlayer = data?.endpoint?.watchEndpoint?.unserializedPrefetchData?.playerResponse;
        if (prefetchedPlayer) {
            return removeAdFields(prefetchedPlayer);
        }

        return removeAdFields(data);
    }

    function removeAdFields(data) {
        if (!data || typeof data !== "object") {
            return false;
        }

        let changed = false;
        for (const field of adFields) {
            if (Object.hasOwn(data, field)) {
                delete data[field];
                changed = true;
            }
        }
        return changed;
    }

    Response.prototype.text = async function () {
        const text = await readText.call(this);
        if (!isPlayerResponse(this.url)) {
            return text;
        }

        try {
            const data = JSON.parse(text);
            if (removeAds(data)) {
                return JSON.stringify(data);
            }
        } catch {
            // Let the player handle errors in the original response.
        }

        return text;
    };

    Response.prototype.json = async function () {
        const data = await readJson.call(this);
        if (isPlayerResponse(this.url)) {
            removeAds(data);
        }
        return data;
    };
})();`;

const RECOVER_EMBED = `if (${EMBED}) addEventListener("load", () => {
(() => {
    const embed = window.ytcfg?.get("PLAYER_VARS")?.embedded_player_response;
    if (typeof embed !== "string") {
        return;
    }

    let playability;
    try {
        playability = JSON.parse(embed).previewPlayabilityStatus;
    } catch {
        return;
    }

    const identityDenied = playability?.errorCode === "PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED";
    if (location.hostname === "www.youtube-nocookie.com") {
        // Avoid infinite reload loops by only reloading if the referrer is the main YouTube site from below
        if (identityDenied && document.referrer.startsWith("https://www.youtube.com/")) {
            location.reload();
        }
        return;
    }

    const interstitial = playability?.errorScreen?.playerInterstitialRenderer?.content?.interstitialViewModel;
    const embeddingBlocked =
        playability?.status === "UNPLAYABLE" && interstitial?.description?.content?.includes("feature=emb_err_woyt");
    if (identityDenied || embeddingBlocked) {
        const url = new URL(location.href);
        url.hostname = "www.youtube-nocookie.com";
        location.replace(url);
    }
})();
});`;

const expandedDescriptions = new Set<string>();

const settings = definePluginSettings({
    fixBlockedEmbeds: {
        type: OptionType.BOOLEAN,
        description: "Restore videos blocked from displaying in Discord, for example by UMG",
        default: true,
        onChange: install,
    },
    blockAds: {
        type: OptionType.BOOLEAN,
        description: "Blocks ads in YouTube embeds and WatchTogether. Video may take some seconds to load, due to YouTube's anti-ad measures",
        default: true,
        onChange: install,
    },
    youtubeDescription: {
        type: OptionType.BOOLEAN,
        description: "Adds descriptions to youtube video embeds",
        default: false,
        restartNeeded: true,
    },
});

function install(): void {
    setEmbedScript?.("BetterYouTubeEmbeds.ads", settings.store.blockAds ? PLAYER_FILTER : null);
    setEmbedScript?.("BetterYouTubeEmbeds.blocked", settings.store.fixBlockedEmbeds ? RECOVER_EMBED : null);
}

definePlugin({
    name: "BetterYouTubeEmbeds",
    description: "Block ads & bypass UMG blocks",
    tags: ["Media", "Utility"],
    authors: [Devs.coolelectronics, Devs.ImLvna, Devs.Ven, Devs.arHSM],
    isVencord: true,
    isModified: true,
    settings,

    start() {
        install();
        if (!settings.store.youtubeDescription) return;
        addMessageAccessory("BetterYouTubeEmbeds", ({ message, channelId, messageId }) => {
            const description = message.embeds?.find((embed: Record<string, any>) => embed?.type === "video")?.description;
            if (typeof description !== "string" || !description) return null;
            if (description.length <= 20) return { type: "text", text: description };
            return {
                type: "button",
                id: `better-youtube-description-${messageId}`,
                label: expandedDescriptions.has(messageId) ? description : `${description.substring(0, 20)}...`,
                tooltip: description,
                size: "small",
                variant: "secondary",
                action: `${channelId}:${messageId}`,
            };
        }, undefined, event => {
            const [channelId, messageId] = (event.action ?? "").split(":");
            if (!expandedDescriptions.delete(messageId)) expandedDescriptions.add(messageId);
            updateMessage(channelId, messageId);
        });
    },

    stop() {
        setEmbedScript?.("BetterYouTubeEmbeds.ads", null);
        setEmbedScript?.("BetterYouTubeEmbeds.blocked", null);
        removeMessageAccessory("BetterYouTubeEmbeds");
        expandedDescriptions.clear();
    },
});
