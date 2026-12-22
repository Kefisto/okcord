import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "Experiments",
    description: "Enable Access to Experiments & other dev-only features in Discord!",
    tags: ["Developers", "Utility"],
    authors: [Devs.Megu, Devs.Ven, Devs.Nickyux, Devs.BanTheNons, Devs.Nuckyz],
    isVencord: true,
    isModified: true,

    settingsAboutComponent: () => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "text", text: "Restart Discord after turning this on. Experiments and Developer Options then show in Discord's settings." },
            { type: "text", text: "Tip: You can open Discord's DevTools via Ctrl + Shift + I." },
            { type: "heading", title: "Hold on!!" },
            { type: "text", text: "Experiments are unreleased Discord features. They might not work, or even break your client or get your account disabled." },
            { type: "text", text: "Only use experiments if you know what you're doing. Okcord is not responsible for any damage caused by enabling experiments. If you don't know what an experiment does, ignore it. Do not ask us what experiments do either, we probably don't know." },
            { type: "text", text: "You cannot use server-side features like checking the \"Send to Client\" box.", weight: 600 },
        ],
    }),

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!data?.user || typeof data.user !== "object") return;
            const flags = Number(data.user.flags ?? 0);
            if ((flags & 1) === 0) {
                data.user.flags = flags | 1;
                return data;
            }
        },
        USER_UPDATE(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            const me = UserStore.getCurrentUser();
            if (me?.id && data.id && data.id !== me.id) return;
            const flags = Number(data.flags ?? 0);
            if ((flags & 1) === 0) {
                data.flags = flags | 1;
                return data;
            }
        },
    },
});
