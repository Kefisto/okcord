import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "NoDevtoolsWarning",
    description: "Disables the 'HOLD UP' banner in the console. As a side effect, also prevents Discord from hiding your token, which prevents random logouts. Does nothing in Phoenix, which has no browser console.",
    tags: ["Developers", "Console"],
    authors: [Devs.Ven],
    isVencord: true,
});
