import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { holdVoiceRowClicks } from "@utils/native";
import definePlugin from "@utils/types";

definePlugin({
    name: "VoiceChatDoubleClick",
    description: "Join voice chats via double click instead of single click",
    tags: ["Voice"],
    authors: [Devs.Ven, Devs.D3SOX, Devs.sadan],
    isVencord: true,

    start() {
        if (holdVoiceRowClicks) {
            holdVoiceRowClicks(true);
        } else {
            log.warn("VoiceChatDoubleClick: clicks on voice channels cannot be held on this build");
        }
    },

    stop() {
        holdVoiceRowClicks?.(false);
    },
});
