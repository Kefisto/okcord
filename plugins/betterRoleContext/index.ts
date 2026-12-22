import { addContextMenuItem } from "@api/ContextMenu";
import { addGatewayListener, sendGatewayPayload } from "@api/Gateway";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, UserStore } from "@api/Stores";
import { getUserSetting } from "@api/UserSettings";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, PermissionsBits } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    roleIconFileFormat: {
        type: OptionType.SELECT,
        description: "File format to use when viewing role icons",
        options: [
            { label: "png", value: "png", default: true },
            { label: "webp", value: "webp" },
            { label: "jpg", value: "jpg" },
        ],
    },
});

const REQUEST_GUILD_MEMBERS = 8;
const MOST_REQUESTED = 100;

const cleanups: (() => void)[] = [];

interface RoleTarget {
    guild: Record<string, any>;
    guildId: string;
    role: Record<string, any>;
}

function roleTarget({ roleId, guildId, channelId }: Equicord.ContextMenuContext): RoleTarget | undefined {
    if (!roleId) return;
    guildId ||= channelId && ChannelStore.getChannel(channelId)?.guild_id;
    const guild = guildId && GuildStore.getGuild(guildId);
    const role = guild && Array.isArray(guild.roles) && guild.roles.find((r: any) => String(r.id) === roleId);
    if (guildId && guild && role) return { guild, guildId, role };
}

function formatRoleColor(role: Record<string, any>): string | null {
    const num = Number(role?.color || role?.colors?.primary_color || 0);
    if (!Number.isFinite(num) || num <= 0) return null;
    return `#${(num & 0xffffff).toString(16).padStart(6, "0")}`;
}

const nameOf = (member: Record<string, any>) => member.nick || member.user?.global_name || member.user?.username;

async function showMembers({ guild, guildId, role }: RoleTarget): Promise<void> {
    const names = new Map<string, string | undefined>();
    for (const member of guild.members ?? []) {
        const id = member?.user?.id ?? member?.user_id;
        if (id && (role.id === guildId || member.roles?.includes(role.id))) names.set(id, nameOf(member));
    }
    // Discord names at most a hundred members, and none for @everyone.
    const { body } = await RestAPI.get<string[]>({ url: `/guilds/${guildId}/roles/${role.id}/member-ids` }).catch(() => ({ body: [] }));
    for (const id of Array.isArray(body) ? body : []) {
        const user = UserStore.getUser(id);
        if (!names.get(id)) names.set(id, user?.global_name || user?.username);
    }

    const content = () => {
        const rows = [...names].map(([userId, name]) => ({ userId, name: name ?? userId })).sort((a, b) => a.name.localeCompare(b.name));
        return {
            title: `${role.name} (${rows.length})`,
            body: { type: "scroll" as const, maxHeight: 380, children: rows.map(row => ({ type: "user_mention" as const, ...row })) },
        };
    };
    const unknown = [...names].filter(([, name]) => !name).map(([id]) => id).slice(0, MOST_REQUESTED);
    let stopListening: (() => void) | undefined;
    const modal = openModal({ ...content(), onClose: () => stopListening?.() });
    if (!unknown.length) return;
    stopListening = addGatewayListener("GUILD_MEMBERS_CHUNK", chunk => {
        if (chunk.guild_id !== guildId) return;
        let found = false;
        for (const member of chunk.members ?? []) {
            if (!names.has(member.user?.id)) continue;
            names.set(member.user.id, nameOf(member));
            found = true;
        }
        if (found) modal.update(content());
    });
    sendGatewayPayload(REQUEST_GUILD_MEMBERS, { guild_id: guildId, user_ids: unknown, limit: 0 });
}

/** Phoenix opens the menu of a role in developer mode only. */
function enableDeveloperMode(): void {
    const developerMode = getUserSetting<boolean>("appearance", "developerMode");
    // READY asks again when the settings are not loaded yet.
    if (equicord.userSettings.getProto() && developerMode && !developerMode.getSetting()) void developerMode.updateSetting(true).catch(() => {});
}

definePlugin({
    name: "BetterRoleContext",
    description: "Adds options to copy role color / edit role / view role icon when right clicking roles in the user profile or in the member list",
    tags: ["Roles", "Appearance"],
    authors: [Devs.Ven, Devs.goodbee, Devs.nightmaresan],
    isVencord: true,
    settings,

    start() {
        enableDeveloperMode();
        cleanups.push(
            addContextMenuItem("dev-context", {
                icon: "icons/Pencil.svg",
                id: "vc-edit-role",
                label: "Edit Role",
                render(context) {
                    const target = roleTarget(context);
                    if (!target || !PermissionStore.can(PermissionsBits.MANAGE_ROLES, target.guild)) return null;
                    return {
                        onClick() {
                            openExternal?.(`discord://-/guilds/${target.guildId}/roles/${target.role.id}`);
                        },
                    };
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/PaintPalette.svg",
                id: "vc-copy-role-color",
                label: "Copy Role Color",
                render(context) {
                    const target = roleTarget(context);
                    if (!target) return null;
                    const { role } = target;
                    const hex = formatRoleColor(role);
                    if (!hex) return null;
                    return {
                        onClick() {
                            copyToClipboard?.(hex);
                        },
                    };
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/Image.svg",
                id: "vc-view-role-icon",
                label: "View Role Icon",
                render(context) {
                    const target = roleTarget(context);
                    if (!target?.role.icon) return null;
                    return {
                        onClick() {
                            const { role } = target;
                            const url = `https://cdn.discordapp.com/role-icons/${role.id}/${role.icon}.${settings.store.roleIconFileFormat}`;
                            openModal({
                                body: { type: "image", src: url, width: 128, height: 128 },
                                footer: [{ label: "Open in Browser", variant: "secondary", action: "open" }],
                                onAction: action => action === "open" && openExternal?.(url),
                            });
                        },
                    };
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/User.svg",
                id: "vc-view-role-members",
                label: "View Role Members",
                render(context) {
                    const target = roleTarget(context);
                    if (!target) return null;
                    return {
                        onClick: () => void showMembers(target),
                    };
                },
            }),
        );
    },

    gateway: { READY: enableDeveloperMode },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
