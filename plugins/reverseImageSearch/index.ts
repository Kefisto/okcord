import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin from "@utils/types";

const Engines: Record<string, string> = {
    Google: "https://lens.google.com/uploadbyurl?url=",
    Yandex: "https://yandex.com/images/search?rpt=imageview&url=",
    SauceNAO: "https://saucenao.com/search.php?url=",
    IQDB: "https://iqdb.org/?url=",
    Bing: "https://www.bing.com/images/search?view=detailv2&iss=sbi&q=imgurl:",
    TinEye: "https://www.tineye.com/search?url=",
    ImgOps: "https://imgops.com/start?url=",
};

const IMAGE_NAME = /\.(png|jpe?g|gif|webp|avif|bmp)$/i;
const IMAGE_LINK = /https?:\/\/\S+\.(?:png|jpe?g|gif|webp|avif|bmp)(?:\?\S*)?/gi;
const MOST_IMAGES = 10;

/** The addresses of a message's pictures. Phoenix only says which one a menu is for when it is an attachment. */
function images(message: Record<string, any>, attachmentId?: string): string[] {
    const shown = message.message_snapshots?.[0]?.message ?? message;
    const attachments = (shown.attachments ?? []).filter((item: any) => !attachmentId || item.id === attachmentId);
    if (attachmentId && !attachments.length) return [];
    const found: unknown[] = attachments
        .filter((item: any) => item.content_type?.startsWith("image/") || IMAGE_NAME.test(item.filename))
        .map((item: any) => item.url ?? item.proxy_url);
    if (!attachmentId) {
        for (const embed of shown.embeds ?? []) {
            const image = embed.image ?? embed.thumbnail;
            found.push(image?.url ?? image?.proxy_url);
        }
        if (!found.length) found.push(...shown.content?.match(IMAGE_LINK) ?? []);
    }
    return [...new Set(found.filter((src): src is string => typeof src === "string" && /^https?:\/\//i.test(src)))].slice(0, MOST_IMAGES);
}

function searchItem(src: string, id: string, label: string): Equicord.ContextMenuChildItem {
    const encoded = encodeURIComponent(src);
    return {
        id,
        label,
        children: [
            ...Object.entries(Engines).map(([engine, url]) => ({
                id: `${id}-${engine}`,
                label: engine,
                onClick() {
                    openExternal?.(url + encoded);
                },
            })),
            {
                id: `${id}-all`,
                label: "All",
                onClick() {
                    for (const url of Object.values(Engines)) openExternal?.(url + encoded);
                },
            },
        ],
    };
}

const searchMenu: NavContextMenuPatchCallback = (children, { navId, channelId, messageId, attachmentId }) => {
    const message = channelId && messageId ? MessageStore.getMessage(channelId, messageId) : undefined;
    const found = message ? images(message, attachmentId) : [];
    if (!found.length) return;
    const group = findGroupChildrenByChildId(navId === "message" ? "copy-link" : "copy-native-link", children);
    if (!group && navId === "message") return;
    found.forEach((src, i) => (group ?? children).push(searchItem(src, i ? `search-image-${i + 1}` : "search-image", found.length > 1 ? `Search Image ${i + 1}` : "Search Image")));
};

definePlugin({
    name: "ReverseImageSearch",
    description: "Adds ImageSearch to image context menus",
    authors: [Devs.Ven, Devs.Nuckyz],
    isVencord: true,
    tags: ["Media", "Utility"],

    contextMenus: {
        "message": searchMenu,
        "image-context": searchMenu,
    },
});
