import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

// Discord's own rule for a code block, and the line break after it. Headings, quotes and lists need theirs.
const CODE_BLOCK = /```(?:[a-z0-9_+\-.#]+?\n)?\n*[^\n][^]*?\n*```(?:\n(?!\s*(?:#{1,3} |-# |>|[-*] |\d+\. )))?/gi;

function close(message: Record<string, any> | null | undefined): boolean {
    const content = message?.content;
    if (!message || typeof content !== "string" || !content.includes("```\n")) return false;
    message.content = content.replace(CODE_BLOCK, block => block.endsWith("\n") ? block.slice(0, -1) : block);
    return message.content !== content;
}

function closeGaps(data: Record<string, any>): Record<string, any> | void {
    // The text of your own messages is what you get to edit, so it stays as you wrote it.
    if (data.author?.id && data.author.id === UserStore.getCurrentUser()?.id) return;
    let changed = close(data);
    for (const { message } of data.message_snapshots ?? []) changed = close(message) || changed;
    if (changed) return data;
}

definePlugin({
    name: "FixCodeblockGap",
    description: "Removes the gap between codeblocks and text below it",
    tags: ["Appearance"],
    authors: [Devs.Grzesiek11],
    isVencord: true,

    gatewayBefore: {
        MESSAGE_CREATE: closeGaps,
        MESSAGE_UPDATE: closeGaps,
    },
    rewriteHistory: closeGaps,
});
