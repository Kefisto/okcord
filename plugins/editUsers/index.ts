import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { openModal } from "@utils/modal";
import { openExternal, setUserAvatar, setUserBanner, setUserNameColors, showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { COSMETICS, Cosmetic, CosmeticOverride, decorationUrl, fetchProfileCosmetics, fetchShopItem, getShopSku, isSnowflake } from "./cosmetics";
import { exportImages, getImages, ImageChanges, importImages, loadImages, pickImage, saveImages, usersWithImages } from "./images";

const enum OverrideFlags {
    None = 0,
    PreferServerNicks = 1 << 0,
    DisableNicks = 1 << 1,
    KeepServerAvatar = 1 << 2,
    DisableServerAvatars = 1 << 3,
    KeepServerBanner = 1 << 4,
    DisableServerBanners = 1 << 5,
    OverrideRoleColor = 1 << 6,
    UseDefaultAvatar = 1 << 7,
}

type UserTag = "" | "BOT" | "OFFICIAL" | "SERVER" | "ORIGINAL_POSTER" | "NONE";

interface UserOverride {
    username: string;
    usernameColor: string;
    avatarUrl: string;
    bannerUrl: string;
    bannerColor: string;
    pronouns: string;
    decoration: string | CosmeticOverride;
    profileEffect: string | CosmeticOverride;
    nameplate: string | CosmeticOverride;
    profileFrame: string | CosmeticOverride;
    tag: UserTag;
    flags: OverrideFlags;
}

const TABS = [
    { id: "name", label: "Display Name" },
    { id: "avatar", label: "Avatar" },
    { id: "banner", label: "Banner" },
    { id: "profile", label: "Profile" },
] as const;

type Tab = typeof TABS[number]["id"];

const GUILD_OPTIONS = {
    name: [OverrideFlags.DisableNicks, OverrideFlags.PreferServerNicks, "nicknames"],
    avatar: [OverrideFlags.DisableServerAvatars, OverrideFlags.KeepServerAvatar, "avatars"],
    banner: [OverrideFlags.DisableServerBanners, OverrideFlags.KeepServerBanner, "banners"],
} as const;

const TAG_OPTIONS: readonly { label: string; value: UserTag; }[] = [
    { label: "Default", value: "" },
    { label: "App", value: "BOT" },
    { label: "Official", value: "OFFICIAL" },
    { label: "Server", value: "SERVER" },
    { label: "Original Poster", value: "ORIGINAL_POSTER" },
    { label: "Hide tag", value: "NONE" },
];

/** Tags Phoenix has no field of a user for, drawn by us. */
const DRAWN_TAGS: Partial<Record<UserTag, string>> = { SERVER: "SERVER", ORIGINAL_POSTER: "OP" };

const emptyOverride: UserOverride = Object.freeze({
    username: "",
    usernameColor: "",
    avatarUrl: "",
    bannerUrl: "",
    bannerColor: "",
    pronouns: "",
    decoration: "",
    profileEffect: "",
    nameplate: "",
    profileFrame: "",
    tag: "",
    flags: OverrideFlags.None,
});

function hasFlag(flags: OverrideFlags | undefined, flag: OverrideFlags): boolean {
    return Boolean((flags ?? 0) & flag);
}

// Stands in for the hash of a user without a banner, as Phoenix only asks for a banner when there is one. The prefix
// makes it ask for an animated one too.
const BANNER_HASH = "a_0000000000000000000000000000e901";

const overrideOf = (userId: unknown): Partial<UserOverride> | undefined =>
    typeof userId === "string" ? settings.plain.users?.[userId] ?? (hasImages(userId) ? emptyOverride : undefined) : undefined;

function hasImages(userId: string): boolean {
    const { avatar, banner } = getImages(userId);
    return !!(avatar || banner);
}

/** What the server's own avatar and banner give way to. */
function hidesServerPicture(userId: string, ov: Partial<UserOverride>, kind: "avatar" | "banner"): boolean {
    const [hide, keep, url] = kind === "avatar"
        ? [OverrideFlags.DisableServerAvatars, OverrideFlags.KeepServerAvatar, getImages(userId).avatar || ov.avatarUrl]
        : [OverrideFlags.DisableServerBanners, OverrideFlags.KeepServerBanner, getImages(userId).banner || ov.bannerUrl];
    if (hasFlag(ov.flags, hide) || kind === "avatar" && hasFlag(ov.flags, OverrideFlags.UseDefaultAvatar)) return true;
    return !!url && !hasFlag(ov.flags, keep);
}

function cosmetic(value: string | CosmeticOverride | undefined): CosmeticOverride | undefined {
    return typeof value === "string" ? value ? { skuId: "", asset: value } : undefined : value;
}

/** Sets a field when it differs, and says whether it did. */
function set(target: Record<string, any>, key: string, value: unknown): boolean {
    if (JSON.stringify(target[key]) === JSON.stringify(value)) return false;
    target[key] = value;
    return true;
}

function applyToUserObject(user: Record<string, any> | undefined): boolean {
    const ov = overrideOf(user?.id);
    // Presences name a user by id alone.
    if (!ov || !user || typeof user.username !== "string") return false;
    let changed = false;
    if (ov.username) changed = set(user, "global_name", ov.username);
    if (ov.pronouns) changed = set(user, "pronouns", ov.pronouns) || changed;
    const bannerColor = ov.bannerColor ? parseInt(ov.bannerColor, 16) : NaN;
    if (!Number.isNaN(bannerColor)) changed = set(user, "accent_color", bannerColor) || changed;
    if ((ov.bannerUrl || getImages(user.id).banner) && setUserBanner && !user.banner) changed = set(user, "banner", BANNER_HASH) || changed;
    const decoration = cosmetic(ov.decoration);
    if (decoration?.asset) {
        changed = set(user, "avatar_decoration_data", { asset: decoration.asset, sku_id: decoration.skuId, expires_at: null }) || changed;
    }
    const nameplate = cosmetic(ov.nameplate);
    if (nameplate?.asset) {
        changed = set(user, "collectibles", { ...user.collectibles, nameplate: nameplateData(nameplate) }) || changed;
    }
    if (hasFlag(ov.flags, OverrideFlags.UseDefaultAvatar)) changed = set(user, "avatar", null) || changed;
    if (ov.tag === "NONE" || ov.tag && DRAWN_TAGS[ov.tag]) {
        if (user.bot) changed = set(user, "bot", false);
        if (user.system) changed = set(user, "system", false);
    } else if (ov.tag === "BOT") {
        changed = set(user, "bot", true) || changed;
    } else if (ov.tag === "OFFICIAL") {
        changed = set(user, "bot", true) || changed;
        changed = set(user, "system", true) || changed;
    }
    return changed;
}

const nameplateData = ({ skuId, asset, label, palette }: CosmeticOverride) =>
    ({ sku_id: skuId, asset, label: label ?? "", palette: palette ?? "none", expires_at: null });

function applyToMember(userId: string | undefined, member: Record<string, any> | undefined): boolean {
    const ov = overrideOf(userId);
    if (!ov || !userId || !member || typeof member !== "object") return false;
    let changed = false;
    if (hasFlag(ov.flags, OverrideFlags.DisableNicks)) {
        // The global name follows, which the override has replaced already.
        if (member.nick) changed = set(member, "nick", null);
    } else if (ov.username && member.nick && !hasFlag(ov.flags, OverrideFlags.PreferServerNicks)) {
        changed = set(member, "nick", ov.username);
    }
    for (const kind of ["avatar", "banner"] as const) {
        if (member[kind] && hidesServerPicture(userId, ov, kind)) changed = set(member, kind, null) || changed;
    }
    if (cosmetic(ov.decoration)?.asset && member.avatar_decoration_data) {
        changed = set(member, "avatar_decoration_data", null) || changed;
    }
    if (cosmetic(ov.nameplate)?.asset && member.collectibles?.nameplate) {
        changed = set(member, "collectibles", { ...member.collectibles, nameplate: null }) || changed;
    }
    return changed;
}

/** `profile` is the user's or the server's part of a profile reply. */
function applyToProfile(userId: string, ov: Partial<UserOverride>, profile: Record<string, any> | null | undefined, isServer: boolean) {
    if (!profile) return;
    if (ov.pronouns) profile.pronouns = ov.pronouns;
    if (ov.bannerColor) profile.accent_color = parseInt(ov.bannerColor, 16);
    if (isServer) {
        if (hidesServerPicture(userId, ov, "banner")) profile.banner = null;
    } else if ((ov.bannerUrl || getImages(userId).banner) && setUserBanner) profile.banner ??= BANNER_HASH;
    for (const { key, type } of COSMETICS) {
        const item = cosmetic(ov[key]);
        if (!item?.skuId) continue;
        profile.collectibles = [
            ...(profile.collectibles ?? []).filter((other: { type?: number; }) => other.type !== type),
            { type, sku_id: item.skuId, asset: item.asset, label: item.label, palette: item.palette, expires_at: null },
        ];
        if (key === "profileEffect") profile.profile_effect = { id: item.effectId ?? item.skuId, sku_id: item.skuId, expires_at: null };
    }
}

const IMAGE_URL = /^https:\/\/[^\s\p{Cc}]{1,2040}$/u;

/** Tells Phoenix's picture and name hooks about every override, or takes all of them back. */
const applied = new Set<string>();

function applyNative(running: boolean) {
    const users = running ? settings.plain.users ?? {} : {};
    const colors: Record<string, { color: string; overRole: boolean; }> = {};
    for (const id of new Set([...applied, ...Object.keys(users), ...running ? usersWithImages() : []])) {
        const ov = running ? overrideOf(id) : undefined;
        const images = ov ? getImages(id) : {};
        const web = (url: string | undefined) => url && IMAGE_URL.test(url) ? url : null;
        setUserAvatar?.(id, hasFlag(ov?.flags, OverrideFlags.UseDefaultAvatar) ? null : images.avatar ?? web(ov?.avatarUrl));
        setUserBanner?.(id, images.banner ?? web(ov?.bannerUrl));
        if (ov?.usernameColor) colors[id] = { color: `#${ov.usernameColor}`, overRole: hasFlag(ov.flags, OverrideFlags.OverrideRoleColor) };
        if (ov) applied.add(id);
        else applied.delete(id);
    }
    setUserNameColors?.(colors);
}

function applyToMemberList(members: unknown): boolean {
    if (!Array.isArray(members)) return false;
    let changed = false;
    for (const m of members) {
        if (!m || typeof m !== "object") continue;
        if (applyToUserObject(m.user)) changed = true;
        if (applyToMember(m.user?.id ?? m.user_id, m)) changed = true;
    }
    return changed;
}

function applyToMemberListUpdate(data: Record<string, any>): boolean {
    let changed = false;
    for (const op of Array.isArray(data?.ops) ? data.ops : []) {
        const items = Array.isArray(op?.items) ? op.items : [op?.item];
        if (applyToMemberList(items.flatMap((item: any) => item?.member ? [item.member] : []))) changed = true;
    }
    return changed;
}

function applyToMessage(data: Record<string, any>): boolean {
    if (!data || typeof data !== "object") return false;
    let changed = applyToUserObject(data.author);
    if (applyToMember(data.author?.id, data.member)) changed = true;
    if (data.referenced_message && typeof data.referenced_message === "object") {
        if (applyToUserObject(data.referenced_message.author)) changed = true;
        if (applyToMember(data.referenced_message.author?.id, data.referenced_message.member)) changed = true;
    }
    if (Array.isArray(data.mentions)) {
        for (const mention of data.mentions) {
            if (applyToUserObject(mention)) changed = true;
            if (applyToMember(mention?.id, mention?.member)) changed = true;
        }
    }
    return changed;
}

/** Has Phoenix take over the member of the open server again, which draws the new name and tags at once. */
async function refreshMember(userId: string): Promise<void> {
    const guildId = ChannelStore.getChannel(SelectedChannelStore.getChannelId() ?? "")?.guild_id;
    if (!guildId) return;
    try {
        const { body } = await RestAPI.get<Record<string, any>>({ url: `/guilds/${guildId}/members/${userId}` });
        if (!body?.user || !Array.isArray(body.roles)) return;
        applyToUserObject(body.user);
        applyToMember(userId, body);
        equicord.gateway.dispatch("GUILD_MEMBER_UPDATE", { ...body, guild_id: guildId });
    } catch (e) {
        log.warn("Could not refresh the edited user", e);
    }
}

const settings = definePluginSettings({}).withPrivateSettings<{
    users?: Record<string, Partial<UserOverride>>;
}>();

function openUserEditModal(userId: string): void {
    const user = UserStore.getUser(userId);
    const original: UserOverride = { ...emptyOverride, ...settings.plain.users?.[userId] };
    let override: UserOverride = { ...original };
    let tab: Tab = "name";
    let error: { tab?: Tab; message: string; } | undefined;
    let shopLink = "";
    let copyFrom = "";
    let busy = false;
    let loads = 0;
    const images: ImageChanges = {};
    const imageOf = (kind: "avatar" | "banner") => images[kind] === undefined ? getImages(userId)[kind] : images[kind] ?? undefined;

    const toggleFlag = (flag: OverrideFlags, value: string) => {
        const enabled = value === "true" || (value !== "false" && !hasFlag(override.flags, flag));
        override.flags = enabled ? override.flags | flag : override.flags & ~flag;
    };

    const cosmeticsBody = (): Equicord.UiNode[] => [
        { type: "heading", title: "Cosmetic Overrides" },
        ...COSMETICS.map(({ key, label }): Equicord.UiNode => {
            const item = cosmetic(override[key]);
            const src = key === "decoration" && item?.asset ? decorationUrl(item.asset) : undefined;
            return {
                type: "row",
                gap: 12,
                justify: "between",
                children: [
                    {
                        type: "row",
                        gap: 12,
                        children: [
                            ...(src ? [{ type: "image" as const, src, size: 40 }] : []),
                            {
                                type: "stack",
                                gap: 2,
                                children: [
                                    { type: "text", text: label, weight: 500 },
                                    { type: "text", text: item ? item.name || (item.skuId ? `SKU ${item.skuId}` : item.asset ?? "") : "Discord default", size: 12, color: "muted" },
                                ],
                            },
                        ],
                    },
                    ...(item ? [{ type: "button" as const, id: `reset-${key}`, label: "Reset", variant: "secondary" as const, size: "small" as const, disabled: busy, action: `reset:${key}` }] : []),
                ],
            };
        }),
        { type: "heading", title: "Add From the Shop", description: "Use Share on a shop item to copy its link, or enter its SKU ID." },
        {
            type: "row",
            gap: 8,
            children: [
                { type: "input", id: `shopLink-${loads}`, value: shopLink, placeholder: "Shop link or SKU ID", action: "shopLink" },
                { type: "button", id: "applyShop", label: "Apply Item", variant: "secondary", disabled: busy, action: "applyShop" },
                ...(openExternal ? [{ type: "button" as const, id: "openShop", label: "Save and Open Shop", variant: "secondary" as const, disabled: busy, action: "openShop" }] : []),
            ],
        },
        { type: "heading", title: "Copy From a User", description: "Copy someone's cosmetics. Will prefer decorations from the currently selected server's profile if available." },
        {
            type: "row",
            gap: 8,
            children: [
                { type: "input", id: `copyFrom-${loads}`, value: copyFrom, placeholder: "User ID", action: "copyFrom" },
                { type: "button", id: "copyCosmetics", label: "Copy Cosmetics", variant: "secondary", disabled: busy, action: "copyCosmetics" },
            ],
        },
    ];

    async function loadCosmetics(load: () => Promise<Partial<Record<Cosmetic, CosmeticOverride>>>, failure: string) {
        busy = true;
        error = undefined;
        modal.update({ body: buildBody() });
        try {
            Object.assign(override, await load());
            shopLink = copyFrom = "";
            loads++;
        } catch (e) {
            error = { tab: "profile", message: e instanceof Error && e.name === "CosmeticError" ? e.message : failure };
        }
        busy = false;
        modal.update({ body: buildBody() });
    }

    async function chooseImage(kind: "avatar" | "banner") {
        busy = true;
        error = undefined;
        modal.update({ body: buildBody() });
        try {
            const image = await pickImage(kind);
            if (image) {
                images[kind] = image;
                override[kind === "avatar" ? "avatarUrl" : "bannerUrl"] = "";
            }
        } catch (e) {
            error = { tab: kind, message: e instanceof Error && e.name === "ImageError" ? e.message : "The selected file could not be read." };
        }
        busy = false;
        modal.update({ body: buildBody() });
    }

    /** False when an address has to be corrected first. */
    function save(): boolean {
        const next = { ...override };
        for (const key of ["username", "pronouns", "avatarUrl", "bannerUrl"] as const) next[key] = next[key].trim();
        const badKind = (["avatar", "banner"] as const).find(kind => {
            const key = kind === "avatar" ? "avatarUrl" : "bannerUrl";
            return next[key] && next[key] !== original[key] && !/^https:\/\//i.test(next[key]);
        });
        if (badKind) {
            error = { tab: badKind, message: "Image URLs must start with https://." };
            tab = badKind;
            return false;
        }
        settings.store.users ??= {};
        // Read back, only what comes out of the store is saved when it changes.
        const users = settings.store.users;
        if (Object.values(next).some(Boolean)) users[userId] = next;
        else delete users[userId];
        const saved = Object.keys(images).length ? saveImages(userId, images) : Promise.resolve();
        saved.catch(e => {
            log.error("Could not save user images", e);
            showToast?.("The images could not be saved.", "critical");
        }).finally(() => {
            applyNative(true);
            void refreshMember(userId);
        });
        applyNative(true);
        modal.close();
        showToast?.("User edits saved. Other servers and profiles follow the next time Discord loads them.", "success");
        return true;
    }

    const buildBody = (): Equicord.UiNode => {
        const children: Equicord.UiNode[] = [{ type: "tabs", items: TABS, active: tab, action: "tab" }];
        if (error && (!error.tab || error.tab === tab)) children.push({ type: "notice", color: "danger", text: error.message });
        if (tab === "name") {
            children.push(
                { type: "heading", title: "Display Name" },
                { type: "input", id: "username", value: override.username, placeholder: user?.global_name || user?.username || "", action: "username" },
                ...(setUserNameColors ? [
                    { type: "heading" as const, title: "Username Colour" },
                    { type: "color" as const, id: "usernameColor", value: override.usernameColor ? `#${override.usernameColor}` : "", placeholder: "Default", action: "usernameColor" },
                    { type: "switch" as const, id: "overrideRoleColor", label: "Override server role colours", description: "Use the custom username colour even when the user has a coloured role.", value: hasFlag(override.flags, OverrideFlags.OverrideRoleColor), disabled: !override.usernameColor, action: "overrideRoleColor" },
                ] : []),
            );
        } else if (tab === "avatar" || tab === "banner") {
            const useDefault = tab === "avatar" && hasFlag(override.flags, OverrideFlags.UseDefaultAvatar);
            const urlKey = tab === "avatar" ? "avatarUrl" : "bannerUrl";
            children.push({ type: "heading", title: tab === "avatar" ? "Avatar Image" : "Banner Image" });
            if (useDefault) {
                children.push({ type: "text", text: "Using Discord's default avatar.", color: "muted" });
            } else if (tab === "avatar" ? setUserAvatar : setUserBanner) {
                const local = imageOf(tab);
                const src = local ?? override[urlKey].trim();
                children.push(
                    ...(local || /^https:\/\/./i.test(src)
                        ? [tab === "avatar" ? { type: "image" as const, src, size: 80, radius: 40 } : { type: "image" as const, src, height: 120 }]
                        : []),
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "button", id: "chooseImage", label: "Choose Image", variant: "secondary", disabled: busy, action: "chooseImage" },
                            { type: "button", id: "resetImage", label: "Reset Image", variant: "secondary", disabled: busy || !local && !override[urlKey], action: "resetImage" },
                        ],
                    },
                    ...(local ? [] : [{ type: "input" as const, id: urlKey, value: override[urlKey], placeholder: `Optional ${tab} URL`, action: urlKey }]),
                );
            }
            if (tab === "avatar") {
                children.push({ type: "switch", id: "useDefaultAvatar", label: "Use Discord’s default avatar", description: "Show the default Discord avatar for this user in every server and DM.", value: useDefault, action: "useDefaultAvatar" });
            } else {
                children.push(
                    { type: "heading", title: "Banner Colour" },
                    { type: "color", id: "bannerColor", value: override.bannerColor ? `#${override.bannerColor}` : "", placeholder: "Default", action: "bannerColor" },
                );
            }
        } else {
            children.push(
                { type: "heading", title: "Pronouns" },
                { type: "input", id: "pronouns", value: override.pronouns, placeholder: "Enter pronouns", action: "pronouns" },
                { type: "divider" },
                ...cosmeticsBody(),
                { type: "divider" },
                { type: "heading", title: "Message Tag" },
                { type: "select", id: "tag", value: override.tag, options: TAG_OPTIONS, action: "tag" },
            );
        }
        if (tab !== "profile") {
            const [hideFlag, preferFlag, noun] = GUILD_OPTIONS[tab];
            const disabled = tab === "avatar" && hasFlag(override.flags, OverrideFlags.UseDefaultAvatar);
            children.push(
                { type: "divider" },
                { type: "switch", id: "hideServer", label: `Hide server ${noun}`, value: hasFlag(override.flags, hideFlag), disabled, action: "hideServer" },
                { type: "switch", id: "preferServer", label: `Prefer server ${noun} over the override`, value: hasFlag(override.flags, preferFlag), disabled: disabled || hasFlag(override.flags, hideFlag), action: "preferServer" },
            );
        }
        return { type: "stack", gap: 12, children };
    };

    const modal = openModal({
        title: `Edit User ${user?.username ?? userId}`,
        size: "lg",
        body: buildBody(),
        footer: [
            { id: "reset", label: "Reset All", variant: "critical-primary", action: "reset" },
            { id: "save", label: "Save", variant: "primary", action: "save" },
        ],
        onAction(action, value) {
            const text = value ?? "";
            // The tab bar sends its action with the id of the tab behind it.
            if (action === "tab" || action.startsWith("tab:")) {
                tab = (action.slice(4) || text) as Tab;
            } else if (action === "shopLink") {
                shopLink = text;
                return;
            } else if (action === "copyFrom") {
                copyFrom = text;
                return;
            } else if (busy) {
                return;
            } else if (action === "applyShop") {
                const sku = getShopSku(shopLink.trim());
                if (sku) return void loadCosmetics(() => fetchShopItem(sku), "Could not load that shop item.");
                error = { tab: "profile", message: "Paste a Discord Shop share link or enter a SKU ID." };
            } else if (action === "copyCosmetics") {
                const id = copyFrom.trim();
                const guildId = ChannelStore.getChannel(SelectedChannelStore.getChannelId() ?? "")?.guild_id;
                if (isSnowflake(id)) return void loadCosmetics(() => fetchProfileCosmetics(id, guildId), "Could not load that user's profile.");
                error = { tab: "profile", message: "Enter a Discord user ID." };
            } else if (action.startsWith("reset:")) {
                override[action.slice(6) as Cosmetic] = "";
            } else if (action === "save") {
                if (save()) return;
            } else if (action === "openShop") {
                if (save()) return openExternal?.("discord://-/shop");
            } else if (action === "chooseImage" && (tab === "avatar" || tab === "banner")) {
                return void chooseImage(tab);
            } else if (action === "reset") {
                override = { ...emptyOverride };
                images.avatar = images.banner = null;
                error = undefined;
            } else if (action === "username" || action === "pronouns" || action === "avatarUrl" || action === "bannerUrl") {
                override[action] = text;
            } else if (action === "usernameColor" || action === "bannerColor") {
                const hex = text.trim().replace(/^#/, "").toLowerCase();
                if (!hex || /^[0-9a-f]{6}$/.test(hex)) override[action] = hex;
            } else if (action === "tag") {
                override.tag = text as UserTag;
            } else if (action === "resetImage") {
                const kind = tab === "avatar" ? "avatar" : "banner";
                images[kind] = null;
                override[`${kind}Url`] = "";
                error = undefined;
            } else if (action === "overrideRoleColor") {
                toggleFlag(OverrideFlags.OverrideRoleColor, text);
            } else if (action === "useDefaultAvatar") {
                toggleFlag(OverrideFlags.UseDefaultAvatar, text);
                error = undefined;
            } else if ((action === "hideServer" || action === "preferServer") && tab !== "profile") {
                toggleFlag(GUILD_OPTIONS[tab][action === "hideServer" ? 0 : 1], text);
            }
            modal.update({ body: buildBody() });
        },
    });
}

