import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { setMentionAvatars } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const apply = (): void => setMentionAvatars?.({ showAtSymbol: settings.store.showAtSymbol });

const settings = definePluginSettings({
    showAtSymbol: {
        displayName: "Show @ Symbol",
        type: OptionType.BOOLEAN,
        description: "Whether the the @ symbol should be displayed on user mentions",
        default: true,
        onChange: apply,
    },
});

definePlugin({
    name: "MentionAvatars",
    description: "Shows user avatars and role icons inside mentions",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Ven, Devs.SerStars],
    isVencord: true,
    settings,

    start: apply,
    stop() {
        setMentionAvatars?.(null);
    },
});
