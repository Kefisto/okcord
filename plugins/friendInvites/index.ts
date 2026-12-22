import { sendBotMessage } from "@api/Commands";
import { RestAPI } from "@api/RestAPI";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

interface FriendInvite {
    code: string;
    expires_at?: string;
    uses: number;
    max_uses: number;
}

function formatExpiry(expiresAt?: string): string {
    const ms = expiresAt ? Date.parse(expiresAt) : NaN;
    return Number.isFinite(ms) ? `<t:${Math.round(ms / 1000)}:R>` : "unknown";
}

async function createInvite(channelId: string) {
    try {
        const { body } = await RestAPI.post<FriendInvite>({ url: "/users/@me/invites", body: {} });
        sendBotMessage(channelId, {
            content: `discord.gg/${body?.code} · Expires: ${formatExpiry(body?.expires_at)} · Max uses: \`${body?.max_uses ?? "?"}\``,
        });
    } catch (err: any) {
        sendBotMessage(channelId, { content: `Failed to create friend invite: ${err?.message ?? err}` });
    }
}

async function viewInvites(channelId: string) {
    try {
        const { body } = await RestAPI.get<FriendInvite[]>({ url: "/users/@me/invites" });
        const lines = (Array.isArray(body) ? body : []).map(i =>
            `_discord.gg/${i.code}_ · Expires: ${formatExpiry(i.expires_at)} · Times used: \`${i.uses}/${i.max_uses}\``,
        );
        sendBotMessage(channelId, { content: lines.join("\n") || "You have no active friend invites!" });
    } catch (err: any) {
        sendBotMessage(channelId, { content: `Failed to load friend invites: ${err?.message ?? err}` });
    }
}

async function revokeInvites(channelId: string) {
    try {
        await RestAPI.del({ url: "/users/@me/invites" });
        sendBotMessage(channelId, { content: "All friend invites have been revoked." });
    } catch (err: any) {
        sendBotMessage(channelId, { content: `Failed to revoke friend invites: ${err?.message ?? err}` });
    }
}

// A command name cannot hold a space here, so the command list has dashes and the original text works too.
const actions: Record<string, { description: string; run(channelId: string): Promise<void>; }> = {
    "create friend invite": { description: "Generates a friend invite link.", run: createInvite },
    "view friend invites": { description: "View a list of all generated friend invites.", run: viewInvites },
    "revoke friend invites": { description: "Revokes all generated friend invites.", run: revokeInvites },
};

definePlugin({
    name: "FriendInvites",
    description: "Create and manage friend invite links via slash commands (/create friend invite, /view friend invites, /revoke friend invites).",
    authors: [Devs.afn, Devs.Dziurwa],
    isVencord: true,
    tags: ["Friends", "Commands"],

    commands: Object.entries(actions).map(([name, { description, run }]) => ({
        name: name.replaceAll(" ", "-"),
        description,
        execute(_args, { channel }) {
            void run(channel.id);
        },
    })),

    onBeforeMessageSend(channelId, message) {
        const text = String(message.content).trim().toLowerCase();
        const action = text.startsWith("/") && Object.hasOwn(actions, text.slice(1)) && actions[text.slice(1)];
        if (!action) return;
        void action.run(channelId);
        return { cancel: true };
    },
});
