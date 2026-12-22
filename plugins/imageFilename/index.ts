import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const IMAGE_EXTENSION = /\.(png|jpg|jpeg|gif|webp|avif)$/i;
const GIF_HOST = /^(.+?\.)?(tenor|giphy|imgur)\.com$/i;

const settings = definePluginSettings({
    showFullUrl: {
        description: "Show the full URL of the image instead of just the file name. Always enabled for GIFs because they usually have no meaningful file name",
        type: OptionType.BOOLEAN,
        default: false,
    },
});

function getTitle(src: unknown): string | undefined {
    const url = typeof src === "string" ? URL.parse(src) : null;
    if (!url) return;
    const isGif = GIF_HOST.test(url.hostname);
    if (!isGif && !IMAGE_EXTENSION.test(url.pathname)) return;
    if (isGif || settings.store.showFullUrl) return url.href;
    const name = url.pathname.split("/").pop()!;
    try {
        return decodeURIComponent(name);
    } catch {
        return name;
    }
}

/** Phoenix shows the description of a picture while the pointer is on it. Your own words for it stay in front. */
function describe(media: Record<string, any> | null | undefined, title: string | undefined): boolean {
    if (!media || !title || media.description?.includes(title)) return false;
    media.description = media.description ? `${media.description} (${title})` : title;
    return true;
}

function nameImages(message: Record<string, any>): boolean {
    let changed = false;
    const add = (media: any, title: string | undefined) => {
        changed = describe(media, title) || changed;
    };
    for (const attachment of message.attachments ?? []) {
        // A renamed upload keeps its shown name in title.
        const name = attachment.title && !settings.store.showFullUrl ? `${attachment.title}.${attachment.filename?.split(".").pop()}` : undefined;
        const title = getTitle(attachment.url);
        add(attachment, title && (name ?? title));
    }
    for (const embed of message.embeds ?? []) {
        if (embed.type !== "image" && embed.type !== "gifv" && !embed.image) continue;
        const title = getTitle(embed.type === "rich" ? embed.image?.url : embed.url ?? embed.image?.url ?? embed.thumbnail?.url);
        for (const media of [embed.image, embed.thumbnail, embed.video]) add(media, title);
    }
    for (const { message: forwarded } of message.message_snapshots ?? []) {
        if (forwarded) changed = nameImages(forwarded) || changed;
    }
    return changed;
}

function rewrite(message: Record<string, any>): Record<string, any> | void {
    if (nameImages(message)) return message;
}

definePlugin({
    name: "ImageFilename",
    description: "Display the file name of images & GIFs as a tooltip when hovering over them",
    tags: ["Media", "Utility"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    gatewayBefore: {
        MESSAGE_CREATE: rewrite,
        MESSAGE_UPDATE: rewrite,
    },
    rewriteHistory: rewrite,
});
