import { RestAPI } from "@api/RestAPI";

export interface SpotifyNamed {
    id: string | null;
    name: string;
}

export interface SpotifyItem extends SpotifyNamed {
    artists?: SpotifyNamed[];
    album?: SpotifyNamed;
}

/** The id of your connected Spotify account, null when there is none. */
export async function spotifyConnection(): Promise<string | null> {
    const { body } = await RestAPI.get<{ type: string; id: string; revoked?: boolean; }[]>({ url: "/users/@me/connections" });
    return body.find(({ type, revoked }) => type === "spotify" && !revoked)?.id ?? null;
}

/** The Spotify token Discord keeps for a connected account. */
export async function spotifyToken(connectionId: string): Promise<string> {
    const { body } = await RestAPI.get<{ access_token: string; }>({ url: `/users/@me/connections/spotify/${encodeURIComponent(connectionId)}/access-token` });
    return body.access_token;
}

/** What your connected account plays, null when nothing does or no account is connected. */
export async function playedOnSpotify(): Promise<SpotifyItem | null> {
    const connection = await spotifyConnection();
    if (connection === null) return null;
    const response = await fetch("https://api.spotify.com/v1/me/player", {
        headers: { Authorization: `Bearer ${await spotifyToken(connection)}` },
    });
    if (response.status !== 200) return null;
    const player = await response.json<{ device?: { is_active: boolean; }; item: SpotifyItem | null; }>();
    return player.device?.is_active ? player.item : null;
}
