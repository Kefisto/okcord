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

/** The colors in your bio, or those of your Nitro theme. */
function ownColors(): ThemeColors | undefined {
    const id = UserStore.getCurrentUser()?.id;
    const profile = id ? UserProfileStore.getUserProfile(id) : null;
    return decode(profile?.bio) ?? profile?.themeColors;
}

function copy3y3(colors: ThemeColors) {
    if (copyToClipboard?.(encode(colors))) showToast?.("Copied 3y3 to clipboard!", "success");
}

/** Black or white, whichever reads better on the color. */
function textOn(color: number): string {
    const [r, g, b] = [color >> 16, color >> 8, color].map(part => part & 255);
    return 0.299 * r + 0.587 * g + 0.114 * b >= 127.5 ? "#000000" : "#ffffff";
}

/** Phoenix has no way to draw its own profile for a preview, so this shows the two colors where a profile has them. */
function preview([primary, accent]: ThemeColors): Equicord.UiNode {
    const user = UserStore.getCurrentUser();
    return {
        type: "stack",
        width: 300,
        radius: 8,
        padding: 4,
        background: hex(primary),
        children: [
            {
                type: "stack",
                gap: 8,
                radius: 6,
                padding: 12,
                background: hex(accent),
                children: [
                    { type: "avatar", userId: user?.id, name: user?.username, size: 48 },
                    { type: "text", text: user?.global_name || user?.username || "You", size: 18, weight: 700, color: textOn(accent) },
                    { type: "text", text: user?.username ?? "", size: 13, color: textOn(accent) },
                ],
            },
        ],
    };
}

definePlugin({
    name: "FakeProfileThemes",
    description: "Allows profile theming by hiding the colors in your bio thanks to invisible 3y3 encoding",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Alyxia, Devs.Remty],
    isVencord: true,
    settings,

    start() {
        equicord.ui.profileEditor.add("copy", {
            node: { type: "button", id: "copy-3y3", label: "Copy 3y3", variant: "secondary", size: "small", action: "copy" },
            onClick() {
                const colors = picked ?? ownColors();
                if (colors) copy3y3(colors);
                else showToast?.("Pick your colors in the settings of FakeProfileThemes first.", "info");
            },
        });
    },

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
        const [primary, accent] = picked ?? ownColors() ?? [0, 0];
        return {
            type: "stack",
            gap: 8,
            children: [
                { type: "heading", title: "Usage", description: "After enabling this plugin, you will see custom colors in the profiles of other people using compatible plugins." },
                { type: "text", weight: 600, text: "To set your own profile theme colors:" },
                { type: "text", text: "\u2014 Use the color pickers below to choose your colors\n\u2014 Click the \"Copy 3y3\" button\n\u2014 Paste the invisible text anywhere in your bio\nThe profile editor has a \"Copy 3y3\" button for these colors too." },
                { type: "divider" },
                { type: "text", weight: 600, text: "Primary" },
                { type: "color", id: "fake-theme-primary", value: hex(primary), action: "primary" },
                { type: "text", weight: 600, text: "Accent" },
                { type: "color", id: "fake-theme-accent", value: hex(accent), action: "accent" },
                { type: "row", children: [{ type: "button", id: "fake-theme-copy", label: "Copy 3y3", variant: "primary", size: "small", action: "copy" }] },
                { type: "divider" },
                { type: "text", weight: 600, text: "Preview" },
                preview([primary, accent]),
            ],
        };
    },

    onAboutAction(action, value) {
        const colors: ThemeColors = picked ?? ownColors() ?? [0, 0];
        if (action === "copy") return copy3y3(colors);
        const color = /^#([0-9a-f]{6})$/i.exec(value ?? "")?.[1];
        if (!color) return;
        picked = action === "primary" ? [parseInt(color, 16), colors[1]] : [colors[0], parseInt(color, 16)];
        equicord.refreshSettingsTab();
    },
});
