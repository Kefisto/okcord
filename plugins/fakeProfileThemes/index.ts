import { definePluginSettings } from "@api/Settings";
import { UserProfileStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

type ThemeColors = [primary: number, accent: number];

const THEME = /\[#([a-fA-F0-9]{1,6}),#([a-fA-F0-9]{1,6})\]/;
const NITRO = 2;

const settings = definePluginSettings({
    nitroFirst: {
        description: "Default color source if both are present",
        type: OptionType.SELECT,
        options: [
            { label: "Nitro colors", value: true, default: true },
            { label: "Fake colors", value: false },
        ],
    },
});

let picked: ThemeColors | null = null;

const hex = (color: number) => `#${color.toString(16).padStart(6, "0")}`;

function encode([primary, accent]: ThemeColors): string {
    return " " + Array.from(`[${hex(primary)},${hex(accent)}]`, char => String.fromCodePoint(char.codePointAt(0)! + 0xe0000)).join("");
}

function decode(bio: unknown): ThemeColors | null {
    if (typeof bio !== "string") return null;
    let ascii = "";
    for (const char of bio) {
        const code = char.codePointAt(0)!;
        if (code >= 0xe0000 && code <= 0xe007f) ascii += String.fromCodePoint(code - 0xe0000);
    }
    const match = THEME.exec(ascii);
    return match && [parseInt(match[1], 16), parseInt(match[2], 16)];
}

function themeProfile(profile: Record<string, any> | undefined): boolean {
    const colors = decode(profile?.bio);
    if (!profile || !colors) return false;
    if (settings.store.nitroFirst && Array.isArray(profile.theme_colors)) return false;
    profile.theme_colors = colors;
    return true;
}

function ownColors(): ThemeColors {
    const id = UserStore.getCurrentUser()?.id;
    return decode(id && UserProfileStore.getUserProfile(id)?.bio) ?? [0, 0];
}

definePlugin({
    name: "FakeProfileThemes",
    description: "Allows profile theming by hiding the colors in your bio thanks to invisible 3y3 encoding",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Alyxia, Devs.Remty],
    isVencord: true,
    settings,

    stop() {
        picked = null;
    },

    onProfileResponse(profile) {
        const themed = [profile.user_profile, profile.guild_member_profile].filter(themeProfile).length;
        if (!themed) return;
        // Phoenix only shows theme colors on the profiles of Nitro users.
        profile.premium_type = NITRO;
        if (profile.user) profile.user.premium_type = NITRO;
        return profile;
    },

    settingsAboutComponent(): Equicord.UiNode {
        const [primary, accent] = picked ?? ownColors();
        return {
            type: "stack",
            gap: 8,
            children: [
                { type: "heading", title: "Usage", description: "After enabling this plugin, you will see custom colors in the profiles of other people using compatible plugins." },
                { type: "text", weight: 600, text: "To set your own profile theme colors:" },
                { type: "text", text: "\u2014 Use the color pickers below to choose your colors\n\u2014 Click the \"Copy 3y3\" button\n\u2014 Paste the invisible text anywhere in your bio" },
                { type: "divider" },
                { type: "text", weight: 600, text: "Primary" },
                { type: "color", id: "fake-theme-primary", value: hex(primary), action: "primary" },
                { type: "text", weight: 600, text: "Accent" },
                { type: "color", id: "fake-theme-accent", value: hex(accent), action: "accent" },
                { type: "row", children: [{ type: "button", id: "fake-theme-copy", label: "Copy 3y3", variant: "primary", size: "small", action: "copy" }] },
            ],
        };
    },

    onAboutAction(action, value) {
        const colors = picked ?? ownColors();
        if (action === "copy") {
            if (copyToClipboard?.(encode(colors))) showToast?.("Copied 3y3 to clipboard!", "success");
            return;
        }
        const color = /^#([0-9a-f]{6})$/i.exec(value ?? "")?.[1];
        if (!color) return;
        picked = action === "primary" ? [parseInt(color, 16), colors[1]] : [colors[0], parseInt(color, 16)];
    },
});
