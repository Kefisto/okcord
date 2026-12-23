import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { ChannelStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { dmListHeads, drawsDmHeaders, setDmListLayout } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const PinOrder = {
    LastMessage: 0,
    Custom: 1,
} as const;

const DEFAULT_COLOR = 10070709;
const LEGACY_STORE_KEY = "PinDMs_pinnedChannels";

interface Category {
    id: string;
    name: string;
    color: number;
    collapsed?: boolean;
    channels: string[];
}

let stopped = true;
let refreshTimer: number | undefined;

const settings = definePluginSettings({
    pinOrder: {
        type: OptionType.SELECT,
        description: "Which order should pinned DMs be displayed in?",
        options: [
            { label: "Most recent message", value: PinOrder.LastMessage, default: true },
            { label: "Custom (right click channels to reorder)", value: PinOrder.Custom },
        ],
        onChange: () => sync(),
    },
    canCollapseDmSection: {
        displayName: "Can Collapse DM Section",
        type: OptionType.BOOLEAN,
        description: "Allow uncategorised DMs section to be collapsable",
        default: false,
        onChange: () => sync(),
    },
    dmSectionCollapsed: {
        displayName: "DM Section Collapsed",
        type: OptionType.BOOLEAN,
        description: "Collapse DM section",
        default: false,
        hidden: true,
    },
    friendsSidebarGroupDms: {
        type: OptionType.BOOLEAN,
        description: "Show pinned group DMs in the friends sidebar.",
        default: true,
        // Phoenix has no friends sidebar.
        hidden: true,
    },
    userBasedCategoryList: {
        type: OptionType.CUSTOM,
        default: {} as Record<string, Category[]>,
        description: "",
    },
});

function currentUserId(): string {
    return String(UserStore.getCurrentUser()?.id || "default");
}

function getCategoriesFor(userId: string): Category[] {
    const map = settings.store.userBasedCategoryList;
    const list = map && typeof map === "object" ? map[userId] : undefined;
    return Array.isArray(list) ? list : [];
}

function getCategories(): Category[] {
    return getCategoriesFor(currentUserId());
}

function saveCategoriesFor(userId: string, categories: Category[]): void {
    const existing = settings.store.userBasedCategoryList;
    const base = existing && typeof existing === "object" ? existing : {};
    settings.store.userBasedCategoryList = {
        ...base,
        [userId]: categories.map(c => ({ ...c, channels: [...c.channels] })),
    };
    sync();
}

function dmSectionCollapsed(): boolean {
    return settings.store.canCollapseDmSection && settings.store.dmSectionCollapsed;
}

function hexColor({ color }: Category): string {
    return `#${color.toString(16).padStart(6, "0")}`;
}

/** Hands Phoenix's DM list the pins, and the rows their headers. */
function sync(): void {
    clearTimeout(refreshTimer);
    const categories = stopped ? [] : getCategories();
    const othersCollapsed = !stopped && dmSectionCollapsed();
    if (!categories.length && !othersCollapsed && (stopped || !settings.store.canCollapseDmSection)) {
        setDmListLayout?.(null);
    } else {
        setDmListLayout?.({
            groups: categories.map(c => ({
                channels: [...c.channels],
                collapsed: Boolean(c.collapsed),
                ...drawsDmHeaders ? { name: c.name, color: hexColor(c) } : {},
            })),
            ...drawsDmHeaders ? { others: { name: "Direct Messages", closes: settings.store.canCollapseDmSection } } : {},
            custom: settings.store.pinOrder === PinOrder.Custom,
            othersCollapsed,
            selected: othersCollapsed || categories.some(c => c.collapsed) ? SelectedChannelStore.getChannelId() ?? null : null,
        });
    }
    refreshMemberListDecorators();
}

/** A new message can move another DM to the top of its category once Phoenix has sorted its list. */
function refreshHeadersSoon(channelId: string): void {
    if (stopped || !settings.store.canCollapseDmSection && !isPinned(channelId)) return;
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(() => refreshMemberListDecorators(), 500);
}

function updateCategory(id: string, change: Partial<Category>): void {
    saveCategories(getCategories().map(c => c.id === id ? { ...c, ...change } : c));
}

function moveCategory(id: string, direction: -1 | 1): void {
    const categories = [...getCategories()];
    const from = categories.findIndex(c => c.id === id);
    const to = from + direction;
    if (from < 0 || !categories[to]) return;
    [categories[from], categories[to]] = [categories[to], categories[from]];
    saveCategories(categories);
}

function saveCategories(categories: Category[]): void {
    saveCategoriesFor(currentUserId(), categories);
}

function getAllPinnedIds(userId = currentUserId()): string[] {
    return getCategoriesFor(userId).flatMap(c => c.channels);
}

function isPinned(channelId: string): boolean {
    return getCategories().some(c => c.channels.includes(channelId));
}

function ensureDefaultCategory(categories: Category[]): Category {
    if (categories.length > 0) return categories[0];
    const created: Category = {
        id: `cat-${Date.now()}`,
        name: "Pinned",
        color: DEFAULT_COLOR,
        collapsed: false,
        channels: [],
    };
    categories.push(created);
    return created;
}

function moveChannel(channelId: string, direction: -1 | 1): boolean {
    const categories = getCategories().map(c => ({ ...c, channels: [...c.channels] }));
    const cat = categories.find(c => c.channels.includes(channelId));
    if (!cat) return false;
    const idx = cat.channels.indexOf(channelId);
    const nextIdx = idx + direction;
    if (nextIdx < 0 || nextIdx >= cat.channels.length) return false;
    [cat.channels[idx], cat.channels[nextIdx]] = [cat.channels[nextIdx], cat.channels[idx]];
    saveCategories(categories);
    return true;
}

function canMoveChannel(channelId: string | undefined, direction: -1 | 1): boolean {
    if (!channelId) return false;
    const cat = getCategories().find(c => c.channels.includes(channelId));
    if (!cat) return false;
    const nextIdx = cat.channels.indexOf(channelId) + direction;
    return nextIdx >= 0 && nextIdx < cat.channels.length;
}

function channelRecipientIds(ch: Record<string, any> | undefined): string[] {
    if (!ch) return [];
    if (Array.isArray(ch.recipient_ids)) return ch.recipient_ids.map(String);
    if (Array.isArray(ch.recipients)) {
        return ch.recipients
            .map((r: any) => (typeof r === "string" ? r : r?.id))
            .filter((id: unknown): id is string => typeof id === "string" || typeof id === "number")
            .map(String);
    }
    return [];
}

function findDmChannelForUser(userId: string): string | undefined {
    const dm = ChannelStore.getChannels().find(ch => Number(ch?.type) === 1 && channelRecipientIds(ch).includes(userId));
    return dm?.id ? String(dm.id) : undefined;
}

function resolveUserDmTarget(event: { channelId?: string; userId?: string; }): string | undefined {
    const ch = event.channelId ? ChannelStore.getChannel(event.channelId) : undefined;
    const isPrivate = ch && Number(ch.type) === 1 && event.userId && channelRecipientIds(ch).includes(event.userId);
    return (isPrivate ? event.channelId : undefined)
        || (event.userId ? findDmChannelForUser(event.userId) : undefined);
}

function openCategoryModal(category: Category | null, channelId?: string): void {
    let name = category?.name ?? `Pin Category ${getCategories().length + 1}`;
    let color = category?.color ?? DEFAULT_COLOR;
    // The rows of a category offer this too, but a closed or empty one has none.
    const moves = (): Equicord.UiNode[] => {
        const categories = getCategories();
        const index = categories.findIndex(c => c.id === category?.id);
        const button = (label: string, action: string): Equicord.UiNode =>
            ({ type: "button", id: `pindms-${action}`, label, action, variant: "secondary", size: "small" });
        const buttons = [
            ...index > 0 ? [button("Move Up", "up")] : [],
            ...index >= 0 && index < categories.length - 1 ? [button("Move Down", "down")] : [],
        ];
        return buttons.length ? [{ type: "row", gap: 8, children: buttons }] : [];
    };
    const body = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "heading", title: "Name" },
            { type: "input", id: "pindms-name", value: name, action: "name" },
            { type: "heading", title: "Color" },
            { type: "color", id: "pindms-color", value: `#${color.toString(16).padStart(6, "0")}`, action: "color" },
            ...moves(),
        ],
    });
    const footer = (): Equicord.CustomModalFooterButton[] => [
        ...category ? [{ label: "Delete Category", variant: "danger" as const, action: "delete" }] : [],
        { label: category ? "Save" : "Create", variant: "primary", disabled: !name, action: "save" },
    ];
    const modal = openModal({
        title: `${category ? "Edit" : "New"} Category`,
        size: "sm",
        body: body(),
        footer: footer(),
        onAction(action, value) {
            if (action === "name") name = value ?? "";
            else if (action === "color" && /^#?[0-9a-f]{6}$/i.test(value ?? "")) color = parseInt(value!.replace("#", ""), 16);
            else if (category && (action === "up" || action === "down")) moveCategory(category.id, action === "up" ? -1 : 1);
            else if (action === "delete" && category) {
                saveCategories(getCategories().filter(c => c.id !== category.id));
                modal.close();
                return;
            } else if (action === "save" && name) {
                if (category) updateCategory(category.id, { name, color });
                else saveCategories([...getCategories(), { id: `cat-${Date.now()}`, name, color, collapsed: false, channels: channelId ? [channelId] : [] }]);
                modal.close();
                return;
            }
            modal.update({ body: body(), footer: footer() });
        },
    });
}

