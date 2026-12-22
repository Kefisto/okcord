import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { alwaysAnimates } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

// The settings are read by patches/always_animate.rs and patches/picture_urls.rs.
const settings = definePluginSettings({
    icons: {
        type: OptionType.BOOLEAN,
        description: "Always animate server icons, avatars, decor and more",
        default: true,
    },
    statusEmojis: {
        type: OptionType.BOOLEAN,
        description: "Always animate status emojis",
        default: true,
    },
    serverBanners: {
        type: OptionType.BOOLEAN,
        description: "Always animate server banners",
        default: true,
    },
});

definePlugin({
    name: "AlwaysAnimate",
    description: "Animates anything that can be animated",
    tags: ["Appearance", "Fun"],
    authors: [Devs.FieryFlames],
    isVencord: true,
    isModified: true,
    settings,

    // Where Phoenix cannot be patched it is told that the account wants its emojis and stickers animated.
    gatewayBefore: {
        READY(data: Record<string, any>) {
            const us = data?.user_settings;
            if (alwaysAnimates || !us || typeof us !== "object") return;
            let mutated = false;
            if ((settings.store.icons || settings.store.statusEmojis) && us.animate_emoji === false) {
                us.animate_emoji = true;
                mutated = true;
            }
            if (settings.store.icons && typeof us.animate_stickers === "number" && us.animate_stickers !== 0) {
                us.animate_stickers = 0;
                mutated = true;
            }
            if (mutated) return data;
        },
        USER_SETTINGS_UPDATE(data: Record<string, any>) {
            if (alwaysAnimates || !data || typeof data !== "object") return;
            let mutated = false;
            if ((settings.store.icons || settings.store.statusEmojis) && data.animate_emoji === false) {
                data.animate_emoji = true;
                mutated = true;
            }
            if (settings.store.icons && typeof data.animate_stickers === "number" && data.animate_stickers !== 0) {
                data.animate_stickers = 0;
                mutated = true;
            }
            if (mutated) return data;
        },
    },
});
