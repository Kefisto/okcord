import { sendGatewayPayload } from "@api/Gateway";
import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { refreshMessageDecorations } from "@api/MessageDecorations";
import { definePluginSettings, Settings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import { openChannel, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    showInUserProfileModal: {
        type: OptionType.BOOLEAN,
        description: "Show a user's Voice Channel indicator in their profile next to the name",
        default: true,
        onChange: () => refreshAll(),
    },
    showInMemberList: {
        type: OptionType.BOOLEAN,
        description: "Show a user's Voice Channel indicator in the member and DMs list",
        default: true,
        onChange: () => refreshAll(),
    },
    showInMessages: {
        type: OptionType.BOOLEAN,
        description: "Show a user's Voice Channel indicator in messages",
        default: true,
        onChange: () => refreshAll(),
    },
});

const DOUBLE_CLICK_MS = 250;
const MOST_NAMES = 13;
const clickTimers = new Map<string, number>();

function isPrivate(channel: Record<string, any>): boolean {
    return channel.type === 1 || channel.type === 3;
}

function voiceChannelOf(userId: string): { state: Record<string, any>; channel: Record<string, any>; hidden: boolean; locked: boolean; } | null {
    const state = VoiceStateStore.getVoiceStateForUser(userId);
    const channel = state?.channel_id ? ChannelStore.getChannel(String(state.channel_id)) : undefined;
    if (!state || !channel) return null;
    const hidden = !isPrivate(channel) && !PermissionStore.can(PermissionsBits.VIEW_CHANNEL, channel);
    if (hidden && !Settings.plugins.ShowHiddenChannels?.enabled) return null;
    return { state, channel, hidden, locked: hidden || !isPrivate(channel) && !PermissionStore.can(PermissionsBits.CONNECT, channel) };
}

function indicator(userId: string): { icon: string; tooltip: string; channelId: string; } | null {
    const voice = voiceChannelOf(userId);
    if (!voice) return null;
    const { state, channel, hidden, locked } = voice;
    const names = VoiceStateStore.getVoiceStatesForChannel(String(channel.id))
        .map(other => UserStore.getUser(String(other?.user_id ?? "")))
        .filter(user => user != null)
        .map(user => user.global_name || user.username);
    const more = names.length > MOST_NAMES ? ` +${names.length - MOST_NAMES}` : "";
    const guild = channel.guild_id ? GuildStore.getGuild(String(channel.guild_id)) : undefined;
    const heading = hidden ? `In a hidden ${channel.type === 13 ? "stage" : "voice"} channel` : "In Voice Chat";
    return {
        icon: locked
            ? "icons/VoiceLock.svg"
            : state.deaf || state.self_deaf
                ? "icons/HeadphonesSlash.svg"
                : state.mute || state.self_mute ? "icons/MicrophoneSlash.svg" : "icons/VoiceNormal.svg",
        tooltip: [
            heading,
            `${channel.name ? `#${channel.name}` : "Call"}${guild?.name ? ` (${guild.name})` : ""}`,
            names.slice(0, MOST_NAMES).join(", ") + more,
        ].filter(Boolean).join("\n"),
        channelId: String(channel.id),
    };
}

function joinVoice(channel: Record<string, any>): void {
    if (!isPrivate(channel) && !PermissionStore.can(PermissionsBits.CONNECT, channel)) {
        showToast?.("You cannot join the user's Voice Channel", "critical");
        return;
    }
    const me = UserStore.getCurrentUser()?.id;
    const mine = me ? VoiceStateStore.getVoiceStateForUser(me) : undefined;
    sendGatewayPayload(4, {
        guild_id: channel.guild_id ?? null,
        channel_id: String(channel.id),
        self_mute: Boolean(mine?.self_mute),
        self_deaf: Boolean(mine?.self_deaf),
    });
}

/** One click shows the channel, a second one within the delay joins it, as in Vencord. */
function onIndicatorClick(channelId: string): void {
    const channel = ChannelStore.getChannel(channelId);
    if (!channel) return;
    const pending = clickTimers.get(channelId);
    clearTimeout(pending);
    clickTimers.delete(channelId);
    if (pending !== undefined) return joinVoice(channel);
    clickTimers.set(channelId, setTimeout(() => {
        clickTimers.delete(channelId);
        openChannel?.(channelId, channel.guild_id);
    }, DOUBLE_CLICK_MS));
}

function indicatorNode(userId: string): Equicord.UiNode | null {
    const shown = indicator(userId);
    return shown && { type: "button", id: `user-voice-show-${userId}`, label: "", icon: shown.icon, tooltip: shown.tooltip, action: `voice:${shown.channelId}` };
}

/** Everyone in a channel has the same list in their tooltip. */
function refreshChannel(channelId: unknown): void {
    if (typeof channelId !== "string") return;
    for (const state of VoiceStateStore.getVoiceStatesForChannel(channelId)) {
        const userId = String(state?.user_id ?? "");
        if (!userId) continue;
        refreshMemberListDecorators(userId);
        refreshMessageDecorations(userId);
    }
}

function refreshAll(): void {
    refreshMemberListDecorators();
    refreshMessageDecorations();
}

const lastChannels = new Map<string, string>();

definePlugin({
    name: "UserVoiceShow",
    description: "Shows an indicator when a user is in a Voice Channel",
    tags: ["Voice", "Appearance", "Friends"],
    authors: [Devs.Nuckyz, Devs.LordElias, EquicordDevs.omaw],
    isVencord: true,
    settings,

    stop() {
        for (const timer of clickTimers.values()) clearTimeout(timer);
        clickTimers.clear();
        lastChannels.clear();
    },

    renderMemberListDecorator({ user }) {
        const shown = settings.store.showInMemberList && user ? indicator(String(user.id)) : null;
        return shown && { icon: shown.icon, tooltip: shown.tooltip, onClick: () => onIndicatorClick(shown.channelId) };
    },

    renderNicknameIcon({ userId }) {
        return settings.store.showInUserProfileModal ? indicatorNode(userId) : null;
    },

    renderMessageDecoration({ message }) {
        return settings.store.showInMessages && message.author?.id ? indicatorNode(String(message.author.id)) : null;
    },

    gateway: {
        READY: refreshAll,
        READY_SUPPLEMENTAL: refreshAll,
        VOICE_STATE_UPDATE(state: { user_id?: string; channel_id?: string | null }) {
            if (typeof state?.user_id !== "string") return;
            const before = lastChannels.get(state.user_id);
            if (state.channel_id) lastChannels.set(state.user_id, state.channel_id);
            else lastChannels.delete(state.user_id);
            refreshMemberListDecorators(state.user_id);
            refreshMessageDecorations(state.user_id);
            if (before !== state.channel_id) refreshChannel(before);
            refreshChannel(state.channel_id);
        },
        "equicord:extension-click"(payload: { owner?: string; action?: string; }) {
            if (payload?.owner === "UserVoiceShow" && payload.action?.startsWith("voice:")) onIndicatorClick(payload.action.slice(6));
        },
    },
});
