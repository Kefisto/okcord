import { getUserSetting } from "@api/UserSettings";

const TWELVE_HOURS = /^en-US|^hi|^ko/;
const DAY = 86_400_000;

function usesTwelveHours(): boolean {
    // 0 follows the language.
    const cycle = getUserSetting<number>("appearance", "timestampHourCycle")?.getSetting();
    if (cycle === 1 || cycle === 2) return cycle === 1;
    return TWELVE_HOURS.test(getUserSetting<string>("localization", "locale")?.getSetting() ?? "en-US");
}

export function isSameDay(a: number, b: number): boolean {
    return new Date(a).toDateString() === new Date(b).toDateString();
}

/** Discord's "LT", such as 3:07 PM or 15:07. */
export function formatTime(timestamp: number): string {
    return new Intl.DateTimeFormat("en-US", { hour: "numeric", minute: "2-digit", hour12: usesTwelveHours() }).format(new Date(timestamp));
}

/** The day in words when it is today or yesterday, with the time. */
export function formatCalendar(timestamp: number, now = Date.now()): string {
    const time = formatTime(timestamp);
    if (isSameDay(timestamp, now)) return `Today at ${time}`;
    if (isSameDay(timestamp, now - DAY)) return `Yesterday at ${time}`;
    return `${new Intl.DateTimeFormat("en-US", { year: "numeric", month: "2-digit", day: "2-digit" }).format(new Date(timestamp))} ${time}`;
}
