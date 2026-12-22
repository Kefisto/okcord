import { definePluginSettings } from "@api/Settings";
import { openInviteModal } from "@utils/discord";
import { openExternal, showToast } from "@utils/native";
import { OptionType } from "@utils/types";
import { Auth, authorize } from "./api";
import { openBlockModal } from "./modals";

const WEBSITE = "https://reviewdb.mantikafasi.dev";

export const settings = definePluginSettings({
    authorize: {
        type: OptionType.COMPONENT,
        render: (): Equicord.UiNode => ({ type: "button", id: "rdb-authorize", label: "Authorize with ReviewDB", variant: "primary", action: "authorize" }),
        onAction: () => void authorize(),
    },
    notifyReviews: {
        type: OptionType.BOOLEAN,
        description: "Notify about new reviews on startup",
        default: true,
    },
    showWarning: {
        type: OptionType.BOOLEAN,
        description: "Display warning to be respectful at the top of the reviews list",
        default: true,
    },
    hideTimestamps: {
        type: OptionType.BOOLEAN,
        description: "Hide timestamps on reviews",
        default: false,
    },
    hideBlockedUsers: {
        type: OptionType.BOOLEAN,
        description: "Hide reviews from blocked users",
        default: true,
    },
    buttons: {
        type: OptionType.COMPONENT,
        description: "ReviewDB quick links",
        render: (): Equicord.UiNode => ({
            type: "row",
            gap: 8,
            wrap: true,
            children: [
                { type: "button", id: "rdb-blocks", label: "Manage Blocked Users", variant: "secondary", action: "blocks" },
                { type: "button", id: "rdb-support", label: "Support ReviewDB development", variant: "positive", action: "support" },
                { type: "button", id: "rdb-site", label: "ReviewDB website", variant: "secondary", action: "website" },
                { type: "button", id: "rdb-support-server", label: "ReviewDB Support Server", variant: "secondary", action: "support-server" },
            ],
        }),
        onAction(action: string) {
            if (action === "website") {
                openExternal?.(Auth.token ? `${WEBSITE}/api/redirect?token=${encodeURIComponent(Auth.token)}` : WEBSITE);
            } else if (action === "support") {
                openExternal?.("https://github.com/sponsors/mantikafasi");
            } else if (action === "support-server") {
                openInviteModal("eWPBSbvznt").catch(() => showToast?.("Could not open the invite.", "danger"));
            } else if (action === "blocks") {
                openBlockModal();
            }
        },
    },
});
