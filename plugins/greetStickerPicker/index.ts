import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const GreetMode = { Greet: "Greet", NormalMessage: "Message" } as const;
const USER_JOIN = 7;
const MOST_STICKERS = 3;

/** Phoenix's own list for "Wave to say hi!". */
const WELCOME_STICKERS = [
    { id: "749054660769218631", label: "Wumpus" },
    { id: "751606379340365864", label: "Nelly" },
    { id: "754108890559283200", label: "Clyde" },
    { id: "781291131828699156", label: "Choco" },
    { id: "816087792291282944", label: "Doggo" },
    { id: "819128604311027752", label: "Peach" },
];

const settings = definePluginSettings({
    greetMode: {
        type: OptionType.SELECT,
        options: [
            { label: "Greet (you can only greet 3 times)", value: GreetMode.Greet, default: true },
            { label: "Normal Message (you can greet spam)", value: GreetMode.NormalMessage },
        ],
        description: "Choose the greet mode",
    },
}).withPrivateSettings<{
    multiGreetChoices?: string[];
    unholyMultiGreetEnabled?: boolean;
}>();

function choices(): string[] {
    const { multiGreetChoices } = settings.store;
    return Array.isArray(multiGreetChoices)
        ? WELCOME_STICKERS.map(({ id }) => id).filter(id => multiGreetChoices.includes(id)).slice(0, MOST_STICKERS)
        : [];
}

function greet(channelId: string, messageId: string, guildId: string | undefined, stickers: string[]): void {
    if (!stickers.length) return;
    const body = {
        sticker_ids: stickers,
        message_reference: { channel_id: channelId, message_id: messageId, ...(guildId ? { guild_id: guildId } : {}) },
    };
    const asMessage = settings.store.greetMode === GreetMode.NormalMessage || stickers.length > 1;
    void RestAPI.post({
        url: `/channels/${channelId}/${asMessage ? "messages" : "greet"}`,
        body: asMessage ? { content: "", tts: false, ...body } : body,
    }).catch(() => showToast?.("Could not send the sticker.", "danger"));
}

function multiGreet(send: (stickers: string[]) => void): Equicord.ContextMenuChildItem {
    const chosen = choices();
    return {
        id: "unholy-multi-greet",
        label: "Unholy Multi-Greet",
        children: [
            ...WELCOME_STICKERS.map(({ id, label }) => ({
                id: `multi-greet-${id}`,
                label,
                checked: chosen.includes(id),
                disabled: !chosen.includes(id) && chosen.length >= MOST_STICKERS,
                onClick() {
                    const current = choices();
                    settings.store.multiGreetChoices = current.includes(id) ? current.filter(other => other !== id) : [...current, id];
                },
            })),
            { type: "separator" as const },
            { id: "multi-greet-submit", label: "Send Greets", disabled: !chosen.length, onClick: () => send(choices()) },
        ],
    };
}

definePlugin({
    name: "GreetStickerPicker",
    description: "Allows you to use any greet sticker instead of only the random one by right-clicking the 'Wave to say hi!' button",
    tags: ["Emotes", "Customisation"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    contextMenus: {
        // A right click on the button opens the menu of its message.
        "message-actions"(children, { channelId, guildId, messageId }) {
            const message = channelId && messageId ? MessageStore.getMessage(channelId, messageId) : undefined;
            if (message?.type !== USER_JOIN) return;
            const send = (stickers: string[]) => greet(message.channel_id, message.id, guildId, stickers);
            children.unshift([{
                id: "greet-sticker-picker",
                label: "Greet Stickers",
                icon: "icons/Sticker.svg",
                children: [
                    ...Object.values(GreetMode).map(mode => ({
                        id: `greet-mode-${mode}`,
                        label: mode,
                        radio: true,
                        checked: settings.store.greetMode === mode,
                        onClick: () => { settings.store.greetMode = mode; },
                    })),
                    { type: "separator" },
                    ...WELCOME_STICKERS.map(({ id, label }) => ({ id: `greet-${id}`, label, onClick: () => send([id]) })),
                    ...settings.store.unholyMultiGreetEnabled ? [{ type: "separator" as const }, multiGreet(send)] : [],
                ],
            }]);
        },
    },
});
