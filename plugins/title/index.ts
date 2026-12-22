import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    title: {
        type: OptionType.STRING,
        default: "Okcord",
        description: "Window title prefix",
    },
});

definePlugin({
    name: "Title",
    description: "Replaces the window title prefix",
    tags: ["Customisation"],
    authors: [Devs.Kyuuhachi],
    settings,
});
