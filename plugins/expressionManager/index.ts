import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, MessageStore, PermissionStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, PermissionsBits } from "@utils/constants";
import { log } from "@utils/Logger";
import { confirmAction, openModal } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import { fields, fromBase64, message, take, toBase64 } from "@utils/proto";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const STICKER_EXT_MAP: Record<number, string> = {
    1: "png",
    2: "png",
    3: "json",
    4: "gif",
};

const LOTTIE = 3;
const MOST_STICKER_BYTES = 512 * 1024;
const STICKER_SLOTS = [5, 15, 30, 60];

interface StickerItem {
    id: string;
    name: string;
    format_type: number;
    tags?: string;
    description?: string | null;
}

interface FoundExpression {
    kind: "emojis" | "stickers";
    id: string;
    name: string;
    url: string;
    guildId: string;
    formatType: number;
}

const expressions = new WeakMap<Equicord.ContextMenuContext, FoundExpression | null>();

function openExpressionModal(url: string, name: string, target?: FoundExpression) {
    const sticker = target?.kind === "stickers";
    const guilds = target ? [] : GuildStore.getGuilds().filter(guild =>
        PermissionStore.can(PermissionsBits.CREATE_GUILD_EXPRESSIONS, guild)
    );
    const current = ChannelStore.getChannel(SelectedChannelStore.getChannelId() ?? "")?.guild_id;
    let guildId = target?.guildId ?? guilds.find(guild => guild.id === current)?.id ?? guilds[0]?.id;
    let saving = false;
    const children: Equicord.UiNode[] = [{ type: "image", src: url, size: 96 }];
    if (!target) {
        children.push({
            type: "select", id: "guild", action: "guild", value: guildId ?? "",
            options: guilds.map(guild => ({ label: guild.name, value: guild.id })),
        });
    }
    children.push({ type: "input", id: "name", action: "name", value: name, placeholder: "Name" });
    const modal = openModal({
        title: sticker ? "Edit Sticker" : target ? "Edit Emoji" : "Upload as Emoji",
        body: { type: "stack", gap: 8, children },
        footer: [{ label: target ? "Save" : "Upload", action: "save", variant: "primary" }],
        async onAction(action, value) {
            if (saving) return;
            if (action === "name") name = (value ?? "").trim();
            if (action === "guild") guildId = value;
            if (action !== "save") return;
            const guild = guildId && GuildStore.getGuild(guildId);
            if (!guild || !PermissionStore.can(target ? PermissionsBits.MANAGE_GUILD_EXPRESSIONS : PermissionsBits.CREATE_GUILD_EXPRESSIONS, guild)) {
                showToast?.("Select a server where you can manage this expression.", "danger");
                return;
            }
            if (sticker ? name.length < 2 || name.length > 30 : !/^[a-zA-Z0-9_]{2,32}$/.test(name)) {
                showToast?.(sticker ? "Invalid sticker name." : "Invalid emoji name.", "danger");
                return;
            }
            saving = true;
            try {
                if (target) {
                    await RestAPI.patch({ url: `/guilds/${target.guildId}/${target.kind}/${target.id}`, body: { name } });
                } else {
                    const response = await fetch(url);
                    const type = response.headers.get("content-type")?.split(";")[0];
                    if (!response.ok || !type || !/^image\/(png|jpeg|gif|webp)$/.test(type)) throw new Error("Invalid image.");
                    const bytes = await response.bytes();
                    let binary = "";
                    for (let i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
                    await RestAPI.post({ url: `/guilds/${guildId}/emojis`, body: { name, image: `data:${type};base64,${btoa(binary)}` } });
                }
                modal.close();
            } catch (error) {
                showToast?.(String(error), "critical");
            } finally {
                saving = false;
            }
        },
    });
}

const stickerUrl = ({ id, format_type }: StickerItem, size: number) => `https://media.discordapp.net/stickers/${id}.${STICKER_EXT_MAP[format_type] ?? "png"}?size=${size}&lossless=true&animated=true`;

function stickerGuilds(): any[] {
    return GuildStore.getGuilds().filter(guild => {
        if (!PermissionStore.can(PermissionsBits.CREATE_GUILD_EXPRESSIONS, guild)) return false;
        const tier = Number(guild.premium_tier) || 0;
        const slots = tier === 3 && guild.features?.includes("MORE_STICKERS") ? 120 : STICKER_SLOTS[tier] ?? STICKER_SLOTS[0];
        return !Array.isArray(guild.stickers) || guild.stickers.length < slots;
    }).sort((a, b) => String(a.name).localeCompare(String(b.name)));
}

/** The largest version of a sticker that a server takes. */
async function fetchSticker(sticker: StickerItem): Promise<Uint8Array> {
    for (let size = 4096; size >= 16; size /= 2) {
        const response = await fetch(stickerUrl(sticker, size));
        if (!response.ok) throw new Error(`Failed to fetch the sticker: ${response.status}`);
        const bytes = await response.bytes();
        if (bytes.length <= MOST_STICKER_BYTES) return bytes;
    }
    throw new Error(`Failed to fetch sticker within size limit of ${MOST_STICKER_BYTES / 1024}KiB`);
}

function openCloneSticker(sticker: StickerItem): void {
    const guilds = stickerGuilds();
    if (!guilds.length) {
        showToast?.("No server with a free sticker slot where you can create expressions.", "warning");
        return;
    }
    const current = ChannelStore.getChannel(SelectedChannelStore.getChannelId() ?? "")?.guild_id;
    let guildId: string = guilds.find(guild => guild.id === current)?.id ?? guilds[0].id;
    let { name } = sticker;
    let cloning = false;
    const modal = openModal({
        title: `Clone ${sticker.name}`,
        body: {
            type: "stack",
            gap: 8,
            children: [
                { type: "image", src: stickerUrl(sticker, 256), size: 96 },
                { type: "text", text: "Custom Name", weight: 600 },
                { type: "input", id: "sticker-name", action: "name", value: name, placeholder: "Name" },
                { type: "select", id: "sticker-guild", action: "guild", value: guildId, options: guilds.map(guild => ({ label: guild.name, value: guild.id })) },
            ],
        },
        footer: [{ label: "Clone", action: "clone", variant: "primary" }],
        async onAction(action, value) {
            if (action === "name") name = (value ?? "").trim();
            if (action === "guild" && value) guildId = value;
            if (action !== "clone" || cloning) return;
            if (name.length < 2 || name.length > 30) {
                showToast?.("Name must be between 2 and 30 characters.", "danger");
                return;
            }
            cloning = true;
            try {
                const extension = STICKER_EXT_MAP[sticker.format_type] ?? "png";
                await RestAPI.post({
                    url: `/guilds/${guildId}/stickers`,
                    form: [
                        { name: "name", value: name },
                        { name: "tags", value: sticker.tags || "\u{1f47b}" },
                        { name: "description", value: sticker.description ?? "" },
                        { name: "file", value: await fetchSticker(sticker), filename: `${sticker.id}.${extension}`, type: `image/${extension}` },
                    ],
                });
                showToast?.(`Successfully cloned ${name} to ${GuildStore.getGuild(guildId)?.name ?? "your server"}!`, "success");
                modal.close();
            } catch (e: any) {
                log.error("Failed to clone a sticker", e);
                showToast?.(`Failed to clone: ${e?.body?.message ?? "Something went wrong"}`, "critical");
            } finally {
                cloning = false;
            }
        },
    });
}

async function cloneSticker(item: StickerItem): Promise<void> {
    if (item.tags !== undefined) return openCloneSticker(item);
    const full = await RestAPI.get<StickerItem>({ url: `/stickers/${item.id}` }).then(({ body }) => body, () => item);
    openCloneSticker(full);
}

const emojiUrl = (id: string) => `https://cdn.discordapp.com/emojis/${id}.webp?size=128&lossless=true&animated=true`;

/** The custom emojis of a message and its reactions. */
function messageEmojis(shown: Record<string, any>): Map<string, string> {
    const found = new Map<string, string>();
    for (const [, name, id] of String(shown.content ?? "").matchAll(/<a?:(\w+)(?:~\d+)?:(\d+)>/g)) found.set(id, name);
    for (const [link, id] of String(shown.content ?? "").matchAll(/https:\/\/cdn\.discordapp\.com\/emojis\/(\d+)\.[\w?&=%]*/g)) {
        if (!found.has(id)) found.set(id, URL.parse(link)?.searchParams.get("name") ?? "FakeNitroEmoji");
    }
    for (const { emoji } of shown.reactions ?? []) {
        if (emoji?.id) found.set(emoji.id, emoji.name ?? "emoji");
    }
    return found;
}

// FrecencyUserSettings: how often each expression was used, one map per picker.
const FRECENCY_URL = "/users/@me/settings-proto/2";
const STICKER_FRECENCY = 4;
const EMOJI_FRECENCY = 6;
const REACTION_FRECENCY = 13;
const MOST_LISTED = 100;
const frequent = new Map<number, Set<string>>();

/** Emojis are keyed by a string, stickers by a little-endian fixed64. */
function frecencyKey(entry: number[], number: number): string {
    const key = fields(entry).find(field => field.number === 1)?.payload ?? [];
    if (number !== STICKER_FRECENCY) return new TextDecoder().decode(Uint8Array.from(key));
    return key.reduceRight((value, byte) => value << 8n | BigInt(byte), 0n).toString();
}

async function loadFrecency(): Promise<void> {
    if (!settings.store.recents) return;
    await RestAPI.get<{ settings: string; }>({ url: FRECENCY_URL }).then(({ body }) => readFrecency(body.settings, false), () => { });
}

function readFrecency(settings: unknown, partial: boolean): void {
    if (typeof settings !== "string") return;
    try {
        const bytes = fromBase64(settings);
        for (const number of [STICKER_FRECENCY, EMOJI_FRECENCY, REACTION_FRECENCY]) {
            const { found } = take(bytes, number);
            if (!found && partial) continue;
            frequent.set(number, new Set(fields(found ?? []).filter(field => field.number === 1).map(({ payload }) => frecencyKey(payload, number))));
        }
    } catch {
        log.warn("Could not read the frequently used expressions");
    }
}

let lastRemoval = Promise.resolve();

/** One after the other, as each sends back the whole map it read. */
function removeFromRecents(number: number, id: string): Promise<void> {
    return lastRemoval = lastRemoval.then(() => sendRemoval(number, id));
}

async function sendRemoval(number: number, id: string): Promise<void> {
    try {
        const { body } = await RestAPI.get<{ settings: string; }>({ url: FRECENCY_URL });
        const { found } = take(fromBase64(body.settings), number);
        const kept = fields(found ?? []).filter(field => field.number !== 1 || frecencyKey(field.payload, number) !== id).flatMap(({ raw }) => raw);
        await RestAPI.patch({ url: FRECENCY_URL, body: { settings: toBase64(message(number, kept)) } });
        frequent.get(number)?.delete(id);
    } catch (e) {
        log.error("Failed to change the frequently used expressions", e);
        showToast?.("Failed to remove it from your recents.", "critical");
    }
}

function expressionAction(run: (target: FoundExpression) => void, mode: "edit" | "delete" | "clone" | "sticker") {
    return (context: Equicord.ContextMenuContext) => {
        const { emojiId, stickerId } = context;
        const id = stickerId ?? emojiId;
        if (!id || (mode === "sticker" && !stickerId)) return null;
        if (!expressions.has(context)) {
            expressions.set(context, null);
            const kind = stickerId ? "stickers" : "emojis";
            for (const guild of GuildStore.getGuilds()) {
                if (!Array.isArray(guild[kind])) continue;
                const item = guild[kind].find((entry: any) => String(entry?.id) === id);
                if (!item) continue;
                const formatType = Number(item.format_type ?? 1);
                const url = stickerId
                    ? `https://media.discordapp.net/stickers/${id}.${STICKER_EXT_MAP[formatType] ?? "png"}?size=512&lossless=true&animated=true`
                    : `https://cdn.discordapp.com/emojis/${id}.webp?size=128&lossless=true&animated=true`;
                expressions.set(context, { kind, id, name: item.name || id, url, guildId: guild.id, formatType });
                break;
            }
        }
        const target = expressions.get(context);
        if (!target || (mode === "sticker" && target.formatType === 3)) return null;
        if (mode === "clone" && stickerId && target.formatType === LOTTIE) return null;
        if (mode === "clone") return { label: stickerId ? "Clone Sticker" : "Clone Emoji", onClick: () => run(target) };
        if (mode === "edit" || mode === "delete") {
            if (!PermissionStore.can(PermissionsBits.MANAGE_GUILD_EXPRESSIONS, GuildStore.getGuild(target.guildId))) return null;
            return { label: (mode === "edit" ? "Edit " : "Delete ") + (stickerId ? "Sticker" : "Emoji"), onClick: () => run(target) };
        }
        return { onClick: () => run(target) };
    };
}

const cleanups: (() => void)[] = [];

function clearMenus(): void {
    while (cleanups.length) cleanups.pop()?.();
}

function registerMenus(): void {
    clearMenus();

    cleanups.push(
        addContextMenuItem("expression-picker", {
            icon: "icons/ReactionPlus.svg",
            id: "vc-em-clone",
            label: "Clone Emoji",
            render: expressionAction(target => {
                if (target.kind === "emojis") return openExpressionModal(target.url, target.name);
                const sticker = GuildStore.getGuild(target.guildId)?.stickers?.find((entry: any) => entry?.id === target.id);
                openCloneSticker({ ...sticker, id: target.id, name: target.name, format_type: target.formatType });
            }, "clone"),
        }),
    );

    if (settings.store.stickerCopyAndOpen) {
        cleanups.push(
            addContextMenuItem("expression-picker", {
                icon: "icons/Link.svg",
                id: "vc-copy-sticker-link",
                label: "Copy Sticker Link",
                render: expressionAction(target => {
                    if (copyToClipboard?.(target.url)) showToast?.("Link copied!", "success");
                }, "sticker"),
            }),
            addContextMenuItem("expression-picker", {
                icon: "icons/LinkExternalSmall.svg",
                id: "vc-open-sticker-link",
                label: "Open Sticker Link",
                render: expressionAction(target => {
                    openExternal?.(target.url);
                }, "sticker"),
            }),
        );
    }

    if (settings.store.editAndDelete) {
        cleanups.push(
            addContextMenuItem("expression-picker", {
                icon: "icons/Pencil.svg",
                id: "vc-em-edit",
                label: "Edit Expression",
                render: expressionAction(target => openExpressionModal(target.url, target.name, target), "edit"),
            }),
            addContextMenuItem("expression-picker", {
                icon: "icons/Trash.svg",
                id: "vc-em-delete",
                label: "Delete Expression",
                danger: true,
                render: expressionAction(target => {
                    if (!PermissionStore.can(PermissionsBits.MANAGE_GUILD_EXPRESSIONS, GuildStore.getGuild(target.guildId))) return;
                    const kindLabel = target.kind === "emojis" ? "Emoji" : "Sticker";
                    confirmAction({
                        title: `Delete ${target.name}`,
                        body: `Are you sure you want to delete this ${kindLabel.toLowerCase()}?`,
                        confirmText: "Delete",
                        onConfirm() {
                            void RestAPI.del(`/guilds/${target.guildId}/${target.kind}/${target.id}`)
                                .then(() => showToast?.(`${kindLabel} deleted successfully.`, "success"))
                                .catch(() => showToast?.(`Failed to delete ${kindLabel}`, "critical"));
                        },
                    });
                }, "delete"),
            }),
        );
    }

    if (settings.store.recents) {
        cleanups.push(addContextMenuItem("expression-picker", {
            icon: "icons/Clock.svg",
            id: "vc-em-remove-frecent",
            label: "Remove From Recents",
            render({ emojiId, stickerId }) {
                const id = stickerId ?? emojiId;
                const number = (stickerId ? [STICKER_FRECENCY] : [EMOJI_FRECENCY, REACTION_FRECENCY]).find(map => id && frequent.get(map)?.has(id));
                if (!id || !number) return null;
                return {
                    onClick({ shiftKey }) {
                        if (shiftKey) return void removeFromRecents(number, id);
                        confirmAction({
                            title: "Remove From Recents",
                            body: `This will reset all usage history for this ${stickerId ? "sticker" : "emoji"} and cannot be undone. Are you sure?`,
                            confirmText: "Do it",
                            onConfirm: () => void removeFromRecents(number, id),
                        });
                    },
                };
            },
        }));
    }

    cleanups.push(
        addContextMenuItem("message", {
            icon: "icons/ReactionPlus.svg",
            id: "vc-em-clone-message",
            label: "Clone Expression",
            render({ channelId, messageId }) {
                const raw = channelId && messageId ? MessageStore.getMessage(channelId, messageId) : undefined;
                const shown = raw?.message_snapshots?.[0]?.message ?? raw;
                if (!shown) return null;
                const children: Equicord.ContextMenuChildItem[] = [];
                for (const sticker of shown.sticker_items ?? []) {
                    if (sticker.format_type === LOTTIE) continue;
                    children.push({ id: `vc-em-sticker-${sticker.id}`, label: `Sticker ${sticker.name}`, onClick: () => void cloneSticker(sticker) });
                    if (!settings.store.stickerCopyAndOpen) continue;
                    children.push(
                        { id: `vc-em-copy-${sticker.id}`, label: `Copy Link of ${sticker.name}`, onClick: () => { if (copyToClipboard?.(stickerUrl(sticker, 4096))) showToast?.("Link copied!", "success"); } },
                        { id: `vc-em-open-${sticker.id}`, label: `Open ${sticker.name}`, onClick: () => { openExternal?.(stickerUrl(sticker, 4096)); } },
                    );
                }
                for (const [id, name] of messageEmojis(shown)) {
                    children.push({ id: `vc-em-emoji-${id}`, label: `:${name}:`, onClick: () => openExpressionModal(emojiUrl(id), name) });
                }
                return children.length ? { children: children.slice(0, 25) } : null;
            },
        }),
        addContextMenuItem("message", {
            icon: "icons/ImagePlus.svg",
            id: "vc-em-upload-as-emoji",
            label: "Upload as Emoji",
            render(context) {
                if (!context.attachmentId || !context.messageId || !context.channelId) return null;
                return {
                    async onClick() {
                        const rawMsg = await getContextMessage(context);
                        const msg = rawMsg?.message_snapshots?.[0]?.message ?? rawMsg;
                        const attachments: any[] = Array.isArray(msg?.attachments) ? msg.attachments : [];
                        const img = attachments.find(a =>
                            String(a?.id) === context.attachmentId && typeof a?.url === "string" &&
                            (String(a?.content_type ?? "").startsWith("image/") || /\.(?:png|jpe?g|gif|webp)(?:\?|$)/i.test(a.url)),
                        );
                        if (!img?.url) {
                            showToast?.("ExpressionManager: no image attachment found on this message.", "warning");
                            return;
                        }
                        const name = String(img.filename ?? "").replace(/\.[^.]+$/, "").replace(/[^a-zA-Z0-9_]/g, "_").slice(0, 32);
                        openExpressionModal(img.url, name);
                    },
                };
            },
        }),
    );
}

const settings = definePluginSettings({
    editAndDelete: {
        type: OptionType.BOOLEAN,
        description: 'Add "Edit" and "Delete" options to the expression picker context menu',
        default: true,
        onChange: () => registerMenus(),
    },
    stickerCopyAndOpen: {
        type: OptionType.BOOLEAN,
        description: 'Add "Copy Sticker Link" and "Open Sticker Link" options to the sticker context menu',
        default: true,
        onChange: () => registerMenus(),
    },
    recents: {
        type: OptionType.BOOLEAN,
        description: 'Add "Remove from Recents" option to the context menu of frequently used expressions',
        default: true,
        onChange: () => registerMenus(),
    },
    defaultRecents: {
        type: OptionType.COMPONENT,
        description: "Default emojis you use frequently",
        hidden() {
            return !this.store.recents;
        },
        // Phoenix does not say which default emoji its menu was opened on, so these are taken out here.
        render(): Equicord.UiNode {
            const groups = [[EMOJI_FRECENCY, "Emoji Picker"], [REACTION_FRECENCY, "Reactions"]] as const;
            return {
                type: "stack",
                gap: 8,
                children: [
                    { type: "heading", title: "Default Emojis in Your Recents", description: "Click one to remove it. This resets its usage history and cannot be undone. Custom emojis and stickers have a row in their context menu." },
                    ...groups.flatMap(([number, title]): Equicord.UiNode[] => {
                        const names = [...frequent.get(number) ?? []].filter(name => !/^\d{17,20}$/.test(name)).sort();
                        if (!names.length) return [];
                        return [
                            { type: "text", text: title, weight: 600 },
                            {
                                type: "row",
                                gap: 4,
                                wrap: true,
                                children: names.slice(0, MOST_LISTED).map((name): Equicord.UiNode => ({
                                    type: "button", id: `recent-${number}-${name}`, label: `:${name}:`, variant: "secondary", size: "small", action: `remove:${number}:${name}`,
                                })),
                            },
                        ];
                    }),
                ],
            };
        },
        onAction(action) {
            const [, number, name] = /^remove:(\d+):(.+)$/.exec(action) ?? [];
            if (name) void removeFromRecents(Number(number), name).then(() => equicord.refreshSettingsTab());
        },
    },
});

definePlugin({
    name: "ExpressionManager",
    description: "Clone Emotes & Stickers. Adds context menu options to quickly clone, edit, or delete them. Also adds Copy & Save options for stickers",
    tags: ["Emotes", "Servers"],
    authors: [Devs.Ven, Devs.Nuckyz, Devs.scattagain, Devs.sadan],
    isVencord: true,
    settings,

    start() {
        registerMenus();
        if (UserStore.getCurrentUser()) void loadFrecency();
    },

    stop() {
        clearMenus();
        frequent.clear();
    },

    gateway: {
        READY() {
            void loadFrecency();
        },
        USER_SETTINGS_PROTO_UPDATE({ settings: { type, proto } = {} as any, partial }) {
            if (type === 2) readFrecency(proto, partial === true);
        },
    },
});
