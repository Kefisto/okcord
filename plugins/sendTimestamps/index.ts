import { addChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { insertTextIntoChatInputBox } from "@utils/discord";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    replaceMessageContents: {
        type: OptionType.BOOLEAN,
        description: "Replace timestamps in message contents",
        default: true,
    },
});

let removeBtn: (() => void) | null = null;

const FORMATS = ["R", "t", "T", "d", "s", "S", "D", "f", "F"] as const;

const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEKDAYS = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];

interface PickerState {
    /** Unset until something is picked, which means now, as in an empty date field. */
    date?: Date;
    /** The first day of the month the calendar shows. */
    month: Date;
    format: string;
}

function formatTimestamp({ date }: PickerState, format: string): string {
    return `<t:${Math.round((date?.getTime() ?? Date.now()) / 1000)}:${format}>`;
}

function calendar({ date, month }: PickerState): Equicord.UiNode {
    const shown = date ?? new Date();
    const length = new Date(month.getFullYear(), month.getMonth() + 1, 0).getDate();
    const cells: (number | undefined)[] = [...Array<undefined>(month.getDay()), ...Array.from({ length }, (_, i) => i + 1)];
    while (cells.length % 7) cells.push(undefined);
    const isShownMonth = shown.getFullYear() === month.getFullYear() && shown.getMonth() === month.getMonth();
    const cell = (text: string, day?: number): Equicord.UiNode => ({
        type: "row",
        width: 48,
        height: 28,
        justify: "center",
        radius: 6,
        ...(day ? { action: `day:${day}` } : {}),
        ...(day && isShownMonth && day === shown.getDate() ? { background: "brand" } : {}),
        children: [{ type: "text", text, size: 13, color: day ? "text" : "muted" }],
    });
    const weeks: Equicord.UiNode[] = [];
    for (let i = 0; i < cells.length; i += 7) {
        weeks.push({ type: "row", gap: 2, children: cells.slice(i, i + 7).map(day => cell(day ? String(day) : " ", day)) });
    }
    const step = (id: string, icon: string, tooltip: string, by: number): Equicord.UiNode =>
        ({ type: "button", id: `timestamp-${id}`, label: "", icon, tooltip, size: "small", action: `month:${by}` });
    return {
        type: "stack",
        gap: 2,
        align: "center",
        children: [
            {
                type: "row",
                gap: 8,
                children: [
                    step("last-year", "icons/DoubleChevronSmallLeft.svg", "Previous year", -12),
                    step("last-month", "icons/ChevronSmallLeft.svg", "Previous month", -1),
                    { type: "row", width: 160, justify: "center", children: [{ type: "text", text: `${MONTHS[month.getMonth()]} ${month.getFullYear()}`, weight: 600 }] },
                    step("next-month", "icons/ChevronSmallRight.svg", "Next month", 1),
                    step("next-year", "icons/DoubleChevronSmallRight.svg", "Next year", 12),
                ],
            },
            { type: "row", gap: 2, children: WEEKDAYS.map(day => cell(day)) },
            ...weeks,
        ],
    };
}

function numberSelect(id: string, value: number, count: number): Equicord.UiNode {
    const options = Array.from({ length: count }, (_, i) => ({ label: String(i).padStart(2, "0"), value: String(i) }));
    return { type: "stack", width: 96, children: [{ type: "select", id: `timestamp-${id}`, value: String(value), options, action: id }] };
}

function pickerBody(state: PickerState): Equicord.UiNode {
    const shown = state.date ?? new Date();
    return {
        type: "stack",
        gap: 12,
        children: [
            calendar(state),
            {
                type: "row",
                gap: 8,
                justify: "center",
                children: [
                    { type: "text", text: "Time", weight: 600 },
                    numberSelect("hours", shown.getHours(), 24),
                    { type: "text", text: ":" },
                    numberSelect("minutes", shown.getMinutes(), 60),
                    { type: "button", id: "timestamp-now", label: "Now", variant: "secondary", size: "small", action: "now" },
                ],
            },
            { type: "heading", title: "Format" },
            {
                type: "row",
                gap: 8,
                wrap: true,
                children: FORMATS.map(f => ({
                    type: "row" as const,
                    width: 196,
                    justify: "center" as const,
                    paddingX: 12,
                    paddingY: 8,
                    radius: 8,
                    background: f === state.format ? "brand" : "active",
                    action: `format:${f}`,
                    children: [{ type: "markdown" as const, text: formatTimestamp(state, f), size: 13, weight: 500 }],
                })),
            },
            {
                type: "row",
                gap: 6,
                children: [
                    { type: "text", text: "Raw Markdown:", size: 15, weight: 700 },
                    { type: "code", text: formatTimestamp(state, state.format) },
                ],
            },
        ],
    };
}

