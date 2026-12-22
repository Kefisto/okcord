import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { openExternal, setUserBanner } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const API_URL = "https://usrbg.is-hardly.online/users";
const REQUEST_BANNER = "https://github.com/AutumnVN/usrbg#how-to-request-your-own-usrbg-banner";
// Phoenix only asks for the picture of a banner the profile has. The picture itself comes from USRBG.
const STAND_IN = "a_00000000000000000000000000000000";
const NITRO = 2;

interface UsrbgUsers {
    endpoint: string;
    bucket: string;
    prefix: string;
    users: Record<string, string>;
}

const settings = definePluginSettings({
    nitroFirst: {
        description: "Banner to use if both Nitro and USRBG banners are present",
        type: OptionType.SELECT,
        options: [
            { label: "Nitro banner", value: true, default: true },
            { label: "USRBG banner", value: false },
        ],
    },
});

let data: UsrbgUsers | null = null;
const shown = new Set<string>();

function imageUrl(userId: string): string | null {
    const etag = data?.users[userId];
    return data && etag ? `${data.endpoint}/${data.bucket}/${data.prefix}${userId}?${etag}` : null;
}

definePlugin({
    name: "USRBG",
    description: "Displays user banners from USRBG, allowing anyone to get a banner without Nitro",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.AutumnVN, Devs.katlyn, Devs.pylix, Devs.TheKodeToad],
    isVencord: true,
    settings,

    async start() {
        try {
            const response = await fetch(API_URL);
            if (response.ok) data = await response.json<UsrbgUsers>();
        } catch (e) {
            log.error("Failed to fetch the USRBG users", e);
        }
    },

    stop() {
        for (const userId of shown) setUserBanner?.(userId, null);
        shown.clear();
        data = null;
    },

    onProfileResponse(profile) {
        const userId = profile.user?.id;
        const url = userId && imageUrl(userId);
        if (!url || !setUserBanner) return;
        const theirs = profile.guild_member_profile?.banner || profile.user_profile?.banner || profile.user.banner;
        if (theirs && settings.store.nitroFirst) {
            if (shown.delete(userId)) setUserBanner(userId, null);
            return;
        }
        if (!setUserBanner(userId, url)) return;
        shown.add(userId);
        profile.user.banner = STAND_IN;
        if (profile.user_profile) profile.user_profile.banner = STAND_IN;
        if (profile.guild_member_profile) profile.guild_member_profile.banner = null;
        // Phoenix only shows a banner on the profiles of Nitro users.
        profile.premium_type ||= NITRO;
        profile.user.premium_type ||= NITRO;
        return profile;
    },

    settingsAboutComponent: () => ({
        type: "row",
        children: [{ type: "button", id: "usrbg-request", label: "Get your own USRBG banner", variant: "primary", size: "small", action: "request" }],
    }),

    onAboutAction(action) {
        if (action === "request") openExternal?.(REQUEST_BANNER);
    },
});
