import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

// Phoenix saves files with its own dialog and never hands them to the browser, so there is nothing to change.
definePlugin({
    name: "DirectFileDownload",
    description: "Directly download files from Discord instead of opening them in the browser",
    authors: [Devs.imnotplayinginreallife],
    isVencord: true,
});
