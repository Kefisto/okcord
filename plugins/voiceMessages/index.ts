import { playAudio } from "@api/AudioPlayer";
import { addContextMenuItem } from "@api/ContextMenu";
import { pickFiles } from "@api/Files";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, MessageStore, PermissionStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { log } from "@utils/Logger";
import { openModal } from "@utils/modal";
import { setExperiment, showToast, voiceRecorder } from "@utils/native";
import definePlugin from "@utils/types";
import { uploadFiles } from "@utils/upload";

const IS_VOICE_MESSAGE = 1 << 13;
/** Phoenix's own recorder, with the microphone, noise suppression and echo cancellation of its voice settings. */
const RECORDING_EXPERIMENT = "2026-09-desktop-voice-message-recording";
const OGG_OPUS = "audio/ogg; codecs=opus";
const EMPTY_WAVEFORM = "AAAAAAAAAAAA";

interface Clip {
    audio: string;
    type: string;
    waveform: string;
    duration: number;
}

interface Reply {
    messageId: string;
    guildId?: string | null;
    mention: boolean;
}

interface Result {
    audio?: string;
    waveform?: string;
    duration?: number;
    error?: string;
}

const TYPES: Record<string, string> = {
    ogg: OGG_OPUS, oga: "audio/ogg", opus: OGG_OPUS, mp3: "audio/mpeg", wav: "audio/wav", m4a: "audio/mp4", aac: "audio/aac", flac: "audio/flac", webm: "audio/webm",
};

let closeModal: (() => void) | null = null;
/** The last reply started in each channel since you sent something there. Phoenix does not say when one is dropped. */
const replies = new Map<string, Reply>();

const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;
const sleep = (ms: number) => new Promise<void>(resolve => { setTimeout(() => resolve(), ms); });

function toBase64(bytes: Uint8Array): string {
    let text = "";
    for (let i = 0; i < bytes.length; i += 8192) text += String.fromCharCode(...bytes.subarray(i, i + 8192));
    return btoa(text);
}

async function prepared(): Promise<Result> {
    for (;;) {
        const result: Result | undefined = voiceRecorder!("result");
        if (result) return result;
        await sleep(100);
    }
}

function canSend(channelId: string | undefined): boolean {
    const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
    return !!channelId && (!channel?.guild_id || PermissionStore.can(PermissionsBits.SEND_VOICE_MESSAGES, channel) && PermissionStore.can(PermissionsBits.SEND_MESSAGES, channel));
}

async function send(channelId: string, { audio, waveform, duration }: Clip, reply?: Reply): Promise<void> {
    showToast?.("Now sending voice message... Please be patient");
    try {
        const bytes = Uint8Array.from(atob(audio), char => char.charCodeAt(0));
        const [file] = await uploadFiles(channelId, [{ name: "voice-message.ogg", bytes }]);
        await RestAPI.post({
            url: `/channels/${channelId}/messages`,
            body: {
                flags: IS_VOICE_MESSAGE,
                channel_id: channelId,
                content: "",
                sticker_ids: [],
                type: 0,
                attachments: [{ ...file, waveform, duration_secs: duration }],
                ...(reply && {
                    message_reference: { channel_id: channelId, message_id: reply.messageId, ...(reply.guildId && { guild_id: reply.guildId }) },
                    allowed_mentions: { parse: ["users", "roles", "everyone"], replied_user: reply.mention },
                }),
            },
        });
        if (reply) replies.delete(channelId);
    } catch (e) {
        log.error("Failed to send a voice message", e);
        showToast?.("Failed to upload voice message", "critical");
    }
}

