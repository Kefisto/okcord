import * as DataStore from "@api/DataStore";
import { pickFiles } from "@api/Files";
import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openInviteModal } from "@utils/discord";
import { log } from "@utils/Logger";
import { confirmAction, openModal } from "@utils/modal";
import { openExternal, setAvatarDecoration, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_BASE_URL = "https://decor.fieryflames.dev";
const DEFAULT_CDN_URL = "https://ugc.decor.fieryflames.dev";
const DEFAULT_CLIENT_ID = "1096966363416899624";
const INVITE_KEY = "dXp2SdxDcP";
const AUTH_KEY = "decor-auth";
const USERS_KEY = "decor-users";
const SKU_ID = "100101099111114"; // decor in ascii numbers
const GUIDELINES = "https://github.com/decor-discord/.github/blob/main/GUIDELINES.md";
const MOST_USERS = 5000;
const MOST_IDS = 50;
const DECORATION_FETCH_COOLDOWN = 1000 * 60 * 60 * 4; // 4 hours

interface Decoration {
    hash: string;
    animated?: boolean;
    alt?: string | null;
    authorId?: string | null;
    reviewed?: boolean | null;
    presetId?: string | null;
}

interface DecorPreset {
    id: string;
    name: string;
    description: string | null;
    decorations: Decoration[];
    authorIds?: string[];
}

let userDecorations: Record<string, string> = {};
const fetchedAt = new Map<string, number>();
const fetchQueue = new Set<string>();
let fetchTimer: number | undefined;
let cdnUrl = DEFAULT_CDN_URL;
let clientId = DEFAULT_CLIENT_ID;
let presets: DecorPreset[] = [];
let ownDecorations: Decoration[] = [];
let selectedDecoration: Decoration | null = null;
let authTokens: Record<string, string> = {};
let active = false;

function baseUrl(): string {
    return (settings.store.baseUrl || DEFAULT_BASE_URL).replace(/\/+$/, "");
}

function decorationToAsset(dec: Pick<Decoration, "hash" | "animated">): string {
    if (dec.hash.startsWith("a_")) return dec.hash;
    return `${dec.animated ? "a_" : ""}${dec.hash}`;
}

const decorateUrl = (asset: string) => `${cdnUrl}/${encodeURIComponent(asset)}.png`;

/** Remembers what a user wears and points Phoenix's picture for that asset at Decor. */
function wear(userId: string, asset: string | null): void {
    const before = userDecorations[userId];
    if (asset) {
        userDecorations[userId] = asset;
        setAvatarDecoration?.(asset, decorateUrl(asset));
    } else {
        delete userDecorations[userId];
    }
    if (before && before !== asset && !Object.values(userDecorations).includes(before)) setAvatarDecoration?.(before, null);
}

/** Gives a user object of a payload its Decor decoration, which goes before a Discord one. */
/** `ask` is off for members Discord only loads: Decor is not told about people nobody looks at. */
function decorate(user: Record<string, any> | null | undefined, ask = true): boolean {
    const id = user?.id;
    if (!user || typeof id !== "string") return false;
    queueUserFetch(id);
    const asset = setAvatarDecoration && userDecorations[id];
    if (!asset || user.avatar_decoration_data?.asset === asset) return false;
    user.avatar_decoration_data = { asset, sku_id: SKU_ID };
    return true;
}

function decorateMessage(message: Record<string, any>): boolean {
    let changed = !message.webhook_id && decorate(message.author);
    if (message.referenced_message && decorate(message.referenced_message.author)) changed = true;
    return changed;
}

function refreshMessages(users: Set<string>): void {
    const channelId = SelectedChannelStore.getChannelId();
    if (!channelId || !users.size) return;
    for (const message of MessageStore.getMessages(channelId, 50)) {
        const { author } = message;
        if (!users.has(author?.id)) continue;
        const asset = userDecorations[author.id];
        updateMessage(channelId, message.id, {
            author: { ...author, avatar_decoration_data: asset ? { asset, sku_id: SKU_ID } : null },
        });
    }
}

let saveTimer: number | undefined;
function saveUsers(): void {
    saveTimer ??= setTimeout(() => {
        saveTimer = undefined;
        const kept = [...fetchedAt].slice(-MOST_USERS).map(([id, at]) => [id, { at, asset: userDecorations[id] ?? null }]);
        void DataStore.set(USERS_KEY, Object.fromEntries(kept));
    }, 5000);
}

function getToken(): string {
    const meId = UserStore.getCurrentUser()?.id || "";
    return meId ? (authTokens[meId] || "") : "";
}

function findDecorationByHash(hash: string): { decoration: Decoration; preset?: DecorPreset } | null {
    const own = ownDecorations.find(d => d.hash === hash || decorationToAsset(d) === hash);
    if (own) return { decoration: own };
    for (const preset of presets) {
        const dec = (preset.decorations ?? []).find(d => d.hash === hash || decorationToAsset(d) === hash);
        if (dec) return { decoration: dec, preset };
    }
    return null;
}

async function fetchAuthApi(path: string, init?: Equicord.FetchInit): Promise<Equicord.FetchResponse> {
    const token = getToken();
    if (!token) throw new Error("Not authorized with Decor");
    const res = await fetch(`${baseUrl()}/api${path}`, {
        ...init,
        headers: {
            ...(init?.headers ?? {}),
            Authorization: `Bearer ${token}`,
        },
    });
    if (!res.ok) {
        const text = await res.text().catch(() => "");
        throw new Error(text || `HTTP ${res.status}`);
    }
    return res;
}

async function loadConfig(): Promise<void> {
    try {
        const response = await fetch(`${baseUrl()}/api/config`);
        if (!response.ok || !active) return;
        const config = await response.json<{ CDN_URL?: string; CLIENT_ID?: string }>();
        if (config.CDN_URL && /^https:\/\//i.test(config.CDN_URL)) {
            cdnUrl = config.CDN_URL.replace(/\/+$/, "");
        }
        if (config.CLIENT_ID && /^\d{16,21}$/.test(config.CLIENT_ID)) {
            clientId = config.CLIENT_ID;
        }
    } catch {
        log.error("failed to fetch decor config");
    }
}

async function fetchDecorUsers(ids: string[]): Promise<void> {
    if (!ids.length) return;
    try {
        const res = await fetch(`${baseUrl()}/api/users?ids=${encodeURIComponent(JSON.stringify(ids))}`);
        if (!res.ok || !active) return;
        const map = await res.json<Record<string, string | null>>();
        if (map && typeof map === "object") {
            const now = Date.now();
            const changed = new Set<string>();
            for (const uid of ids) {
                fetchedAt.delete(uid);
                fetchedAt.set(uid, now);
                const asset = typeof map[uid] === "string" && map[uid] || null;
                if ((userDecorations[uid] ?? null) !== asset) changed.add(uid);
                wear(uid, asset);
            }
            refreshMessages(changed);
            saveUsers();
        }
    } catch (e) {
        log.error("Failed to fetch Decor users", e);
        const retry = Date.now() - DECORATION_FETCH_COOLDOWN + 60_000;
        for (const uid of ids) fetchedAt.set(uid, retry);
    }
}

async function fetchOwnDecorations(): Promise<void> {
    if (!getToken() || !active) return;
    try {
        const [listRes, curRes] = await Promise.all([
            fetchAuthApi("/users/@me/decorations"),
            fetchAuthApi("/users/@me/decoration"),
        ]);
        if (!active) return;
        const list = await listRes.json<Decoration[]>();
        const current = await curRes.json<Decoration | null>();
        ownDecorations = Array.isArray(list) ? list : [];
        selectedDecoration = current && typeof current === "object" && current.hash ? current : null;
    } catch (e) {
        log.error("Failed to fetch Decor decorations", e);
    }
}

function queueUserFetch(userId: string, force = false): void {
    if (!userId || !active) return;
    const last = fetchedAt.get(userId);
    if (!force && last && Date.now() - last < DECORATION_FETCH_COOLDOWN) return;
    fetchQueue.add(userId);
    scheduleFetch();
}

function scheduleFetch(): void {
    if (fetchTimer === undefined) {
        fetchTimer = setTimeout(() => {
            fetchTimer = undefined;
            const batch = [...fetchQueue].slice(0, MOST_IDS);
            for (const id of batch) fetchQueue.delete(id);
            if (batch.length) void fetchDecorUsers(batch);
            if (fetchQueue.size) scheduleFetch();
        }, 1000);
    }
}

async function loadPresets(): Promise<void> {
    try {
        const res = await fetch(`${baseUrl()}/api/decorations/presets`);
        if (!res.ok || !active) return;
        const list = await res.json<DecorPreset[]>();
        if (Array.isArray(list)) presets = list;
    } catch (e) {
        log.error("Failed to fetch Decor presets", e);
    }
}

type FormPart = { name: string; value: string | Uint8Array; filename?: string; type?: string; };

function formData(parts: FormPart[]): { headers: Record<string, string>; body: Uint8Array; } {
    const boundary = `----OkcordDecor${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`;
    const encoder = new TextEncoder();
    const chunks: Uint8Array[] = [];
    for (const { name, value, filename, type } of parts) {
        const file = filename ? `; filename="${filename.replace(/["\r\n]/g, "_")}"` : "";
        chunks.push(
            encoder.encode(`--${boundary}\r\nContent-Disposition: form-data; name="${name}"${file}\r\n${type ? `Content-Type: ${type}\r\n` : ""}\r\n`),
            typeof value === "string" ? encoder.encode(value) : value,
            encoder.encode("\r\n"),
        );
    }
    chunks.push(encoder.encode(`--${boundary}--\r\n`));
    const body = new Uint8Array(chunks.reduce((length, chunk) => length + chunk.length, 0));
    let at = 0;
    for (const chunk of chunks) {
        body.set(chunk, at);
        at += chunk.length;
    }
    return { headers: { "Content-Type": `multipart/form-data; boundary=${boundary}` }, body };
}

async function selectDecoration(decoration: Decoration | null): Promise<void> {
    if (selectedDecoration === decoration) return;
    const before = selectedDecoration;
    selectedDecoration = decoration;
    const meId = UserStore.getCurrentUser()?.id;
    const show = (shown: Decoration | null) => {
        if (!meId) return;
        wear(meId, shown && decorationToAsset(shown));
        fetchedAt.set(meId, Date.now());
        refreshMessages(new Set([meId]));
    };
    show(decoration);
    try {
        await fetchAuthApi("/users/@me/decoration", {
            method: "PUT",
            ...formData([{ name: "hash", value: decoration?.hash ?? "null" }]),
        });
    } catch (e) {
        selectedDecoration = before;
        show(before);
        log.error("Failed to set Decor decoration", e);
        showToast?.("Could not change your Decor decoration.", "danger");
    }
}

async function deleteDecoration(decoration: Decoration): Promise<void> {
    try {
        await fetchAuthApi(`/decorations/${encodeURIComponent(decoration.hash)}`, { method: "DELETE" });
        ownDecorations = ownDecorations.filter(own => own.hash !== decoration.hash);
        if (selectedDecoration?.hash === decoration.hash) {
            selectedDecoration = null;
            const meId = UserStore.getCurrentUser()?.id;
            if (meId) wear(meId, null);
        }
    } catch (e) {
        log.error("Failed to delete Decor decoration", e);
        showToast?.("Could not delete the decoration.", "danger");
    }
}

async function saveTokens(): Promise<void> {
    await DataStore.set(AUTH_KEY, { state: { tokens: authTokens }, version: 0 });
}

/** Discord's authorization request behind a consent modal of our own, Phoenix has none a plugin can open. */
function authorize(): Promise<void> {
    return new Promise((resolve, reject) => {
        let busy = false;
        const modal = openModal({
            title: "Authorize Decor",
            size: "sm",
            body: {
                type: "stack",
                gap: 8,
                children: [
                    { type: "text", text: "Decor, an application that is not part of Discord, wants to access your Discord account." },
                    { type: "text", text: "This will allow Decor to access your username, avatar and banner.", color: "muted" },
                ],
            },
            footer: [
                { label: "Cancel", variant: "secondary", action: "cancel" },
                { label: "Authorize", variant: "primary", action: "authorize" },
            ],
            async onAction(action) {
                if (action === "cancel") {
                    modal.close();
                    return reject(new Error("Authorization cancelled"));
                }
                if (action !== "authorize" || busy) return;
                busy = true;
                try {
                    const { body } = await RestAPI.post({
                        url: "/oauth2/authorize",
                        query: { client_id: clientId, response_type: "code", redirect_uri: `${baseUrl()}/api/authorize`, scope: "identify" },
                        body: { authorize: true, permissions: "0" },
                    });
                    const location = new URL(body.location);
                    if (!location.href.startsWith(`${baseUrl()}/api/authorize?`) || !location.searchParams.has("code")) throw new Error("Authorization denied");
                    location.searchParams.append("client", "vencord");
                    const response = await fetch(location);
                    if (!response.ok) throw new Error("Request not OK");
                    const meId = UserStore.getCurrentUser()?.id;
                    if (!meId) throw new Error("No account");
                    authTokens[meId] = (await response.text()).trim();
                    await saveTokens();
                    resolve();
                } catch (e) {
                    log.error("Failed to authorize with Decor");
                    showToast?.(`Failed to authorize: ${e instanceof Error ? e.message : "unknown error"}`, "critical");
                    reject(e);
                } finally {
                    modal.close();
                }
            },
            onClose() {
                if (!busy) reject(new Error("Authorization cancelled"));
            },
        });
    });
}

function openGuidelinesModal(): void {
    confirmAction({
        title: "Hold on",
        body: `By submitting a decoration, you agree to the guidelines at ${GUIDELINES}. Not reading these guidelines may get your account suspended from creating more decorations in the future.`,
        confirmText: "Continue",
        onConfirm() {
            settings.store.agreedToGuidelines = true;
            openCreateDecorationModal();
        },
    });
}

function openCreateDecorationModal(): void {
    let name = "";
    let file: { name: string; bytes: Uint8Array; } | null = null;
    let error = "";
    let submitting = false;

    const render = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "notice", color: "warn", text: "Make sure your decoration does not violate the guidelines before submitting it." },
            ...(error ? [{ type: "text" as const, text: error, color: "danger" }] : []),
            { type: "heading", title: "File", description: "File should be APNG or PNG." },
            {
                type: "row",
                gap: 8,
                align: "center",
                children: [
                    { type: "text", text: file?.name ?? "Choose a file", flexGrow: 1 },
                    { type: "button", id: "decor-browse", label: "Browse", size: "small", variant: "secondary", action: "browse" },
                ],
            },
            { type: "heading", title: "Name", description: "This name will be used when referring to this decoration." },
            { type: "input", id: "decor-name", value: name, placeholder: "Companion Cube", action: "name" },
            { type: "text", text: "To receive updates on your decoration's review, join Decor's Discord server and allow direct messages.", color: "muted" },
        ],
    });
    const footer = (): Equicord.CustomModalFooterButton[] => [
        { label: "Guidelines", variant: "secondary", action: "guidelines" },
        { label: "Discord Server", variant: "secondary", action: "server" },
        { label: "Cancel", variant: "secondary", action: "cancel" },
        { label: "Submit for Review", variant: "primary", action: "submit", disabled: !file || !name.trim() || submitting },
    ];
    const redraw = () => modal.update({ body: render(), footer: footer() });
    const modal = openModal({
        title: "Create Decoration",
        size: "lg",
        body: render(),
        footer: footer(),
        async onAction(action, value) {
            if (action === "cancel") modal.close();
            else if (action === "guidelines") openExternal?.(GUIDELINES);
            else if (action === "server") void openInviteModal(INVITE_KEY).catch(() => openExternal?.(`https://discord.gg/${INVITE_KEY}`));
            else if (action === "name") {
                name = value ?? "";
                modal.update({ footer: footer() });
            } else if (action === "browse") {
                const [picked] = await pickFiles({ accept: ".png,.apng" }) ?? [];
                if (!picked) return;
                const isPng = [0x89, 0x50, 0x4e, 0x47].every((byte, i) => picked.bytes[i] === byte);
                file = isPng ? picked : null;
                error = isPng ? "" : "File should be APNG or PNG.";
                redraw();
            } else if (action === "submit" && file && name.trim() && !submitting) {
                submitting = true;
                error = "";
                redraw();
                try {
                    const response = await fetchAuthApi("/users/@me/decoration", {
                        method: "PUT",
                        ...formData([
                            { name: "image", value: file.bytes, filename: file.name, type: "image/png" },
                            { name: "alt", value: name.trim() },
                        ]),
                    });
                    ownDecorations = [...ownDecorations, await response.json<Decoration>()];
                    modal.close();
                } catch (e) {
                    submitting = false;
                    error = e instanceof Error ? e.message : "Could not submit the decoration.";
                    redraw();
                }
            }
        },
    });
}

