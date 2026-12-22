import { Devs } from "@utils/constants";
import { getDebugInfo } from "@utils/native";
import definePlugin from "@utils/types";

// Elsewhere a middle click pastes nothing, and keeping its release from Phoenix would only break the click.
const pastes = getDebugInfo?.()?.os === "linux";

definePlugin({
    name: "NoMiddleClickPaste",
    description: "Disable Linux middle-click paste - Linux only",
    tags: ["Accessibility"],
    authors: [Devs.Darxoon],
    isVencord: true,

    gatewayBefore: {
        "equicord:mouseup": (e: Equicord.MouseEvent) => pastes && e.button === 1 ? false : undefined,
    },
});
