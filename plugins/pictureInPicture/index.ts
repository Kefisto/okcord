import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { openExternal, openVideoWindow, setExperiment, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const HOST = /^https:\/\/(?:cdn\.discordapp\.com|media\.discordapp\.net|images-ext-\d+\.discordapp\.net)\//;

/** Phoenix's own floating player. It keeps the picture playing where it was. */
const STICKY_EXPERIMENT = "2026-11-media-picture-in-picture";

interface Video {
    url: string;
    width?: number;
    height?: number;
}

const settings = definePluginSettings({
    loop: {
        description: "Whether to make the PiP video loop or not",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: false,
    },
});

/** The first video of a message that Discord's own hosts serve. */
function findVideo(message: Record<string, any> | undefined): Video | undefined {
    const shown = message?.message_snapshots?.[0]?.message ?? message;
    const attachments = (shown?.attachments ?? []).filter((file: any) => file.content_type?.startsWith("video/") || /\.(?:mp4|webm|mov)$/i.test(file.filename ?? ""));
    const embeds = (shown?.embeds ?? []).map((embed: any) => embed.video);
    for (const video of [...attachments, ...embeds]) {
        const url = [video?.url, video?.proxy_url].find(link => typeof link === "string" && HOST.test(link));
        if (url) return { url, width: video.width ?? undefined, height: video.height ?? undefined };
    }
}

definePlugin({
    name: "PictureInPicture",
    description: "Adds picture in picture to videos",
    tags: ["Media", "Utility"],
    authors: [Devs.Lumap],
    isVencord: true,
    isModified: true,
    settings,

    start() {
        setExperiment?.(STICKY_EXPERIMENT, 1);
    },

    stop() {
        setExperiment?.(STICKY_EXPERIMENT, null);
    },

    settingsAboutComponent: () => setExperiment ? {
        type: "text",
        text: "The button over a message opens its video in a window above all others. To have a playing video follow you through Discord, turn on \"Sticky media playback\" in Discord's Chat settings.",
    } : null,

    messagePopoverButton: {
        icon: "icons/WindowLaunch.svg",
        render(message) {
            if (!openVideoWindow || !findVideo(message)) return null;
            return {
                label: "Picture in Picture",
                icon: "icons/WindowLaunch.svg",
                async onClick(event) {
                    const video = findVideo(await getContextMessage(event));
                    if (!video) return;
                    try {
                        openVideoWindow!({ ...video, loop: settings.store.loop });
                    } catch {
                        showToast?.("Picture in Picture needs the WebView2 runtime, so the video opens in your browser.", "warning");
                        openExternal?.(video.url);
                    }
                },
            };
        },
    },
});
