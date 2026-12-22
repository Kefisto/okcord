import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const TEXT_MIME_RE = /^(?:text\/|application\/(?:json|xml|javascript|typescript|x-javascript|x-yaml|yaml|toml|x-sh|sql))/i;
const TEXT_EXT_RE = /\.(?:txt|md|markdown|json|jsonc|js|mjs|cjs|ts|mts|cts|jsx|tsx|rs|py|log|csv|tsv|xml|ya?ml|toml|css|scss|less|html?|sh|bash|zsh|bat|cmd|ps1|c|h|cpp|cc|cxx|hpp|cs|java|kt|kts|go|rb|php|sql|ini|cfg|conf|env|diff|patch|vue|svelte|lua|zig|swift|gradle|properties|gitignore|dockerfile|makefile|lock)$/i;
const MAX_COPY_BYTES = 5 * 1024 * 1024;

let copiedId: string | undefined;
let resetTimer: number | undefined;
let active = false;

function isTextAttachment(att: any): boolean {
    if (!att?.url && !att?.proxy_url) return false;
    const contentType = String(att.content_type ?? "");
    const filename = String(att.filename ?? "");
    return TEXT_MIME_RE.test(contentType) || TEXT_EXT_RE.test(filename);
}

function resolveAttachmentUrl(att: any): string | undefined {
    const raw = String(att?.url || att?.proxy_url || "").trim();
    if (!raw) return undefined;
    if (raw.startsWith("https://")) return raw;
    if (raw.startsWith("http://")) return `https://${raw.slice(7)}`;
    return undefined;
}

function findTextAttachments(msg: Record<string, any> | undefined): any[] {
    const direct = (msg?.attachments ?? []).filter(isTextAttachment);
    return direct.length ? direct : (msg?.message_snapshots?.[0]?.message?.attachments ?? []).filter(isTextAttachment);
}

const isTooLarge = (att: any) => typeof att?.size === "number" && att.size > MAX_COPY_BYTES;

async function copyFile(att: any, messageId: string | undefined): Promise<void> {
    const url = resolveAttachmentUrl(att);
    if (!url || isTooLarge(att)) return;
    try {
        const response = await fetch(url);
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const text = await response.text();
        if (!active || !copyToClipboard?.(text)) return;
        showToast?.("Copied to clipboard!", "success");
        flashCopiedFeedback(messageId);
    } catch {
        showToast?.("Failed to load the file.", "critical");
    }
}

/** Phoenix has no room for a button on each file, so a message with several asks which one. */
function chooseFile(files: any[], messageId: string | undefined): void {
    const modal = openModal({
        title: "Copy File Contents",
        size: "sm",
        body: {
            type: "stack",
            gap: 8,
            children: files.map((file, i): Equicord.UiNode => ({
                type: "row",
                gap: 8,
                align: "center",
                justify: "between",
                children: [
                    { type: "text", text: String(file.filename), flexGrow: 1 },
                    { type: "button", id: `cfc-${i}`, label: isTooLarge(file) ? "Too large" : "Copy", size: "small", variant: "secondary", disabled: isTooLarge(file), action: `copy:${i}` },
                ],
            })),
        },
        onAction(action) {
            if (!action.startsWith("copy:")) return;
            void copyFile(files[Number(action.slice(5))], messageId);
            modal.close();
        },
    });
}

function flashCopiedFeedback(messageId: string | undefined): void {
    if (!active) return;
    if (resetTimer !== undefined) {
        clearTimeout(resetTimer);
        resetTimer = undefined;
    }
    copiedId = messageId;
    resetTimer = setTimeout(() => {
        resetTimer = undefined;
        copiedId = undefined;
    }, 2000);
}

definePlugin({
    name: "CopyFileContents",
    description: "Adds a button to text file attachments to copy their contents",
    tags: ["Utility"],
    authors: [Devs.Obsidian, Devs.Nuckyz],
    isVencord: true,

    messagePopoverButton: {
        icon: "icons/Copy.svg",
        render(message) {
            const files = findTextAttachments(message);
            if (message.author && !files.length) return null;
            const tooLarge = files.length > 0 && files.every(isTooLarge);
            const copied = copiedId === message.id;
            return {
                label: "Copy File Contents",
                icon: copied ? "icons/CheckmarkSmall.svg" : "icons/Copy.svg",
                tooltipText: copied ? "Copied!" : tooLarge ? "File too large to copy" : "Copy File Contents",
                disabled: tooLarge,
                async onClick(event) {
                    const found = findTextAttachments(await getContextMessage(event));
                    if (!active || !found.length) return;
                    if (found.length > 1) chooseFile(found, event.messageId);
                    else await copyFile(found[0], event.messageId);
                },
            };
        },
    },

    start() {
        active = true;
    },

    stop() {
        active = false;
        if (resetTimer !== undefined) {
            clearTimeout(resetTimer);
            resetTimer = undefined;
        }
        copiedId = undefined;
    },
});
