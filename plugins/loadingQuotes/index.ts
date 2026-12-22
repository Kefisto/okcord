import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

// Phoenix picks its quote before plugins run, patches/loading_quotes.rs reads these settings and quotes.txt.
const settings = definePluginSettings({
    enablePluginPresetQuotes: {
        description: "Enable the quotes preset by this plugin",
        type: OptionType.BOOLEAN,
        default: true,
    },
    enableDiscordPresetQuotes: {
        description: "Enable Discord's preset quotes",
        type: OptionType.BOOLEAN,
        default: false,
    },
    additionalQuotes: {
        description: "Additional custom quotes to possibly appear, separated by the below delimiter",
        type: OptionType.STRING,
        default: "",
        multiline: true,
    },
    additionalQuotesDelimiter: {
        description: "Delimiter for additional quotes",
        type: OptionType.STRING,
        default: "|",
    },
});

definePlugin({
    name: "LoadingQuotes",
    description: "Replace Discords loading quotes",
    tags: ["Appearance", "Fun", "Customisation"],
    authors: [Devs.Ven, Devs.KraXen72, Devs.UlyssesZhan],
    isVencord: true,
    settings,
});
