import { canvas, decode, encodeGif } from "@api/Images";
import { removeCancelledMessage } from "@api/MessageEvents";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, UserStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { insertTextIntoChatInputBox } from "@utils/discord";
import { log } from "@utils/Logger";
import { openModal, showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { uploadFiles } from "@utils/upload";
import { keepTheme, loadThemes, restoreTheme } from "./clientTheme";

const mediaSizes = [16, 32, 48, 56, 64, 96, 128, 160, 256, 512, 1024] as const;
const DEFAULT_EMOJI_SIZE = 48;
const DEFAULT_STICKER_SIZE = 160;

const CUSTOM_EMOJI_RE = /(?<!\\)<(a?):([a-zA-Z0-9_]+):(\d+)>/g;
const FAKE_NITRO_EMOJI_RE = /\/emojis\/(\d+?)\.(png|webp|gif)/;
const FAKE_NITRO_STICKER_RE = /\/stickers\/(\d+?)\./;
const FAKE_NITRO_GIF_STICKER_RE = /\/attachments\/\d+?\/\d+?\/(\d+?)\.gif/;
const HYPERLINK_RE = /\[.+?\]\((https?:\/\/.+?)\)/;
const HYPERLINK_ONLY_RE = new RegExp(`^${HYPERLINK_RE.source}$`);
const TOKEN_OR_LINK_RE = /\[[^\]]+\]\((https?:\/\/[^)\s]+)\)|(https?:\/\/\S+)/g;

const APNG = 2;
const MOST_GIF_PIXELS = 4096 * 4096;
const NITRO = 2;

interface CachedStickerInfo {
    name: string;
    format_type: number;
    guild_id?: string;
    pack_id?: string;
    available?: boolean;
}

interface CachedEmojiInfo {
    id: string;
    name: string;
    animated: boolean;
    available: boolean;
    guildId: string;
}

let realPremiumType = 0;
let originalPremiumType: number | null = null;
let didSpoofPremium = false;
let capturedRealPremium = false;
const guildEmojis = new Map<string, Map<string, CachedEmojiInfo>>();
const emojiById = new Map<string, CachedEmojiInfo>();
const channelToGuild = new Map<string, string>();
const stickerInfo = new Map<string, CachedStickerInfo>();

