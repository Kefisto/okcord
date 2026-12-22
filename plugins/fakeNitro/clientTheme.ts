import * as DataStore from "@api/DataStore";
import { fromBase64, message, take, toBase64 } from "@utils/proto";

// Discord only keeps a Nitro theme in the account settings of a Nitro user. So the theme stays here: it is taken out of
// the settings Phoenix saves and put back into the ones it reads. The settings are Discord's PreloadedUserSettings
// protobuf, everything but the theme is copied as it is.
const APPEARANCE = 13;
const CLIENT_THEME = 3;
const KEY = "FakeNitro_ClientThemes";

let themes: Record<string, string> = {};

export async function loadThemes(): Promise<void> {
    themes = await DataStore.get<Record<string, string>>(KEY) ?? {};
}

function remember(userId: string, theme: string | null): void {
    if ((themes[userId] ?? null) === theme) return;
    if (theme) themes[userId] = theme;
    else delete themes[userId];
    void DataStore.set(KEY, themes);
}

/** Settings on their way to Discord without the theme, or null when they can go as they are. */
export function keepTheme(userId: string, settings: string): string | null {
    try {
        const outer = take(fromBase64(settings), APPEARANCE);
        if (!outer.found) return null;
        const { found: theme, rest } = take(outer.found, CLIENT_THEME);
        remember(userId, theme?.length ? toBase64(theme) : null);
        return theme?.length ? toBase64([...outer.rest, ...message(APPEARANCE, rest)]) : null;
    } catch {
        return null;
    }
}

/** Settings from Discord with the kept theme, or null when nothing changes. Partial ones without the appearance say nothing about it. */
export function restoreTheme(userId: string, settings: string, partial: boolean): string | null {
    const theme = themes[userId];
    if (!theme) return null;
    try {
        const outer = take(fromBase64(settings), APPEARANCE);
        if (!outer.found && partial) return null;
        const { rest } = take(outer.found ?? [], CLIENT_THEME);
        const appearance = [...rest, ...message(CLIENT_THEME, Array.from(fromBase64(theme)))];
        return toBase64([...outer.rest, ...message(APPEARANCE, appearance)]);
    } catch {
        return null;
    }
}
