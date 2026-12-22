import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { setEmbedScript } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";


const settings = definePluginSettings({
    volume: {
        type: OptionType.SLIDER,
        description: "The volume % to set for spotify embeds. Anything above 10% is veeeery loud",
        markers: [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100],
        stickToMarkers: false,
        default: 10,
        onChange: install,
    },
});

/** Phoenix plays Spotify embeds in a web view, embeds opened from now on get the volume. */
function install(): void {
    setEmbedScript?.("FixSpotifyEmbeds", `(() => {
    if (location.origin !== "https://open.spotify.com" || !location.pathname.startsWith("/embed/")) return;
    const { play } = Audio.prototype;
    Audio.prototype.play = function () {
        this.volume = ${Math.min(Math.max(Number(settings.store.volume) || 0, 0), 100) / 100};
        return play.apply(this, arguments);
    };
})();`);
}

definePlugin({
    name: "FixSpotifyEmbeds",
    description: "Fixes spotify embeds being incredibly loud by letting you customise the volume",
    tags: ["Media", "Customisation"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    start: install,

    stop() {
        setEmbedScript?.("FixSpotifyEmbeds", null);
    },
});
