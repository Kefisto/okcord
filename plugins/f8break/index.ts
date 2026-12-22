import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "F8Break",
    description: "Pause the client when you press F8 with DevTools (+ breakpoints) open. Does nothing in Phoenix, which has no JavaScript to pause.",
    tags: ["Developers", "Shortcuts"],
    authors: [Devs.lewisakura],
    isVencord: true,
});
