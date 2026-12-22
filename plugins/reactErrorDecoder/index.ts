import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "ReactErrorDecoder",
    description: 'Replaces "Minified React Error" with the actual error. Does nothing in Phoenix, which does not use React.',
    tags: ["Developers"],
    authors: [Devs.Cyn, Devs.maisymoe],
    isVencord: true,
});