function pick(state: PickerState, action: string, value?: string) {
    const [kind, argument] = action.split(":");
    const next = new Date(state.date ?? Date.now());
    if (kind === "format") state.format = argument;
    else if (kind === "month") state.month = new Date(state.month.getFullYear(), state.month.getMonth() + Number(argument), 1);
    else if (kind === "now") {
        state.date = undefined;
        const now = new Date();
        state.month = new Date(now.getFullYear(), now.getMonth(), 1);
    } else {
        if (kind === "day") next.setFullYear(state.month.getFullYear(), state.month.getMonth(), Number(argument));
        else if (kind === "hours") next.setHours(Number(value));
        else if (kind === "minutes") next.setMinutes(Number(value));
        else return;
        next.setSeconds(0, 0);
        state.date = next;
    }
}

function parseTime(time: string) {
    const cleanTime = time.slice(1, -1).replace(/(\d)(AM|PM)$/i, "$1 $2");

    const date = new Date(`${new Date().toDateString()} ${cleanTime}`);
    if (Number.isNaN(date.getTime())) return time;

    // tomorrow can be 23 or 25 hours away across dst changes
    if (Date.now() > date.getTime()) date.setDate(date.getDate() + 1);

    return `<t:${Math.round(date.getTime() / 1000)}:t>`;
}

definePlugin({
    name: "SendTimestamps",
    description: "Send timestamps easily via chat box button & text shortcuts. Read the extended description!",
    authors: [Devs.Ven, Devs.Tyler, Devs.Grzesiek11],
    isVencord: true,
    tags: ["Chat", "Commands"],
    settings,

    settingsAboutComponent() {
        const samples = ["12:00", "3:51", "17:59", "24:00", "12:00 AM", "0:13PM"].map(time => `\`${time}\``);
        return {
            type: "stack",
            gap: 4,
            children: [
                { type: "text", text: "To quickly send send time only timestamps, include timestamps formatted as `HH:MM` (including the backticks!) in your message" },
                { type: "text", text: "See below for examples. If you need anything more specific, use the Date button in the chat bar!" },
                { type: "text", text: "Examples:" },
                ...samples.map((sample): Equicord.UiNode => ({ type: "markdown", text: `${sample} \u2192 ${parseTime(sample)}` })),
            ],
        };
    },

    start() {
        removeBtn = addChatBarButton("send-timestamp", {
            chat: "any",
            icon: "icons/Calendar.svg",
            tooltip: "Insert Timestamp",
            onClick() {
                const now = new Date();
                const state: PickerState = { month: new Date(now.getFullYear(), now.getMonth(), 1), format: "f" };
                const modal = openModal({
                    title: "Timestamp Picker",
                    body: pickerBody(state),
                    footer: [
                        { id: "timestamp-copy", label: "Copy", variant: "secondary", action: "copy" },
                        { id: "timestamp-insert", label: "Insert", variant: "primary", action: "insert" },
                    ],
                    onAction(action, value) {
                        const formatted = formatTimestamp(state, state.format);
                        if (action === "copy") {
                            if (copyToClipboard?.(formatted)) showToast?.("Copied to clipboard!", "success");
                            return;
                        }
                        if (action === "insert") {
                            insertTextIntoChatInputBox(formatted + " ");
                            modal.close();
                            return;
                        }
                        pick(state, action, value);
                        modal.update({ body: pickerBody(state) });
                    },
                });
            },
        });
    },

    stop() {
        removeBtn?.();
        removeBtn = null;
    },

    onBeforeMessageSend(_, msg) {
        if (settings.store.replaceMessageContents) {
            msg.content = msg.content.replace(/`\d{1,2}:\d{2} ?(?:AM|PM)?`/gi, parseTime);
        }
    },
});