const addEditUser: NavContextMenuPatchCallback = (children, { userId }) => {
    if (!userId) return;
    children.push({
        id: "vc-edit-user",
        label: "Edit User",
        onClick: () => openUserEditModal(userId),
    });
};

let backupError = "";

async function backUp(run: () => Promise<string | false>): Promise<void> {
    backupError = "";
    try {
        const done = await run();
        if (done) showToast?.(done, "success");
    } catch (e) {
        log.error("The image backup failed", e);
        backupError = e instanceof Error && e.name === "ImageError" ? e.message : "The backup could not be read or written.";
    }
    equicord.refreshSettingsTab();
}

definePlugin({
    name: "EditUsers",
    description: "Customize how users appear in your Discord client.",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    async start() {
        applyNative(true);
        await loadImages();
        if (usersWithImages().length) applyNative(true);
    },
    stop: () => applyNative(false),

    rewriteHistory: true,

    onProfileResponse(profile) {
        const ov = overrideOf(profile.user?.id);
        if (!ov) return;
        applyToUserObject(profile.user);
        applyToMember(profile.user.id, profile.guild_member);
        applyToProfile(profile.user.id, ov, profile.user_profile, false);
        applyToProfile(profile.user.id, ov, profile.guild_member_profile, true);
        return profile;
    },

    renderMessageDecoration({ message }) {
        const tag = overrideOf(message.author?.id)?.tag;
        const text = tag && DRAWN_TAGS[tag];
        return text ? { type: "badge", text, color: "#ffffff", bg: "#5865f2" } : null;
    },

    settingsAboutComponent: () => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "heading", title: "Image Backup", description: "Images chosen from this computer are not part of a settings backup. Save them to a file, or read one, Vencord's included." },
            ...(backupError ? [{ type: "notice" as const, color: "danger" as const, text: backupError }] : []),
            {
                type: "row",
                gap: 8,
                children: [
                    { type: "button", id: "export-images", label: "Export Images", variant: "secondary", size: "small", disabled: !usersWithImages().length, action: "export" },
                    { type: "button", id: "import-images", label: "Import Images", variant: "secondary", size: "small", action: "import" },
                ],
            },
        ],
    }),

    onAboutAction(action) {
        if (action === "export") void backUp(async () => await exportImages() && "Images exported.");
        if (action === "import") {
            void backUp(async () => {
                const count = await importImages();
                applyNative(true);
                return count !== null && `Imported images of ${count} ${count === 1 ? "user" : "users"}.`;
            });
        }
    },

    contextMenus: {
        "user-context": addEditUser,
        "user-profile-overflow-menu": addEditUser,
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            let changed = applyToUserObject(data.user);
            if (Array.isArray(data.users)) {
                for (const u of data.users) {
                    if (applyToUserObject(u)) changed = true;
                }
            }
            if (Array.isArray(data.guilds)) {
                for (const g of data.guilds) {
                    if (applyToMemberList(g?.members)) changed = true;
                }
            }
            if (Array.isArray(data.merged_members)) {
                for (const members of data.merged_members) {
                    if (applyToMemberList(members)) changed = true;
                }
            }
            if (Array.isArray(data.private_channels)) {
                for (const ch of data.private_channels) {
                    if (Array.isArray(ch?.recipients)) {
                        for (const u of ch.recipients) {
                            if (applyToUserObject(u)) changed = true;
                        }
                    }
                }
            }
            if (changed) return data;
        },
        READY_SUPPLEMENTAL(data: Record<string, any>) {
            let changed = false;
            for (const members of Array.isArray(data?.merged_members) ? data.merged_members : []) {
                if (applyToMemberList(members)) changed = true;
            }
            if (changed) return data;
        },
        GUILD_MEMBER_LIST_UPDATE(data: Record<string, any>) {
            if (applyToMemberListUpdate(data)) return data;
        },
        GUILD_CREATE(data: Record<string, any>) {
            if (applyToMemberList(data?.members)) return data;
        },
        GUILD_MEMBERS_CHUNK(data: Record<string, any>) {
            if (applyToMemberList(data?.members)) return data;
        },
        MESSAGE_CREATE(data: Record<string, any>) {
            if (applyToMessage(data)) return data;
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (applyToMessage(data)) return data;
        },
        GUILD_MEMBER_UPDATE(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            let changed = applyToUserObject(data.user);
            if (applyToMember(data.user?.id, data)) changed = true;
            if (changed) return data;
        },
        GUILD_MEMBER_ADD(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            let changed = applyToUserObject(data.user);
            if (applyToMember(data.user?.id, data)) changed = true;
            if (changed) return data;
        },
        TYPING_START(data: Record<string, any>) {
            if (!data?.member) return;
            let changed = applyToUserObject(data.member.user);
            if (applyToMember(data.user_id ?? data.member.user?.id, data.member)) changed = true;
            if (changed) return data;
        },
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            if (!data?.member) return;
            let changed = applyToUserObject(data.member.user);
            if (applyToMember(data.user_id ?? data.member.user?.id, data.member)) changed = true;
            if (changed) return data;
        },
        MESSAGE_REACTION_ADD(data: Record<string, any>) {
            if (!data?.member) return;
            let changed = applyToUserObject(data.member.user);
            if (applyToMember(data.user_id ?? data.member.user?.id, data.member)) changed = true;
            if (changed) return data;
        },
        USER_UPDATE(data: Record<string, any>) {
            if (applyToUserObject(data)) return data;
        },
    },
});
