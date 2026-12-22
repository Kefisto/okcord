import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { setRoleColors } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

function apply(): void {
    const { chatMentions, memberList, colorChatMessages, messageSaturation } = settings.store;
    setRoleColors?.({ chatMentions, memberList, messageText: colorChatMessages ? messageSaturation : 0 });
}

const settings = definePluginSettings({
    chatMentions: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show role colors in chat mentions (including in the message box)",
        onChange: apply,
    },
    memberList: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show role colors in member list role headers",
        onChange: apply,
    },
    voiceUsers: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show role colors in the voice chat user list",
        // Phoenix builds these names with the color baked in.
        hidden: true,
    },
    reactorsList: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show role colors in the reactors list",
        // Phoenix builds these names with the color baked in.
        hidden: true,
    },
    pollResults: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show role colors in the poll results",
        // Phoenix builds these names with the color baked in.
        hidden: true,
    },
    colorChatMessages: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Color chat messages based on the author's role color",
        onChange: apply,
    },
    messageSaturation: {
        type: OptionType.SLIDER,
        description: "Intensity of message coloring.",
        markers: [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100],
        default: 30,
        onChange: apply,
    },
});

definePlugin({
    name: "RoleColorEverywhere",
    description: "Adds the top role color anywhere possible",
    tags: ["Roles", "Appearance"],
    authors: [Devs.KingFish, Devs.lewisakura, Devs.AutumnVN, Devs.Kyuuhachi, Devs.jamesbt365],
    isVencord: true,
    settings,

    start: apply,

    stop() {
        setRoleColors?.({});
    },
});
