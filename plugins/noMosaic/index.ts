import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

// patches/no_mosaic.rs lays the media out. Phoenix already plays videos in the chat, so there is no inlineVideo.
definePlugin({
    name: "NoMosaic",
    description: "Removes Discord image mosaic",
    tags: ["Media", "Appearance", "Chat"],
    authors: [Devs.AutumnVN],
    isVencord: true,
});
