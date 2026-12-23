import { RestAPI } from "@api/RestAPI";
import { openModal } from "@utils/modal";

export async function openInviteModal(code: string): Promise<boolean> {
    if (!/^[a-zA-Z0-9_-]+$/.test(code)) throw new Error("Invalid invite code.");
    const url = `/invites/${code}`;
    const { body } = await RestAPI.get<{ guild?: { name: string; }; }>({ url });
    const name = body?.guild?.name;
    if (!name) throw new Error("Invalid server invite.");

    return new Promise((resolve, reject) => {
        let pending = false;
        const modal = openModal({
            title: "Server invite",
            size: "sm",
            body: { type: "text", text: `You've been invited to join ${name}.` },
            footer: [
                { label: "Cancel", action: "cancel", variant: "secondary" },
                { label: "Accept Invite", action: "accept", variant: "primary" },
            ],
            onAction(action) {
                if (pending) return;
                pending = true;
                modal.close();
                if (action === "accept") {
                    RestAPI.post({ url, body: {} }).then(() => resolve(true), reject);
                } else {
                    resolve(false);
                }
            },
            onClose() {
                if (!pending) resolve(false);
            },
        });
        if (!modal.native) reject(new Error("Could not open the invite."));
    });
}

export function insertTextIntoChatInputBox(text: string) {
    equicord.composer.insertText(text);
}

const SCOPES: Record<string, string> = {
    identify: "Access your username, avatar and banner",
    guilds: "Know what servers you're in",
    email: "Access your email address",
    connections: "Access your third-party connections",
};

interface OAuth2Options {
    clientId: string;
    redirectUri: string;
    scopes: readonly string[];
}

/** Asks like Discord's own authorize modal. Resolves to the redirect with the code in it, or null when declined. */
export async function openOAuth2Modal({ clientId, redirectUri, scopes }: OAuth2Options): Promise<string | null> {
    const request = {
        url: "/oauth2/authorize",
        query: { client_id: clientId, response_type: "code", redirect_uri: redirectUri, scope: scopes.join(" ") },
    };
    const { body: info } = await RestAPI.get<{ application?: { id: string; name: string; icon?: string | null; }; }>(request);
    const application = info?.application;
    if (!application?.name) throw new Error("Unknown application.");
    const icon = application.icon && `https://cdn.discordapp.com/app-icons/${application.id}/${application.icon}.png?size=128`;

    return new Promise((resolve, reject) => {
        let answered = false;
        const modal = openModal({
            title: "Authorize access",
            size: "sm",
            body: {
                type: "stack",
                gap: 12,
                children: [
                    {
                        type: "row",
                        gap: 12,
                        children: [
                            ...(icon ? [{ type: "image" as const, src: icon, size: 48, radius: 24 }] : []),
                            { type: "text", text: `${application.name} wants to access your Discord account.`, weight: 600 },
                        ],
                    },
                    { type: "text", text: "This will allow the developer to:", color: "muted" },
                    ...scopes.map((scope): Equicord.UiNode => ({ type: "text", text: `\u2022 ${SCOPES[scope] ?? scope}` })),
                    { type: "text", text: `Once you authorize, you will be redirected to ${new URL(redirectUri).origin}.`, size: 12, color: "muted" },
                ],
            },
            footer: [
                { label: "Cancel", action: "cancel", variant: "secondary" },
                { label: "Authorize", action: "authorize", variant: "primary" },
            ],
            onAction(action) {
                if (answered) return;
                answered = true;
                modal.close();
                if (action !== "authorize") {
                    resolve(null);
                    return;
                }
                RestAPI.post<{ location?: string; }>({ ...request, body: { permissions: "0", authorize: true, integration_type: 0 } })
                    .then(({ body }) => {
                        if (body?.location) resolve(body.location);
                        else reject(new Error("Discord sent no redirect."));
                    }, reject);
            },
            onClose() {
                if (!answered) resolve(null);
            },
        });
        if (!modal.native) reject(new Error("Could not open the authorize modal."));
    });
}

/** The Nitro tier of the account, also while FakeNitro makes the client take it for Nitro. */
export function realPremiumType(user: any): number {
    return Number(user?.real_premium_type ?? user?.premium_type ?? 0);
}