function categoryMenuItems(category: Category): Equicord.ContextMenuChildItem[] {
    const categories = getCategories();
    const index = categories.findIndex(c => c.id === category.id);
    return [
        { type: "separator" },
        {
            id: "vc-pindms-collapse-category",
            label: category.collapsed ? "Expand Category" : "Collapse Category",
            onClick: () => updateCategory(category.id, { collapsed: !category.collapsed }),
        },
        { id: "vc-pindms-edit-category", label: "Edit Category", onClick: () => openCategoryModal(category) },
        ...index > 0 ? [{ id: "vc-pindms-move-category-up", label: "Move Category Up", onClick: () => moveCategory(category.id, -1) }] : [],
        ...index < categories.length - 1 ? [{ id: "vc-pindms-move-category-down", label: "Move Category Down", onClick: () => moveCategory(category.id, 1) }] : [],
        {
            id: "vc-pindms-delete-category",
            label: "Delete Category",
            danger: true,
            onClick: () => saveCategories(getCategories().filter(c => c.id !== category.id)),
        },
    ];
}

function createPinMenuItem(channelId: string): Equicord.ContextMenuRow {
    const categories = getCategories();
    const pinned = categories.find(c => c.channels.includes(channelId));
    const custom = settings.store.pinOrder === PinOrder.Custom;
    const children: Equicord.ContextMenuChildItem[] = pinned
        ? [
            {
                id: "vc-unpin-dm",
                label: "Unpin DM",
                danger: true,
                onClick: () => saveCategories(getCategories().map(c => ({ ...c, channels: c.channels.filter(id => id !== channelId) }))),
            },
            ...custom && canMoveChannel(channelId, -1) ? [{ id: "move-up", label: "Move Up", onClick: () => moveChannel(channelId, -1) }] : [],
            ...custom && canMoveChannel(channelId, 1) ? [{ id: "move-down", label: "Move Down", onClick: () => moveChannel(channelId, 1) }] : [],
            ...categoryMenuItems(pinned),
        ]
        : [
            { id: "vc-add-category", label: "Add Category", onClick: () => openCategoryModal(null, channelId) },
            ...categories.length ? [{ type: "separator" as const }] : [],
            ...categories.map(category => ({
                id: `pin-category-${category.id}`,
                label: category.name,
                onClick: () => saveCategories(getCategories().map(c => c.id === category.id && !c.channels.includes(channelId) ? { ...c, channels: [...c.channels, channelId] } : c)),
            })),
        ];
    return { id: "vc-pin-dm", label: "Pin DMs", children };
}

