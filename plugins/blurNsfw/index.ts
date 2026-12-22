import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

// patches/blur_nsfw.rs gives the media Phoenix's own spoiler blur, so its strength is Phoenix's and a click shows it.
const settings = definePluginSettings({
    blurAmount: {
        type: OptionType.NUMBER,
        description: "0 turns the blur off. Phoenix chooses the strength",
        default: 10,
        min: 0,
    },
    blurAllChannels: {
        type: OptionType.BOOLEAN,
        description: "Blur attachments in all channels (not just NSFW)",
        default: false,
    },
    ignoredChannels: {
        type: OptionType.STRING,
        description: "List of channel IDs to not blur attachments in, separated by a space or comma",
        default: "",
        multiline: true,
    },
});

definePlugin({
    name: "BlurNSFW",
    description: "Blur attachments in NSFW channels until clicked",
    tags: ["Privacy", "Appearance"],
    authors: [Devs.Ven],
    isVencord: true,
    isModified: true,
    settings,
});