const settings = definePluginSettings({
    enableEmojiBypass: {
        description: "Allows sending fake emojis (also bypasses missing permission to use custom emojis)",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
    emojiSize: {
        description: "Size of the emojis when sending",
        type: OptionType.SELECT,
        default: DEFAULT_EMOJI_SIZE,
        options: mediaSizes.map(size => ({
            label: `${size}px`,
            value: size,
            default: size === DEFAULT_EMOJI_SIZE,
        })),
    },
    transformEmojis: {
        description: "Whether to transform fake emojis into real ones",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
    enableStickerBypass: {
        description: "Allows sending fake stickers (also bypasses missing permission to use stickers)",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
    stickerSize: {
        description: "Size of the stickers when sending",
        type: OptionType.SELECT,
        default: DEFAULT_STICKER_SIZE,
        options: mediaSizes.map(size => ({
            label: `${size}px`,
            value: size,
            default: size === DEFAULT_STICKER_SIZE,
        })),
    },
    transformStickers: {
        description: "Whether to transform fake stickers into real ones",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
    transformCompoundSentence: {
        description: "Whether to transform fake stickers and emojis in compound sentences (sentences with more content than just the fake emoji or sticker link)",
        type: OptionType.BOOLEAN,
        default: false,
    },
    enableStreamQualityBypass: {
        description: "Allow streaming in nitro quality",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
    enableClipsBypass: {
        description: "Allow using Clips without Nitro",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
    useStickerHyperLinks: {
        description: "Whether to use hyperlinks when sending fake stickers",
        type: OptionType.BOOLEAN,
        default: true,
    },
    useEmojiHyperLinks: {
        description: "Whether to use hyperlinks when sending fake emojis",
        type: OptionType.BOOLEAN,
        default: true,
    },
    hyperLinkText: {
        description: "What text the hyperlink should use. {{NAME}} will be replaced with the emoji/sticker name.",
        type: OptionType.STRING,
        default: "{{NAME}}",
    },
    disableEmbedPermissionCheck: {
        description: "Whether to disable the embed permission check when sending fake emojis and stickers",
        type: OptionType.BOOLEAN,
        default: false,
    },
});

function canUseEmotes(): boolean {
    return realPremiumType > 0;
}

function canUseStickers(): boolean {
    return realPremiumType > 1;
}

function getWordBoundary(str: string, offset: number): string {
    return !str[offset] || /\s/.test(str[offset]) ? "" : " ";
}

function formatHyperlink(name: string, url: string, useHyperlink: boolean): string {
    if (!useHyperlink) return url;
    const label = (settings.store.hyperLinkText || "{{NAME}}").replace(/\{\{NAME\}\}/g, name);
    return `[${label}](${url})`;
}

function hasPermission(channelId: string, permission: bigint): boolean {
    const channel = ChannelStore.getChannel(channelId);
    return !channel?.guild_id || PermissionStore.can(permission, channel);
}

function rewriteEmojis(channelId: string, content: string): string {
    if (!settings.store.enableEmojiBypass) return content;
    const guildId = channelToGuild.get(channelId) ?? ChannelStore.getChannel(channelId)?.guild_id;
    const localEmojis = guildId ? guildEmojis.get(guildId) : undefined;
    const size = Number(settings.store.emojiSize) || DEFAULT_EMOJI_SIZE;
    const hasExternalEmojiPerms = hasPermission(channelId, PermissionsBits.USE_EXTERNAL_EMOJIS);

    return content.replace(CUSTOM_EMOJI_RE, (full, animated: string, name: string, id: string, offset: number, origStr: string) => {
        const isAnimated = animated === "a";
        const cached = emojiById.get(id);
        const available = cached?.available !== false;

        if (available && (canUseEmotes() ? Boolean(localEmojis?.has(id)) || hasExternalEmojiPerms : !isAnimated && Boolean(localEmojis?.has(id)))) {
            return full;
        }

        const ext = isAnimated ? "gif" : "webp";
        const url = new URL(`https://cdn.discordapp.com/emojis/${id}.${ext}`);
        url.searchParams.set("size", String(size));
        url.searchParams.set("name", name);
        url.searchParams.set("lossless", "true");
        if (isAnimated) url.searchParams.set("animated", "true");

        const before = getWordBoundary(origStr, offset - 1);
        const after = getWordBoundary(origStr, offset + full.length);
        return `${before}${formatHyperlink(name, url.toString(), settings.store.useEmojiHyperLinks)}${after}`;
    });
}

/** The sticker a message would need Nitro or a permission for. */
function fakeSticker(channelId: string, id: string): CachedStickerInfo | null {
    if (!settings.store.enableStickerBypass) return null;
    const info = stickerInfo.get(id);
    // Stickers of a pack are free, and so are the ones we do not know.
    if (!info || info.pack_id) return null;
    const guildId = channelToGuild.get(channelId) ?? ChannelStore.getChannel(channelId)?.guild_id;
    const usable = canUseStickers() && hasPermission(channelId, PermissionsBits.USE_EXTERNAL_STICKERS) || guildId && info.guild_id === guildId;
    return info.available !== false && usable ? null : info;
}

function stickerLink(id: string, info: CachedStickerInfo): string {
    const url = new URL(`https://media.discordapp.net/stickers/${id}.${info.format_type === 4 ? "gif" : "png"}`);
    url.searchParams.set("size", String(Number(settings.store.stickerSize) || DEFAULT_STICKER_SIZE));
    url.searchParams.set("name", info.name);
    url.searchParams.set("lossless", "true");
    return formatHyperlink(info.name, url.toString(), settings.store.useStickerHyperLinks);
}

/** Discord shows no embed for an animated PNG, so the sticker goes out as a gif. */
async function animatedSticker(id: string): Promise<Uint8Array> {
    const response = await fetch(`https://media.discordapp.net/stickers/${id}.png`);
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const frames = await decode(await response.bytes());
    const wanted = Number(settings.store.stickerSize) || DEFAULT_STICKER_SIZE;
    const size = Math.min(wanted, Math.floor(Math.sqrt(MOST_GIF_PIXELS / frames.length)));
    const scaled: Equicord.ImageFrame[] = [];
    for (const image of frames) {
        const scale = size / Math.max(image.width, image.height);
        const frame = await canvas(size, size, [{ image, x: 0, y: 0, width: Math.max(Math.round(image.width * scale), 1), height: Math.max(Math.round(image.height * scale), 1) }]);
        scaled.push({ ...frame, delay: image.delay });
    }
    return encodeGif(scaled);
}

async function sendAnimatedSticker(channelId: string, id: string, content: string, reference: Equicord.OutgoingMessage["messageReference"]): Promise<void> {
    try {
        const attachments = await uploadFiles(channelId, [{ name: `${id}.gif`, bytes: await animatedSticker(id) }]);
        await RestAPI.post({ url: `/channels/${channelId}/messages`, body: { content, attachments, ...(reference && { message_reference: reference }) } });
    } catch (e) {
        log.error("Failed to send an animated sticker", e);
        showToast?.("Failed to send the animated sticker.", "critical");
    }
}

/** Links without the permission to embed them stay plain links, so ask first. */
function askWithoutEmbeds(original: string, send: () => Promise<unknown>): void {
    // Closing the modal ourselves does not run onClose.
    const restore = () => {
        if (original) insertTextIntoChatInputBox(original);
    };
    const modal = openModal({
        title: "Hold on!",
        size: "sm",
        body: {
            type: "text",
            text: "You are trying to send/edit a message that contains a FakeNitro emoji or sticker, however you do not have permissions to embed links in the current channel. Are you sure you want to send this message? Your FakeNitro items will appear as a link only.",
        },
        footer: [
            { label: "Cancel", variant: "secondary", action: "cancel" },
            { label: "Send Anyway", variant: "primary", action: "send" },
        ],
        onAction(action) {
            modal.close();
            if (action !== "send") return restore();
            send().catch(() => showToast?.("Failed to send the message.", "critical"));
        },
        onClose: restore,
    });
}

function needsEmbedNotice(channelId: string): boolean {
    const channel = ChannelStore.getChannel(channelId);
    const permissions = channel?.guild_id && PermissionStore.computePermissions(channel);
    return !settings.store.disableEmbedPermissionCheck && typeof permissions === "bigint" && (permissions & PermissionsBits.EMBED_LINKS) === 0n;
}

function transformIncomingMessage(msg: Record<string, any>): boolean {
    if (!msg || typeof msg !== "object") return false;
    if (!settings.store.transformEmojis && !settings.store.transformStickers) return false;

    let changed = false;
    const strippedEmbedUrls = new Set<string>();
    const fakeStickers: { id: string; name: string; format_type: number; }[] = [];

    // Upstream: GIF attachments uploaded as animated FakeNitro stickers (/attachments/.../<stickerId>.gif)
    if (settings.store.transformStickers && Array.isArray(msg.attachments) && msg.attachments.length > 0) {
        const keptAttachments: any[] = [];
        for (const att of msg.attachments) {
            const url = typeof att?.url === "string" ? att.url : "";
            const isGif = att?.content_type === "image/gif" || url.includes(".gif");
            const gifMatch = isGif ? url.match(FAKE_NITRO_GIF_STICKER_RE) : null;
            const knownSticker = gifMatch ? stickerInfo.get(gifMatch[1]) : undefined;
            if (knownSticker && gifMatch) {
                fakeStickers.push({
                    id: gifMatch[1],
                    name: knownSticker.name,
                    format_type: 2,
                });
                changed = true;
            } else {
                keptAttachments.push(att);
            }
        }
        if (keptAttachments.length !== msg.attachments.length) {
            msg.attachments = keptAttachments;
        }
    }

    const content = typeof msg.content === "string" ? msg.content : "";
    const contentItems = content ? content.trim().split(/\s+/) : [];
    const isSingleItem = contentItems.length === 1 || HYPERLINK_ONLY_RE.test(content.trim());
    const allowContentTransform = Boolean(content) && (settings.store.transformCompoundSentence || isSingleItem);

    const nextContent = allowContentTransform
        ? content.replace(TOKEN_OR_LINK_RE, (full, mdUrl: string | undefined, rawUrl: string | undefined, offset: number) => {
            const target = mdUrl ?? rawUrl ?? "";
            if (!target) return full;
            // Suppressed links wrapped in <...> stay untouched
            if (offset > 0 && content[offset - 1] === "<") return full;

            if (settings.store.transformStickers) {
                const stickerMatch = target.match(FAKE_NITRO_STICKER_RE);
                if (stickerMatch) {
                    const id = stickerMatch[1];
                    const info = stickerInfo.get(id);
                    const parsedName = info?.name ?? URL.parse(target)?.searchParams.get("name") ?? "FakeNitroSticker";
                    fakeStickers.push({
                        id,
                        name: parsedName,
                        format_type: info?.format_type ?? (target.includes(".gif") ? 4 : 1),
                    });
                    strippedEmbedUrls.add(target);
                    changed = true;
                    return "";
                }
                const gifStickerMatch = target.match(FAKE_NITRO_GIF_STICKER_RE);
                if (gifStickerMatch) {
                    const info = stickerInfo.get(gifStickerMatch[1]);
                    if (info) {
                        fakeStickers.push({
                            id: gifStickerMatch[1],
                            name: info.name,
                            format_type: 2,
                        });
                        strippedEmbedUrls.add(target);
                        changed = true;
                        return "";
                    }
                }
            }

            if (settings.store.transformEmojis) {
                const emojiMatch = target.match(FAKE_NITRO_EMOJI_RE);
                if (emojiMatch) {
                    const [, id, ext] = emojiMatch;
                    const params = URL.parse(target)?.searchParams;
                    const cached = emojiById.get(id);
                    const name = cached?.name ?? params?.get("name") ?? "FakeNitroEmoji";
                    const isAnimated = ext === "gif" || params?.get("animated") === "true" || Boolean(cached?.animated);
                    strippedEmbedUrls.add(target);
                    changed = true;
                    return `<${isAnimated ? "a" : ""}:${name}:${id}>`;
                }
            }

            return full;
        })
        : content;

    if (!changed) return false;

    if (allowContentTransform) {
        msg.content = nextContent.trim();
    }

    if (fakeStickers.length > 0) {
        const existing = Array.isArray(msg.sticker_items) ? msg.sticker_items : [];
        const existingIds = new Set(existing.map((s: any) => String(s?.id)));
        for (const s of fakeStickers) {
            if (!existingIds.has(s.id)) existing.push(s);
        }
        msg.sticker_items = existing;
    }

    if (strippedEmbedUrls.size > 0 && Array.isArray(msg.embeds) && msg.embeds.length > 0) {
        msg.embeds = msg.embeds.filter((embed: any) => {
            if (embed?.type !== "image") return true;
            const url = embed.url ?? embed.image?.url;
            if (!url) return true;
            if (strippedEmbedUrls.has(url)) return false;
            if (settings.store.transformEmojis && FAKE_NITRO_EMOJI_RE.test(url)) return false;
            if (settings.store.transformStickers && FAKE_NITRO_STICKER_RE.test(url)) return false;
            return true;
        });
    }

    return true;
}

function recordGuildEmojis(guildId: string, emojis: any[]): void {
    const prev = guildEmojis.get(guildId);
    if (prev) {
        for (const id of prev.keys()) emojiById.delete(id);
    }
    const map = new Map<string, CachedEmojiInfo>();
    for (const e of emojis) {
        if (typeof e?.id !== "string") continue;
        const info: CachedEmojiInfo = {
            id: e.id,
            name: String(e.name ?? "emoji"),
            animated: Boolean(e.animated),
            available: e.available !== false,
            guildId,
        };
        map.set(e.id, info);
        emojiById.set(e.id, info);
    }
    guildEmojis.set(guildId, map);
}

function recordGuildStickers(guildId: string, stickers: any[]): void {
    for (const s of stickers) {
        if (typeof s?.id !== "string") continue;
        stickerInfo.set(s.id, {
            name: String(s.name ?? "sticker"),
            format_type: Number(s.format_type) || 1,
            guild_id: typeof s.guild_id === "string" ? s.guild_id : guildId,
            pack_id: typeof s.pack_id === "string" ? s.pack_id : undefined,
            available: s.available !== false,
        });
    }
}

function recordGuild(g: Record<string, any>): void {
    if (typeof g?.id !== "string") return;
    if (Array.isArray(g.channels)) {
        for (const ch of g.channels) {
            if (typeof ch?.id === "string") channelToGuild.set(ch.id, g.id);
        }
    }
    const emojis = Array.isArray(g.emojis)
        ? g.emojis
        : Array.isArray(g.partial_updates?.emojis)
            ? g.partial_updates.emojis
            : null;
    if (emojis) recordGuildEmojis(g.id, emojis);
    const stickers = Array.isArray(g.stickers)
        ? g.stickers
        : Array.isArray(g.partial_updates?.stickers)
            ? g.partial_updates.stickers
            : null;
    if (stickers) recordGuildStickers(g.id, stickers);
}

/** Phoenix refuses stickers that are locked behind boosts. fakeSticker still knows them, `recordGuildStickers` ran first. */
function unlockStickers(stickers: any): boolean {
    if (!settings.store.enableStickerBypass || !Array.isArray(stickers)) return false;
    let changed = false;
    for (const sticker of stickers) {
        if (sticker?.available !== false) continue;
        sticker.available = true;
        changed = true;
    }
    return changed;
}

const spoofsPremium = () => settings.store.enableEmojiBypass || settings.store.enableStickerBypass || settings.store.enableStreamQualityBypass;

function restoreClientTheme(userId: string | undefined, settingsProto: unknown, partial: boolean): string | null {
    return realPremiumType !== NITRO && userId && typeof settingsProto === "string" ? restoreTheme(userId, settingsProto, partial) : null;
}

function markSoundboardAvailable(data: any): boolean {
    if (!data || typeof data !== "object") return false;
    let changed = false;
    if (Array.isArray(data.soundboard_sounds)) {
        for (const s of data.soundboard_sounds) {
            if (s && s.available === false) {
                s.available = true;
                changed = true;
            }
        }
    } else if (data.available === false) {
        data.available = true;
        changed = true;
    }
    return changed;
}

definePlugin({
    name: "FakeNitro",
    description: "Allows you to send fake emojis/stickers, use nitro themes, and stream in nitro quality",
    authors: [Devs.Arjix, Devs.D3SOX, Devs.Ven, Devs.fawn, Devs.captain, Devs.Nuckyz, Devs.AutumnVN, Devs.sadan],
    isVencord: true,
    tags: ["Emotes", "Appearance", "Customisation", "Chat"],
    settings,

    start() {
        void loadThemes();
        if (originalPremiumType !== null) {
            realPremiumType = originalPremiumType;
            capturedRealPremium = true;
        } else if (!capturedRealPremium && !didSpoofPremium) {
            const me = UserStore.getCurrentUser();
            if (me && typeof me.premium_type === "number") {
                originalPremiumType = me.premium_type;
                realPremiumType = me.premium_type;
                capturedRealPremium = true;
            }
        }
        for (const g of GuildStore.getGuilds()) recordGuild(g);
        for (const ch of ChannelStore.getChannels()) {
            if (typeof ch?.id === "string" && typeof ch?.guild_id === "string") {
                channelToGuild.set(ch.id, ch.guild_id);
            }
        }
    },

    stop() {
        // Keep `originalPremiumType` and `didSpoofPremium` so toggling FakeNitro off/on
        // does not treat our previously spoofed `stores.me().premium_type = 2` as real Nitro.
        realPremiumType = originalPremiumType ?? 0;
        capturedRealPremium = originalPremiumType !== null;
        guildEmojis.clear();
        emojiById.clear();
        channelToGuild.clear();
        stickerInfo.clear();
    },

    gateway: {
        GUILD_DELETE(g: { id?: string; }) {
            if (typeof g?.id !== "string") return;
            const prev = guildEmojis.get(g.id);
            if (prev) {
                for (const id of prev.keys()) emojiById.delete(id);
                guildEmojis.delete(g.id);
            }
            for (const [sid, info] of stickerInfo) {
                if (info.guild_id === g.id) stickerInfo.delete(sid);
            }
            for (const [cid, gid] of channelToGuild) {
                if (gid === g.id) channelToGuild.delete(cid);
            }
        },
        GUILD_EMOJIS_UPDATE(data: { guild_id?: string; emojis?: any[]; }) {
            if (typeof data?.guild_id === "string" && Array.isArray(data.emojis)) {
                recordGuildEmojis(data.guild_id, data.emojis);
            }
        },
        CHANNEL_CREATE(ch: { id?: string; guild_id?: string; }) {
            if (typeof ch?.id === "string" && typeof ch?.guild_id === "string") {
                channelToGuild.set(ch.id, ch.guild_id);
            }
        },
        CHANNEL_DELETE(ch: { id?: string; }) {
            if (typeof ch?.id === "string") channelToGuild.delete(ch.id);
        },
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            // Capture real Nitro tier BEFORE spoofing premium_type for stream quality bypass.
            const incoming = Number(data?.user?.premium_type ?? 0);
            originalPremiumType = incoming;
            realPremiumType = incoming;
            capturedRealPremium = true;
            let changed = false;
            for (const guild of Array.isArray(data?.guilds) ? data.guilds : []) {
                recordGuild(guild);
                changed = unlockStickers(guild?.stickers) || changed;
            }
            const proto = restoreClientTheme(data?.user?.id, data?.user_settings_proto, false);
            if (proto) {
                data.user_settings_proto = proto;
                changed = true;
            }
            didSpoofPremium = Boolean(spoofsPremium() && data?.user && incoming !== NITRO);
            if (didSpoofPremium) {
                data.user.real_premium_type = incoming;
                data.user.premium_type = NITRO;
            }
            if (changed || didSpoofPremium) return data;
        },
        GUILD_CREATE(guild: Record<string, any>) {
            recordGuild(guild);
            if (unlockStickers(guild?.stickers)) return guild;
        },
        GUILD_STICKERS_UPDATE(data: Record<string, any>) {
            if (typeof data?.guild_id !== "string" || !Array.isArray(data.stickers)) return;
            recordGuildStickers(data.guild_id, data.stickers);
            if (unlockStickers(data.stickers)) return data;
        },
        USER_SETTINGS_PROTO_UPDATE(data: Record<string, any>) {
            if (data?.settings?.type !== 1) return;
            const proto = restoreClientTheme(UserStore.getCurrentUser()?.id, data.settings.proto, data.partial === true);
            if (!proto) return;
            data.settings.proto = proto;
            return data;
        },
        "equicord:settings-response"(response: Record<string, any>) {
            if (!response.url?.startsWith("/users/@me/settings-proto/1")) return;
            const proto = restoreClientTheme(UserStore.getCurrentUser()?.id, response.body?.settings, false);
            if (!proto) return;
            response.body.settings = proto;
            return response;
        },
        USER_UPDATE(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            const me = UserStore.getCurrentUser();
            if (me?.id && data.id && data.id !== me.id) return;
            if (typeof data.premium_type === "number") {
                originalPremiumType = data.premium_type;
                realPremiumType = data.premium_type;
                capturedRealPremium = true;
                if (spoofsPremium() && data.premium_type !== NITRO) {
                    data.real_premium_type = data.premium_type;
                    data.premium_type = NITRO;
                    didSpoofPremium = true;
                    return data;
                }
                didSpoofPremium = false;
            }
        },
        MESSAGE_CREATE(data: Record<string, any>) {
            if (transformIncomingMessage(data)) return data;
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (transformIncomingMessage(data)) return data;
        },
        SOUNDBOARD_SOUNDS(data: Record<string, any>) {
            if (markSoundboardAvailable(data)) return data;
        },
        SOUNDBOARD_SOUNDS_RECEIVED(data: Record<string, any>) {
            if (markSoundboardAvailable(data)) return data;
        },
        GUILD_SOUNDBOARD_SOUND_CREATE(data: Record<string, any>) {
            if (markSoundboardAvailable(data)) return data;
        },
        GUILD_SOUNDBOARD_SOUND_UPDATE(data: Record<string, any>) {
            if (markSoundboardAvailable(data)) return data;
        },
        GUILD_SOUNDBOARD_SOUNDS_UPDATE(data: Record<string, any>) {
            if (markSoundboardAvailable(data)) return data;
        },
    },

    rewriteHistory(message) {
        if (transformIncomingMessage(message)) return message;
    },

    onBeforeMessageSend(channelId, message, options) {
        if (typeof message.content !== "string" || message.content.trim().startsWith("/")) return;
        const original = message.content;
        const content = original.includes("<") ? rewriteEmojis(channelId, original) : original;
        const [stickerId] = options.stickerIds;
        const sticker = stickerId ? fakeSticker(channelId, stickerId) : null;
        const alone = !options.uploads.length;

        if (sticker?.format_type === APNG && alone) {
            removeCancelledMessage(channelId, message);
            if (hasPermission(channelId, PermissionsBits.ATTACH_FILES)) {
                void sendAnimatedSticker(channelId, stickerId, content, message.messageReference);
            } else {
                showAlert("Hold on!", "You cannot send this message because it contains an animated FakeNitro sticker, and you do not have permissions to attach files in the current channel. Please remove the sticker to proceed.");
            }
            return { cancel: true };
        }
        if ((sticker || content !== original) && alone && needsEmbedNotice(channelId)) {
            const link = sticker ? stickerLink(stickerId, sticker) : "";
            const body = {
                content: `${content}${getWordBoundary(content, content.length - 1)}${link}`.trim(),
                nonce: message.nonce,
                ...(message.messageReference && { message_reference: message.messageReference }),
            };
            removeCancelledMessage(channelId, message);
            askWithoutEmbeds(original, () => RestAPI.post({ url: `/channels/${channelId}/messages`, body }));
            return { cancel: true };
        }
        message.content = content;
    },

    onBeforeMessageEdit(channelId, messageId, message) {
        if (typeof message.content !== "string" || !message.content.includes("<")) return;
        const content = rewriteEmojis(channelId, message.content);
        if (content !== message.content && needsEmbedNotice(channelId)) {
            askWithoutEmbeds("", () => RestAPI.patch({ url: `/channels/${channelId}/messages/${messageId}`, body: { content } }));
            return { cancel: true };
        }
        message.content = content;
    },

    onBeforeRestRequest(req) {
        if (req.method === "PATCH" && req.url.startsWith("/users/@me/settings-proto/1")) {
            const userId = UserStore.getCurrentUser()?.id;
            const kept = realPremiumType !== NITRO && userId && typeof req.body?.settings === "string" ? keepTheme(userId, req.body.settings) : null;
            if (kept) req.body.settings = kept;
            return;
        }
        if (req.method !== "POST") return;
        const chMatch = req.url.match(/^\/channels\/(\d+)\/messages(?:\?|$)/);
        if (!chMatch) return;

        const ids: unknown = req.body?.sticker_ids;
        if (!Array.isArray(ids) || ids.length === 0) return;

        const channelId = chMatch[1];
        const keptIds: string[] = [];
        const links: string[] = [];

        for (const rawId of ids) {
            const id = String(rawId);
            const info = fakeSticker(channelId, id);
            if (info) links.push(stickerLink(id, info));
            else keptIds.push(id);
        }

        if (links.length === 0) return;

        if (keptIds.length > 0) {
            req.body.sticker_ids = keptIds;
        } else {
            delete req.body.sticker_ids;
        }

        const existing = typeof req.body.content === "string" ? req.body.content : "";
        const boundary = getWordBoundary(existing, existing.length - 1);
        req.body.content = `${existing}${boundary}${links.join(" ")}`.trim();
    },
});