const groupDmContext: NavContextMenuPatchCallback = (children, { channelId }) => {
    if (!channelId) return;
    findGroupChildrenByChildId("leave", children, true)?.unshift(createPinMenuItem(channelId));
};

const userContext: NavContextMenuPatchCallback = (children, context) => {
    const type = context.channelId ? Number(ChannelStore.getChannel(context.channelId)?.type) : undefined;
    if (type === 3) return groupDmContext(children, context);
    const closeDm = findGroupChildrenByChildId("close-dm", children);
    const channelId = type === 1 ? context.channelId : resolveUserDmTarget(context);
    if (!channelId) return;
    if (closeDm) {
        closeDm.splice(closeDm.findIndex(row => row?.id === "close-dm"), 0, createPinMenuItem(channelId));
        return;
    }
    const messageUser = findGroupChildrenByChildId("message-user", children);
    messageUser?.splice(messageUser.findIndex(row => row?.id === "message-user") + 1, 0, createPinMenuItem(channelId));
};

async function migratePinsForUser(userId: string): Promise<void> {
    if (stopped || !userId || userId === "default") return;

    // Move any pins accidentally stored under "default" prior to READY into the authenticated user bucket.
    const defaultCats = getCategoriesFor("default");
    if (defaultCats.length > 0 && getCategoriesFor(userId).length === 0) {
        saveCategoriesFor(userId, defaultCats);
        const existing = settings.store.userBasedCategoryList;
        if (existing && typeof existing === "object") {
            const next = { ...existing };
            delete next.default;
            settings.store.userBasedCategoryList = next;
        }
    }

    const saved = await DataStore.get<string[]>(LEGACY_STORE_KEY);
    if (stopped) return;
    if (Array.isArray(saved) && saved.length > 0 && getAllPinnedIds(userId).length === 0) {
        const legacyIds = saved.filter(x => typeof x === "string");
        if (legacyIds.length > 0) {
            const categories = getCategoriesFor(userId).map(c => ({ ...c, channels: [...c.channels] }));
            const cat = ensureDefaultCategory(categories);
            for (const id of legacyIds) {
                if (!cat.channels.includes(id)) cat.channels.push(id);
            }
            saveCategoriesFor(userId, categories);
            await DataStore.del(LEGACY_STORE_KEY);
        }
    }
}

