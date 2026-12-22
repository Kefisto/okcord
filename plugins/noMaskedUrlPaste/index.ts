import { DraftStore, DraftType } from "@api/Stores";
import { Devs } from "@utils/constants";
import { replaceInDraft } from "@utils/native";
import definePlugin from "@utils/types";

interface Selection {
    channelId: string;
    /** In UTF-8 bytes. */
    start: number;
    selected: string;
}

const encoder = new TextEncoder();
const decoder = new TextDecoder();

let last: Selection & { draft: string; } | undefined;

/** The link that was pasted over the selection, when that is all that changed. */
function pastedLink({ draft: before, start, selected }: NonNullable<typeof last>, after: string): string | undefined {
    if (!selected) return;
    const bytes = encoder.encode(before);
    const head = decoder.decode(bytes.subarray(0, start)) + `[${selected}](`;
    const tail = ")" + decoder.decode(bytes.subarray(start + encoder.encode(selected).length));
    if (!after.startsWith(head) || !after.endsWith(tail)) return;
    const url = after.slice(head.length, after.length - tail.length);
    return equicord.native.readClipboard?.().trim() === url.replace(/^<|>$/g, "") ? url : undefined;
}

definePlugin({
    name: "NoMaskedUrlPaste",
    description: "Pasting a link while having text selected will not paste as masked URL",
    authors: [Devs.CatNoir],
    isVencord: true,
    tags: ["Chat", "Utility"],

    stop() {
        last = undefined;
    },

    gateway: {
        // Phoenix has pasted by the time the draft changes, so its masked link is put back to the bare one.
        "equicord:draft-change"(data: { channelId: string; draft: string; }) {
            const url = last?.channelId === data.channelId && pastedLink(last, data.draft);
            if (url) replaceInDraft?.(last!.start, `[${last!.selected}](${url})`, url);
            last = { channelId: data.channelId, draft: data.draft, start: 0, selected: "" };
        },
        // Sent after the change of the draft that moved it.
        "equicord:draft-selection"(selection: Selection) {
            const draft = last?.channelId === selection.channelId
                ? last.draft
                : DraftStore.getDraft(selection.channelId, DraftType.ChannelMessage);
            last = { ...selection, draft };
        },
    },
});
