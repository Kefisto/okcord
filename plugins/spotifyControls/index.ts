import { isPluginEnabled } from "@api/PluginManager";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { UserStore, WindowStore } from "@api/Stores";
import { spotifyPlayer } from "@api/UI";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { openModal } from "@utils/modal";
import { openExternal, setSpotifyPlayer, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const PLAYER = "https://api.spotify.com/v1/me/player";
const CARD = "player";
const PLAYING_POLL = 5_000;
const IDLE_POLL = 30_000;
const HIDE_AFTER = 5 * 60_000;
const TOKEN_COOLDOWN = 60_000;
const RESTART_AFTER = 3_000;

type Repeat = "off" | "track" | "context";

interface Named {
    id: string | null;
    name: string;
}

interface Track extends Named {
    duration_ms: number;
    is_local?: boolean;
    artists?: Named[];
    album?: Named & { images: { url: string; width: number; height: number; }[]; };
    /** Only podcast episodes have these. */
    show?: Named & { images: { url: string; width: number; height: number; }[]; };
    images?: { url: string; width: number; height: number; }[];
}

interface Player {
    device?: { id: string | null; is_active: boolean; volume_percent: number | null; };
    is_playing: boolean;
    progress_ms: number | null;
    repeat_state: Repeat;
    shuffle_state: boolean;
    item: Track | null;
}

const settings = definePluginSettings({
    hoverControls: {
        description: "Show controls on hover",
        type: OptionType.BOOLEAN,
        default: false,
    },
    useSpotifyUris: {
        type: OptionType.BOOLEAN,
        description: "Open Spotify URIs instead of Spotify URLs. Will only work if you have Spotify installed and might not work on all platforms",
        default: false,
    },
    previousButtonRestartsTrack: {
        type: OptionType.BOOLEAN,
        description: "Restart currently playing track when pressing the previous button if playtime is >3s",
        default: true,
    },
});

let running = false;
let connectionId: string | null | undefined;
let accessToken: string | null = null;
let tokenAt = 0;
let player: Player | null = null;
let updatedAt = 0;
let pausedAt = 0;
let timer: number | undefined;
/** Counts account changes and stops, so an answer that comes too late is dropped. */
let session = 0;

function forget(): void {
    session++;
    connectionId = undefined;
    accessToken = null;
    tokenAt = 0;
    player = null;
    pausedAt = 0;
    setSpotifyPlayer?.(null);
}

/** The Spotify token Discord keeps for your connected account. */
async function getToken(): Promise<string | null> {
    if (accessToken) return accessToken;
    if (Date.now() - tokenAt < TOKEN_COOLDOWN) return null;
    tokenAt = Date.now();
    const current = session;
    if (connectionId === undefined) {
        const { body } = await RestAPI.get<{ type: string; id: string; revoked?: boolean; }[]>({ url: "/users/@me/connections" });
        if (current !== session) return null;
        connectionId = body.find(({ type, revoked }) => type === "spotify" && !revoked)?.id ?? null;
    }
    if (connectionId === null) return null;
    const { body } = await RestAPI.get<{ access_token: string; }>({ url: `/users/@me/connections/spotify/${encodeURIComponent(connectionId)}/access-token` });
    if (current !== session) return null;
    return accessToken = body.access_token;
}

async function request(method: "GET" | "PUT" | "POST", route: string, query: Record<string, string | number | boolean> = {}) {
    const token = await getToken();
    if (!token) return null;
    if (method !== "GET" && player?.device?.is_active && player.device.id) query.device_id = player.device.id;
    const search = Object.entries(query).map(([key, value]) => `${key}=${encodeURIComponent(value)}`).join("&");
    const response = await fetch(`${PLAYER}${route}${search && `?${search}`}`, {
        method,
        headers: { Authorization: `Bearer ${token}` },
        // Spotify wants a length even when there is nothing to send.
        ...(method === "GET" ? {} : { body: "" }),
    });
    if (response.status === 401) accessToken = null;
    return response;
}

const picture = (track: Track) => (track.album?.images ?? track.show?.images ?? track.images)?.[0]?.url;
const position = () => (player?.progress_ms ?? 0) + (player?.is_playing ? Date.now() - updatedAt : 0);

function show(): void {
    const track = player?.item;
    if (!player || !track || !player.device?.is_active || pausedAt && Date.now() - pausedAt > HIDE_AFTER) {
        setSpotifyPlayer?.(null);
        return;
    }
    setSpotifyPlayer?.({
        id: track.id ?? track.name,
        name: track.name,
        artist: track.artists?.map(({ name }) => name).filter(Boolean).join(", ") ?? "",
        album: track.album?.name ?? track.show?.name,
        artwork: picture(track),
        isPlaying: player.is_playing,
        positionMs: Math.min(position(), track.duration_ms),
        durationMs: track.duration_ms,
        shuffling: player.shuffle_state,
        repeating: player.repeat_state !== "off",
        repeatsTrack: player.repeat_state === "track",
    });
}

function setPlayer(next: Player | null): void {
    player = next;
    updatedAt = Date.now();
    if (!next || next.is_playing) pausedAt = 0;
    else pausedAt ||= updatedAt;
    show();
}

async function refresh(): Promise<void> {
    const current = session;
    try {
        const response = await request("GET", "", { additional_types: "track,episode" });
        if (current !== session || !response) return;
        if (response.status === 200) setPlayer(await response.json<Player>());
        else if (response.status === 204) setPlayer(null);
    } catch {
        log.warn("Could not ask Spotify what is playing");
    }
}

function poll(delay: number): void {
    clearTimeout(timer);
    if (!running) return;
    const mine = timer = setTimeout(async () => {
        await refresh();
        // Something else may have asked for an earlier look meanwhile.
        if (timer === mine) poll(player?.is_playing && WindowStore.isFocused() ? PLAYING_POLL : IDLE_POLL);
    }, delay);
}

async function control(method: "PUT" | "POST", route: string, query?: Record<string, string | number | boolean>, expected?: Partial<Player>): Promise<void> {
    if (expected && player) setPlayer({ ...player, progress_ms: position(), ...expected });
    try {
        const response = await request(method, route, query);
        if (response?.status === 403) showToast?.("Spotify did not allow that. Controlling playback needs Spotify Premium.", "danger");
        else if (!response?.ok) showToast?.("Spotify did not answer.", "danger");
    } catch {
        showToast?.("Spotify did not answer.", "danger");
    }
    poll(500);
}

function open(path: string): void {
    openExternal?.(settings.store.useSpotifyUris || isPluginEnabled("OpenInApp")
        ? `spotify${path.replaceAll("/", ":")}`
        : `https://open.spotify.com${path}`);
}

function copy(text: string): void {
    if (copyToClipboard?.(text)) showToast?.("Copied to clipboard!", "success");
}

const linkItems = (type: string, { name }: Named, path: string): Equicord.UiMenuItem[] => [
    { id: `copy-name-${path}`, label: `Copy ${type} Name`, action: () => copy(name) },
    { id: `copy-link-${path}`, label: `Copy ${type} Link`, action: () => copy(`https://open.spotify.com${path}`) },
    { id: `open-${path}`, label: `Open ${type} in Spotify`, action: () => open(path) },
];

function viewCover(track: Track): void {
    const src = picture(track);
    if (!src) return;
    openModal({ title: track.album?.name ?? track.name, size: "md", body: { type: "image", src, width: 440, height: 440, radius: 8 } });
}

function openVolume(): void {
    const body = (): Equicord.UiNode => ({
        type: "slider",
        id: "spotify-volume",
        value: player?.device?.volume_percent ?? 0,
        markers: [0, 25, 50, 75, 100],
        stickToMarkers: false,
        action: "volume",
    });
    const modal = openModal({
        title: "Spotify Volume",
        size: "sm",
        body: body(),
        onAction(action, value) {
            const volume = Math.round(Number(value));
            if (action !== "volume" || !player?.device || !(volume >= 0 && volume <= 100)) return;
            const device = { ...player.device, volume_percent: volume };
            void control("PUT", "/volume", { volume_percent: volume }, { device });
            modal.update({ body: body() });
        },
    });
}

const album = (track: Track) => track.album?.id ? { ...track.album, path: `/album/${track.album.id}` } : track.show?.id ? { ...track.show, path: `/show/${track.show.id}` } : null;
const song = (track: Track) => track.id && !track.is_local ? `/${track.show ? "episode" : "track"}/${track.id}` : null;
const linkedArtists = (track: Track) => track.artists?.filter(({ id }) => id) ?? [];

function menu(kind: string, track: Track): Equicord.UiMenuItem[] {
    const collection = album(track);
    const path = song(track);
    switch (kind) {
        case "cover":
            return [
                ...(collection ? [{ id: "open-album", label: "Open Album", action: () => open(collection.path) }] : []),
                ...(picture(track) ? [{ id: "view-cover", label: "View Album Cover", action: () => viewCover(track) }] : []),
                { id: "volume", label: `Volume: ${player?.device?.volume_percent ?? 0}%`, action: openVolume },
            ];
        case "song":
            return path ? linkItems("Song", track, path) : [];
        case "album":
            return collection ? linkItems("Album", collection, collection.path) : [];
        case "artist": {
            const artists = linkedArtists(track);
            if (artists.length === 1) return linkItems("Artist", artists[0], `/artist/${artists[0].id}`);
            return artists.flatMap(artist => [
                { id: `open-${artist.id}`, label: `Open ${artist.name} in Spotify`, action: () => open(`/artist/${artist.id}`) },
                { id: `copy-${artist.id}`, label: `Copy Link of ${artist.name}`, action: () => copy(`https://open.spotify.com/artist/${artist.id}`) },
            ]);
        }
        default:
            return [];
    }
}

function openMenu(items: Equicord.UiMenuItem[]): void {
    if (items.length) spotifyPlayer.openMenu(CARD, items);
}

const NEXT_REPEAT: Record<Repeat, Repeat> = { off: "context", context: "track", track: "off" };

function act(action: string): void {
    const track = player?.item;
    if (!player || !track) return;
    const [kind, detail] = action.split(":");
    switch (kind) {
        case "playpause":
            return void control("PUT", player.is_playing ? "/pause" : "/play", {}, { is_playing: !player.is_playing });
        case "next":
            return void control("POST", "/next");
        case "prev":
            if (settings.store.previousButtonRestartsTrack && position() > RESTART_AFTER) return void control("PUT", "/seek", { position_ms: 0 }, { progress_ms: 0 });
            return void control("POST", "/previous");
        case "shuffle":
            return void control("PUT", "/shuffle", { state: !player.shuffle_state }, { shuffle_state: !player.shuffle_state });
        case "repeat": {
            const state = NEXT_REPEAT[player.repeat_state] ?? "off";
            return void control("PUT", "/repeat", { state }, { repeat_state: state });
        }
        case "seek": {
            const at = Math.round(Math.min(Math.max(Number(detail), 0), 1) * track.duration_ms);
            if (Number.isFinite(at)) void control("PUT", "/seek", { position_ms: at }, { progress_ms: at });
            return;
        }
        case "menu":
            return openMenu(menu(detail, track));
        case "open":
            return viewCover(track);
        case "song": {
            const path = song(track);
            if (path) open(path);
            return;
        }
        case "album": {
            const collection = album(track);
            if (collection) open(collection.path);
            return;
        }
        case "artist": {
            const artists = linkedArtists(track);
            if (artists.length === 1) open(`/artist/${artists[0].id}`);
            else openMenu(menu("artist", track));
        }
    }
}

const isSpotify = (activity: any) => activity?.type === 2 && typeof activity.party?.id === "string" && activity.party.id.startsWith("spotify:");

definePlugin({
    name: "SpotifyControls",
    description: "Adds a Spotify player above the account panel",
    tags: ["Media", "Activity"],
    authors: [Devs.Ven, Devs.afn, Devs.KraXen72, Devs.Av32000, Devs.nin0dev],
    isVencord: true,
    settings,

    start() {
        running = true;
        spotifyPlayer.add(CARD, { label: "Spotify" });
        if (UserStore.getCurrentUser()) poll(0);
    },

    stop() {
        running = false;
        clearTimeout(timer);
        forget();
    },

    gateway: {
        READY() {
            forget();
            poll(1000);
        },
        USER_CONNECTIONS_UPDATE() {
            forget();
            poll(1000);
        },
        // Your own Spotify status changes with every song.
        SESSIONS_REPLACE(sessions) {
            if (Array.isArray(sessions) && sessions.some(({ activities }) => activities?.some(isSpotify))) poll(500);
        },
        "equicord:spotify-controls"({ action }) {
            if (typeof action === "string") act(action);
        },
    },
});
