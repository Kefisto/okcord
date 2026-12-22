import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { RelationshipStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal, showAlert } from "@utils/modal";
import { openUserProfile } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface Affinity {
    userId: string;
    score: number;
}

const settings = definePluginSettings({
    sortByAffinity: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Whether to sort implicit relationships by their affinity to you.",
    },
});

function readAffinity(row: Record<string, any>, index: number): Affinity | null {
    const userId = String(row?.user_id ?? row?.other_user_id ?? "");
    // Discord lists the strongest first when it sends no score.
    const score = Number(row?.affinity ?? row?.communication_rank ?? -index);
    return /^\d{17,20}$/.test(userId) ? { userId, score: Number.isFinite(score) ? score : -index } : null;
}

function userName(user: Record<string, any>): string {
    return String(user.global_name || user.username || user.id);
}

/** People you have an affinity for and no relationship with. Those Discord has not loaded are left out, as in Vencord. */
async function openImplicitRelationships(): Promise<void> {
    let rows: Record<string, any>[];
    try {
        const { body } = await RestAPI.get<{ user_affinities?: Record<string, any>[]; }>({ url: "/users/@me/affinities/users" });
        rows = Array.isArray(body?.user_affinities) ? body.user_affinities : [];
    } catch {
        showAlert("Implicit Relationships", "Your affinities could not be loaded.");
        return;
    }
    const me = String(UserStore.getCurrentUser()?.id ?? "");
    const implicit = rows
        .map(readAffinity)
        .filter((entry): entry is Affinity => entry !== null && entry.userId !== me && !RelationshipStore.getRelationship(entry.userId)?.type);
    const known = implicit
        .map(({ userId, score }) => ({ user: UserStore.getUser(userId), score }))
        .filter((entry): entry is { user: Record<string, any>; score: number; } => entry.user != null);
    if (settings.store.sortByAffinity) known.sort((a, b) => b.score - a.score);
    else known.sort((a, b) => userName(a.user).localeCompare(userName(b.user)));

    const missing = implicit.length - known.length;
    openModal({
        title: `Implicit — ${known.length}`,
        size: "md",
        body: {
            type: "stack",
            gap: 4,
            children: [
                ...known.map(({ user }) => ({
                    type: "row",
                    gap: 10,
                    align: "center",
                    paddingX: 8,
                    paddingY: 6,
                    radius: 6,
                    hover: true,
                    ...(openUserProfile ? { action: `profile:${user.id}` } : {}),
                    children: [
                        { type: "avatar", userId: String(user.id), name: userName(user), size: 32 },
                        {
                            type: "stack",
                            gap: 2,
                            children: [
                                { type: "text", text: userName(user), weight: 600 },
                                { type: "text", text: String(user.username ?? user.id), size: 12, color: "muted" },
                            ],
                        },
                    ],
                } as Equicord.UiNode)),
                ...(known.length ? [] : [{ type: "text", text: "Nobody to show.", color: "muted" } as Equicord.UiNode]),
                ...(missing > 0 ? [{ type: "text", text: `${missing} more ${missing === 1 ? "person is" : "people are"} not loaded in Discord yet.`, size: 12, color: "muted" } as Equicord.UiNode] : []),
            ],
        },
        onAction(action) {
            if (action.startsWith("profile:")) void openUserProfile?.(action.slice(8));
        },
    });
}

definePlugin({
    name: "ImplicitRelationships",
    description: "Shows your implicit relationships in the Friends tab.",
    tags: ["Friends", "Servers"],
    authors: [Devs.Dolfies],
    isVencord: true,
    settings,

    toolboxActions: {
        "Implicit Relationships": () => void openImplicitRelationships(),
    },

    /** Phoenix's Friends page has no room for another tab, so the list opens from the title bar while no channel is open. */
    headerBarButton: {
        icon: "icons/Friends.svg",
        render: () => SelectedChannelStore.getChannelId() ? null : {
            icon: "icons/Friends.svg",
            label: "Implicit",
            tooltip: "Implicit Relationships",
            onClick() {
                void openImplicitRelationships();
            },
        },
    },
});
