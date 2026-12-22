import { definePluginSettings } from "@api/Settings";
import { ChannelStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { addSurfacePropsProvider } from "@api/SurfaceClasses";
import { Devs } from "@utils/constants";
import { openUserProfile } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

/** The avatar and the start of the name, clear of the buttons plugins add to the panel's right. */
const PANEL_HEIGHT = 56;
const AVATAR_WIDTH = 96;

const settings = definePluginSettings({
    prioritizeServerProfile: {
        type: OptionType.BOOLEAN,
        description: "Prioritize Server Profile when left clicking your account panel",
        default: false,
    },
});

let removeProvider: (() => void) | undefined;

function currentGuildId(): string | undefined {
    const channelId = SelectedChannelStore.getChannelId();
    return channelId ? ChannelStore.getChannel(channelId)?.guild_id : undefined;
}

function openOwnProfile(guildId?: string): void {
    const id = UserStore.getCurrentUser()?.id;
    if (id) openUserProfile?.(String(id), guildId);
}

/** Phoenix's panel opens the account popout itself, so a server profile has to take its click. */
function onMouseDownCapture(event: Equicord.SurfacePointerEvent): void {
    if (event.button !== 0 || !settings.store.prioritizeServerProfile || !openUserProfile) return;
    const guildId = currentGuildId();
    const { left, bottom } = event.currentTarget.getBoundingClientRect();
    if (!guildId || event.clientY < bottom - PANEL_HEIGHT || event.clientX > left + AVATAR_WIDTH) return;
    event.preventDefault();
    event.stopPropagation();
    openOwnProfile(guildId);
}

definePlugin({
    name: "AccountPanelServerProfile",
    description: "Right click your account panel in the bottom left to view your profile in the current server",
    tags: ["Appearance", "Servers"],
    authors: [Devs.Nuckyz, Devs.relitrix],
    isVencord: true,
    settings,

    start() {
        removeProvider = addSurfacePropsProvider("userArea", () => ({ onMouseDownCapture }));
    },

    stop() {
        removeProvider?.();
        removeProvider = undefined;
    },

    contextMenus: {
        account(children) {
            if (!openUserProfile) return;
            const { prioritizeServerProfile } = settings.store;
            const guildId = currentGuildId();
            children.push([
                {
                    id: "vc-ap-view-alternate-popout",
                    label: prioritizeServerProfile ? "View Account Profile" : "View Server Profile",
                    disabled: guildId == null,
                    onClick: () => openOwnProfile(settings.store.prioritizeServerProfile ? undefined : currentGuildId()),
                },
                {
                    id: "vc-ap-prioritize-server-profile",
                    label: "Prioritize Server Profile",
                    checked: prioritizeServerProfile,
                    onClick: () => settings.store.prioritizeServerProfile = !prioritizeServerProfile,
                },
            ]);
        },
    },
});
