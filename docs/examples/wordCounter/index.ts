import { definePluginSettings } from "@api/Settings";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

import { countWords } from "./count";

const settings = definePluginSettings({
    limit: {
        type: OptionType.SLIDER,
        description: "Say so when a message has more words than this.",
        markers: [5, 50, 100, 200, 500],
        default: 100,
    },
});

export default definePlugin({
    name: "WordCounter",
    description: "Adds /words and tells you when a message you send is long. The example of the custom plugin guide.",
    authors: [{ name: "Okcord" }],
    settings,
    commands: [{
        name: "words",
        description: "Counts the words of a text",
        usage: "<text>",
        execute: ctx => ({ reply: `${countWords(ctx.rawArgs)} words` }),
    }],
    onBeforeMessageSend(_, message) {
        const words = countWords(message.content);
        if (words > settings.store.limit) showToast?.(`That message has ${words} words.`);
    },
});
