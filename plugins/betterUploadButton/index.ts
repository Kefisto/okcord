import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "BetterUploadButton",
    description: "Upload with a single click, open menu with Shift + click on Windows",
    tags: ["Utility", "Shortcuts"],
    authors: [Devs.fawn, Devs.Ven],
    isVencord: true,
    isModified: true,
});
