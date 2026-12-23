import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { setColoredNamesWithDots, setRoleDotCopy } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    bothStyles: {
        type: OptionType.BOOLEAN,
        description: "Show both role dot and coloured names",
        default: false,
        onChange: (both: boolean) => setColoredNamesWithDots?.(both),
    },
    copyRoleColorInProfilePopout: {
        type: OptionType.BOOLEAN,
        description: "Allow click on role dot in profile popout to copy role color",
        default: false,
        onChange: copyColors,
    },
});

function copyColors(): void {
    setRoleDotCopy?.({ dots: true, profiles: settings.store.copyRoleColorInProfilePopout });
}

definePlugin({
    name: "BetterRoleDot",
    description: "Copy role colour on RoleDot (accessibility setting) click. Also allows using both RoleDot and coloured names simultaneously",
    tags: ["Roles", "Appearance"],
    authors: [Devs.Ven, Devs.AutumnVN],
    isVencord: true,
    settings,

    start() {
        setColoredNamesWithDots?.(settings.store.bothStyles);
        copyColors();
    },

    stop() {
        setColoredNamesWithDots?.(false);
        setRoleDotCopy?.({ dots: false, profiles: false });
    },
});
