import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { setIrcColors } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const apply = (): void => setIrcColors?.({ ...settings.plain });

const settings = definePluginSettings({
    lightness: {
        description: "Lightness, in %. Change if the colors are too light or too dark",
        type: OptionType.NUMBER,
        default: 70,
        min: 0,
        max: 100,
        onChange: apply,
    },
    saturation: {
        description: "Saturation, in %. Change if the colors are too vibrant or dull",
        type: OptionType.NUMBER,
        default: 100,
        min: 0,
        max: 100,
        onChange: apply,
    },
    seed: {
        description: "Changing this will shuffle everyone's username color to a new color",
        type: OptionType.STRING,
        default: "",
        onChange: apply,
    },
    memberListColors: {
        description: "Replace role colors in the member list",
        type: OptionType.BOOLEAN,
        default: true,
        onChange: apply,
    },
    applyColorOnlyToUsersWithoutColor: {
        description: "Apply colors only to users who don't have a predefined color",
        type: OptionType.BOOLEAN,
        default: false,
        onChange: apply,
    },
    applyColorOnlyInDms: {
        displayName: "Apply Color Only In DMs",
        description: "Apply colors only in direct messages; do not apply colors in servers.",
        type: OptionType.BOOLEAN,
        default: false,
        onChange: apply,
    },
});

definePlugin({
    name: "IrcColors",
    description: "Makes username colors in chat unique, like in IRC clients",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Grzesiek11, Devs.jamesbt365],
    isVencord: true,
    settings,

    start: apply,

    stop() {
        setIrcColors?.(null);
    },
});