function openChangeDecorationModal(): void {
    let trying: Decoration | null | undefined;
    void fetchOwnDecorations().then(() => modal.update({ body: render() }));
    void loadPresets().then(() => modal.update({ body: render() }));

    const tile = (key: string, selected: boolean, children: Equicord.UiNode[]): Equicord.UiNode => ({
        type: "stack",
        align: "center",
        justify: "center",
        width: 80,
        height: 80,
        radius: 8,
        border: true,
        active: selected,
        hover: true,
        action: `try:${key}`,
        children,
    });
    const decorationTile = (dec: Decoration, selected: boolean): Equicord.UiNode => tile(dec.hash, selected, [
        { type: "image", src: decorateUrl(decorationToAsset(dec)), size: 64 },
        ...(dec.reviewed === false ? [{ type: "badge" as const, text: "Pending review" }] : []),
    ]);

    const render = (): Equicord.UiNode => {
        const current = trying !== undefined ? trying : selectedDecoration;
        const presetHashes = new Set(presets.flatMap(p => (p.decorations ?? []).map(d => d.hash)));
        const own = ownDecorations.filter(d => !presetHashes.has(d.hash));
        const activePreset = presets.find(p => p.id === current?.presetId);
        const author = current?.authorId ? UserStore.getUser(current.authorId) : undefined;
        const meId = UserStore.getCurrentUser()?.id;

        const sections: Equicord.UiNode[] = [
            { type: "heading", title: "Your Decorations" },
            {
                type: "row",
                gap: 8,
                wrap: true,
                children: [
                    tile("none", current === null, [{ type: "text", text: "None", color: "muted" }]),
                    tile("create", false, [{ type: "icon", icon: "icons/Plus.svg" }, { type: "text", text: "Create", color: "muted" }]),
                    ...own.map(d => decorationTile(d, current?.hash === d.hash)),
                ],
            },
        ];
        for (const preset of presets) {
            sections.push(
                {
                    type: "row",
                    gap: 4,
                    align: "center",
                    children: [
                        { type: "stack", flexGrow: 1, children: [{ type: "heading", title: preset.name, description: preset.description || undefined }] },
                        ...(preset.authorIds ?? []).slice(0, 5).map(id => ({ type: "avatar" as const, userId: id, size: 16 })),
                    ],
                },
                {
                    type: "row",
                    gap: 8,
                    wrap: true,
                    children: (preset.decorations ?? []).map(d => decorationTile(d, current?.hash === d.hash)),
                },
            );
        }

        return {
            type: "row",
            gap: 16,
            align: "start",
            children: [
                { type: "scroll", flexGrow: 1, maxHeight: 480, gap: 8, children: sections },
                {
                    type: "stack",
                    gap: 8,
                    width: 200,
                    children: [
                        {
                            type: "stack",
                            align: "center",
                            children: [
                                { type: "avatar", userId: meId, size: 80 },
                                ...(current ? [{ type: "image" as const, src: decorateUrl(decorationToAsset(current)), size: 96 }] : []),
                            ],
                        },
                        ...(activePreset ? [{ type: "heading" as const, title: `Part of the ${activePreset.name} Preset` }] : []),
                        ...(current?.alt ? [{ type: "text" as const, text: current.alt, weight: 600 }] : []),
                        ...(current?.authorId ? [{ type: "text" as const, text: `Created by @${author?.global_name || author?.username || current.authorId}` }] : []),
                        ...(activePreset ? [{ type: "button" as const, id: "decor-copy-preset", label: "Copy Preset ID", action: "copy-preset" }] : []),
                        ...(current ? [{ type: "button" as const, id: "decor-copy-hash", label: "Copy Decoration Hash", action: "copy-hash" }] : []),
                        ...(current && current.authorId === meId ? [{ type: "button" as const, id: "decor-delete", label: "Delete Decoration", variant: "danger" as const, action: "delete" }] : []),
                    ],
                },
            ],
        };
    };
    const footer = (): Equicord.CustomModalFooterButton[] => [
        { label: "Discord Server", variant: "secondary", action: "discord-server" },
        { label: "Log Out", variant: "danger_secondary", action: "logout" },
        { label: "Cancel", variant: "secondary", action: "cancel" },
        { label: "Apply", variant: "primary", disabled: trying === undefined, action: "apply" },
    ];

    const modal = openModal({
        title: "Change Decoration",
        size: "lg",
        body: render(),
        footer: footer(),
        onAction(action) {
            if (action.startsWith("try:")) {
                const key = action.slice(4);
                if (key === "create") {
                    if (settings.store.agreedToGuidelines) openCreateDecorationModal();
                    else openGuidelinesModal();
                    return;
                }
                const dec = key === "none" ? null : findDecorationByHash(key)?.decoration;
                if (dec === undefined || dec?.reviewed === false) return;
                trying = dec;
                modal.update({ body: render(), footer: footer() });
            } else if (action === "copy-preset") {
                const preset = presets.find(p => p.id === (trying !== undefined ? trying : selectedDecoration)?.presetId);
                if (!preset) return;
                copyToClipboard?.(preset.id);
                showToast?.("Copied to clipboard!", "success");
            } else if (action === "copy-hash") {
                const current = trying !== undefined ? trying : selectedDecoration;
                if (current && copyToClipboard?.(current.hash)) showToast?.("Copied to clipboard!", "success");
            } else if (action === "delete") {
                const current = trying !== undefined ? trying : selectedDecoration;
                if (!current) return;
                confirmAction({
                    title: "Delete Decoration",
                    body: `Are you sure you want to delete ${current.alt}?`,
                    confirmText: "Delete",
                    async onConfirm() {
                        await deleteDecoration(current);
                        trying = undefined;
                        modal.update({ body: render(), footer: footer() });
                    },
                });
            } else if (action === "discord-server") {
                void openInviteModal(INVITE_KEY).catch(() => openExternal?.(`https://discord.gg/${INVITE_KEY}`));
            } else if (action === "logout") {
                confirmAction({
                    title: "Log Out",
                    body: "Are you sure you want to log out of Decor?",
                    confirmText: "Log Out",
                    onConfirm() {
                        const meId = UserStore.getCurrentUser()?.id;
                        if (meId) delete authTokens[meId];
                        ownDecorations = [];
                        selectedDecoration = null;
                        void saveTokens();
                        modal.close();
                    },
                });
            } else if (action === "cancel") {
                modal.close();
            } else if (action === "apply" && trying !== undefined) {
                void selectDecoration(trying);
                modal.close();
            }
        },
    });
}