definePlugin({
    name: "PinDMs",
    description: "Allows you to pin private channels to the top of your DM list. To pin/unpin or re-order pins, right click DMs",
    tags: ["Friends", "Organisation"],
    authors: [Devs.Ven, Devs.Aria],
    isVencord: true,
    settings,

    contextMenus: {
        "gdm-context": groupDmContext,
        "user-context": userContext,
        "channel-context": userContext,
    },

    start() {
        stopped = false;
        const meId = UserStore.getCurrentUser()?.id;
        if (typeof meId === "string" && meId) void migratePinsForUser(meId);
        sync();
    },

    stop() {
        stopped = true;
        sync();
    },

    renderMemberListDecorator({ type, channel }) {
        if (type !== "dm" || !channel?.id || drawsDmHeaders) return null;
        const categories = getCategories();
        const own = categories.find(c => c.channels.includes(channel.id));
        // Without the DM list hook the pins cannot move to the top, so they only get their mark.
        if (!dmListHeads) return own ? { icon: "icons/Pin.svg", size: 12, tooltip: own.name } : null;
        const head = dmListHeads().indexOf(channel.id);
        if (head < 0) return null;
        const category = categories[head];
        if (!category) {
            if (!settings.store.canCollapseDmSection) return null;
            const collapsed = dmSectionCollapsed();
            return {
                text: `${collapsed ? "\u25b8" : "\u25be"} Direct Messages`,
                tooltip: collapsed ? "Expand Direct Messages" : "Collapse Direct Messages",
                onClick() {
                    settings.store.dmSectionCollapsed = !settings.store.dmSectionCollapsed;
                    sync();
                },
            };
        }
        return {
            text: `${category.collapsed ? "\u25b8" : "\u25be"} ${category.name}`,
            color: hexColor(category),
            tooltip: category.collapsed ? `Expand ${category.name} (${category.channels.length})` : `Collapse ${category.name}`,
            onClick: () => updateCategory(category.id, { collapsed: !category.collapsed }),
        };
    },

    gateway: {
        READY(data: { user?: { id?: string } }) {
            if (typeof data?.user?.id === "string" && data.user.id) {
                void migratePinsForUser(data.user.id);
            }
            sync();
        },
        MESSAGE_CREATE(message: { channel_id?: string; guild_id?: string; }) {
            if (message?.channel_id && !message.guild_id) refreshHeadersSoon(message.channel_id);
        },
        /** A click on a header Phoenix's list has a row for. The last one is for the DMs in no category. */
        "equicord:dm-header"({ group, button }: { group: number; button: number; }) {
            const category = getCategories()[group];
            if (category) {
                if (button === 2) openCategoryModal(category);
                else updateCategory(category.id, { collapsed: !category.collapsed });
            } else if (button === 0 && settings.store.canCollapseDmSection) {
                settings.store.dmSectionCollapsed = !settings.store.dmSectionCollapsed;
                sync();
            }
        },
        "equicord:channel-select"() {
            if (dmSectionCollapsed() || getCategories().some(c => c.collapsed)) sync();
        },
    },
});