function openRecorder(channelId: string): void {
    if (!voiceRecorder) return;
    closeModal?.();
    let state: "idle" | "recording" | "working" = "idle";
    let clip: Clip | null = null;
    let error = "";
    let player: Equicord.AudioPlayer | null = null;
    let timer: number | undefined;
    let open = true;
    const reply = replies.get(channelId);
    const author = reply && MessageStore.getMessage(channelId, reply.messageId)?.author;
    let replying = Boolean(reply);

    const stopPlaying = () => {
        player?.delete();
        player = null;
    };

    const status = () => {
        if (state === "recording") return `Recording ${clock((voiceRecorder?.("elapsed") ?? 0) / 1000)}`;
        if (state === "working") return "Preparing...";
        return clip ? `Length ${clock(clip.duration)}` : "Record something or upload an audio file.";
    };
    const body = (): Equicord.UiNode => ({
        type: "stack",
        gap: 12,
        children: [
            {
                type: "row",
                gap: 8,
                children: [
                    { type: "button", id: "vmsg-record", label: `${state === "recording" ? "Stop" : "Start"} recording`, variant: state === "recording" ? "danger" : "primary", disabled: state === "working", action: "record" },
                    { type: "button", id: "vmsg-file", label: "Upload File", variant: "secondary", disabled: state !== "idle", action: "file" },
                ],
            },
            { type: "heading", title: "Preview" },
            {
                type: "row",
                gap: 8,
                align: "center",
                children: [
                    { type: "button", id: "vmsg-play", label: player ? "Stop" : "Play", variant: "secondary", size: "small", disabled: !clip || state !== "idle", action: "play" },
                    { type: "text", text: status(), color: "muted" },
                ],
            },
            ...(reply ? [{
                type: "switch" as const,
                id: "vmsg-reply",
                label: `Send as a reply to ${author?.global_name ?? author?.username ?? "the message you picked"}`,
                value: replying,
                action: "reply",
            }] : []),
            ...(error ? [{ type: "text" as const, text: error, color: "danger" }] : []),
            ...(clip && clip.type !== OGG_OPUS ? [{
                type: "notice" as const,
                color: "warn" as const,
                text: `Voice Messages have to be OggOpus to be playable on iOS. This file is ${clip.type} so it will not be playable on iOS.`,
            }] : []),
        ],
    });
    const footer = (): Equicord.CustomModalFooterButton[] => [{ label: "Send", variant: "primary", action: "send", disabled: !clip || state !== "idle" }];
    const redraw = () => {
        if (open) modal.update({ body: body(), footer: footer() });
    };

    // Closing the modal ourselves does not run onClose.
    const dispose = () => {
        open = false;
        closeModal = null;
        clearInterval(timer);
        stopPlaying();
        voiceRecorder?.("cancel");
    };

    const finish = async (audio: string | null, type: string) => {
        state = "working";
        redraw();
        const result = await prepared().catch((e): Result => ({ error: String(e) }));
        if (!open) return;
        state = "idle";
        const data = audio ?? result.audio;
        if (result.error) error = audio ? "This file could not be read, so it is sent without its length and waveform." : `Failed to finish recording: ${result.error}.`;
        clip = data ? { audio: data, type, waveform: result.waveform ?? EMPTY_WAVEFORM, duration: result.duration ?? 1 } : null;
        redraw();
    };

    const modal = openModal({
        title: "Record Voice Message",
        size: "md",
        body: body(),
        footer: footer(),
        async onAction(action) {
            if (action === "record" && state === "recording") {
                clearInterval(timer);
                voiceRecorder!("stop");
                await finish(null, OGG_OPUS);
            } else if (action === "record" && state === "idle") {
                stopPlaying();
                clip = null;
                error = "";
                try {
                    voiceRecorder!("start");
                    state = "recording";
                    timer = setInterval(redraw, 1000);
                } catch (e) {
                    error = `Failed to start recording: ${e instanceof Error ? e.message : e}.`;
                }
                redraw();
            } else if (action === "file" && state === "idle") {
                const [file] = await pickFiles({ accept: ".ogg,.opus,.mp3,.wav,.m4a,.aac,.flac,.webm" }) ?? [];
                if (!file || !open || state !== "idle") return;
                stopPlaying();
                error = "";
                const audio = toBase64(file.bytes);
                const opus = String.fromCharCode(...file.bytes.subarray(28, 36)) === "OpusHead";
                const type = opus ? OGG_OPUS : TYPES[file.name.split(".").pop()!.toLowerCase()] ?? "audio/mpeg";
                voiceRecorder!("file", audio);
                await finish(audio, opus || type !== OGG_OPUS ? type : "audio/ogg");
            } else if (action === "play" && clip) {
                if (player) {
                    stopPlaying();
                } else {
                    player = playAudio(`data:${clip.type.split(";")[0]};base64,${clip.audio}`, {
                        onEnded() {
                            player = null;
                            redraw();
                        },
                    });
                }
                redraw();
            } else if (action === "reply") {
                replying = !replying;
                redraw();
            } else if (action === "send" && clip && state === "idle") {
                void send(channelId, clip, replying ? reply : undefined);
                modal.close();
                dispose();
            }
        },
        onClose: dispose,
    });
    if (!modal.native) return dispose();
    closeModal = () => {
        modal.close();
        dispose();
    };
}

let removeMenu: (() => void) | null = null;

definePlugin({
    name: "VoiceMessages",
    description: "Allows you to send voice messages like on mobile. To do so, right click the upload button and click Send Voice Message",
    tags: ["Voice"],
    authors: [Devs.Ven, Devs.Vap, Devs.Nickyux],
    isVencord: true,
    isModified: true,

    settingsAboutComponent: () => setExperiment ? {
        type: "text",
        text: "The upload menu also gets Discord's own Record Voice Message. It uses the microphone, noise suppression and echo cancellation of your voice settings.",
    } : null,

    gatewayBefore: {
        "equicord:reply-before"({ channelId, messageId, guildId, mention }: { channelId: string; } & Reply) {
            replies.set(channelId, { messageId, guildId, mention });
        },
    },

    onBeforeMessageSend(channelId) {
        replies.delete(channelId);
    },

    start() {
        setExperiment?.(RECORDING_EXPERIMENT, 1);
        removeMenu = addContextMenuItem("channel-attach", {
            icon: "icons/Microphone.svg",
            id: "vc-send-vmsg",
            label: "Send Voice Message",
            render: ({ channelId }) => canSend(channelId) ? {} : null,
            onClick({ channelId }) {
                if (channelId && canSend(channelId)) openRecorder(channelId);
            },
        });
    },

    stop() {
        closeModal?.();
        removeMenu?.();
        removeMenu = null;
        replies.clear();
        setExperiment?.(RECORDING_EXPERIMENT, null);
    },
});