const settings = definePluginSettings({
    changeDecoration: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            if (!active) return { type: "text", text: "Enable Decor and restart your client to change your avatar decoration." };
            const authorized = Boolean(getToken());
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "row",
                        gap: 4,
                        children: [
                            { type: "button", id: "decor-change", label: "Change Decoration", variant: "primary", size: "small", action: "change" },
                            ...(selectedDecoration && authorized
                                ? [{ type: "button" as const, id: "decor-remove", label: "Remove Decoration", variant: "secondary" as const, size: "small" as const, action: "remove" }]
                                : []),
                        ],
                    },
                ],
            };
        },
        onAction(action: string) {
            if (action === "change") {
                if (getToken()) openChangeDecorationModal();
                else authorize().then(openChangeDecorationModal, () => { });
            } else if (action === "remove") {
                void selectDecoration(null);
            }
        },
    },
    baseUrl: {
        type: OptionType.STRING,
        hidden: true,
        description: "Decor api url",
        default: DEFAULT_BASE_URL,
    },
    agreedToGuidelines: {
        type: OptionType.BOOLEAN,
        description: "Agreed to guidelines",
        hidden: true,
        default: false,
    },
});

definePlugin({
    name: "Decor",
    description: "Create and use your own custom avatar decorations, or pick your favorite from the presets.",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.FieryFlames],
    isVencord: true,
    isModified: true,
    settings,

    async start() {
        active = true;
        const saved = await DataStore.get<{ state?: { tokens?: Record<string, string> } } | string>(AUTH_KEY);
        if (!active) return;
        const persisted = typeof saved === "string" ? JSON.parse(saved) : saved;
        if (persisted?.state?.tokens) authTokens = { ...persisted.state.tokens };
        const known = await DataStore.get<Record<string, { at: number; asset: string | null; }>>(USERS_KEY);
        if (!active) return;
        for (const [id, { at, asset }] of Object.entries(known ?? {})) {
            if (fetchedAt.has(id) || Date.now() - at > DECORATION_FETCH_COOLDOWN) continue;
            fetchedAt.set(id, at);
            wear(id, asset);
        }

        await loadConfig();
        if (!active) return;
        const meId = UserStore.getCurrentUser()?.id;
        if (meId) {
            queueUserFetch(meId, true);
            if (getToken()) void fetchOwnDecorations();
        }
    },

    stop() {
        active = false;
        if (fetchTimer !== undefined) {
            clearTimeout(fetchTimer);
            fetchTimer = undefined;
        }
        if (saveTimer !== undefined) {
            clearTimeout(saveTimer);
            saveTimer = undefined;
        }
        for (const asset of new Set(Object.values(userDecorations))) setAvatarDecoration?.(asset, null);
        fetchQueue.clear();
        fetchedAt.clear();
        userDecorations = {};
        presets = [];
        ownDecorations = [];
        selectedDecoration = null;
        cdnUrl = DEFAULT_CDN_URL;
        clientId = DEFAULT_CLIENT_ID;
    },

    gateway: {
        READY() {
            const meId = UserStore.getCurrentUser()?.id;
            if (meId) {
                ownDecorations = [];
                selectedDecoration = null;
                queueUserFetch(meId, true);
                if (getToken()) void fetchOwnDecorations();
            }
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(data) {
            if (decorateMessage(data)) return data;
        },
        MESSAGE_UPDATE(data) {
            if (decorateMessage(data)) return data;
        },
        GUILD_MEMBER_ADD(data) {
            if (decorate(data?.user, false)) return data;
        },
        GUILD_MEMBER_UPDATE(data) {
            if (decorate(data?.user, false)) return data;
        },
        USER_UPDATE(data) {
            if (decorate(data)) return data;
        },
        GUILD_MEMBERS_CHUNK(data) {
            if (Array.isArray(data?.members) && data.members.filter((member: any) => decorate(member?.user, false)).length) return data;
        },
    },

    rewriteHistory(message) {
        if (decorateMessage(message)) return message;
    },

    onProfileResponse(profile) {
        if (!profile.user?.id) return;
        // Opening a profile asks again, as in Vencord.
        queueUserFetch(profile.user.id, true);
        if (decorate(profile.user)) return profile;
    },
});
