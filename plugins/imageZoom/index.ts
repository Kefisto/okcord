import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { imageLensShown, setImageLens } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const ZOOM_MARKERS = [1, 5, 10, 20, 30, 40, 50] as const;
const SIZE_MARKERS = [50, 100, 250, 500, 750, 1000] as const;
const SPEED_MARKERS = [0.1, 0.5, 1, 2, 3, 4, 5] as const;

let sessionZoom: number | null = null;
let sessionSize: number | null = null;

const getCurrentZoom = () => sessionZoom ?? (Number(settings.store.zoom) || 2);
const getCurrentSize = () => sessionSize ?? (Number(settings.store.size) || 100);

function nextMarker(current: number, markers: readonly number[]): number {
    for (const m of markers) {
        if (m > current + 1e-6) return m;
    }
    return markers[0];
}

/** patches/image_zoom.rs draws the lens, over the picture in Phoenix's media viewer. */
function refresh(): void {
    setImageLens?.({
        zoom: getCurrentZoom(),
        size: getCurrentSize(),
        square: settings.store.square,
        nearest: settings.store.nearestNeighbour,
    });
}

function setZoom(zoom: number): void {
    sessionZoom = Math.min(Math.max(zoom, 1), 50);
    if (settings.store.saveZoomValues) settings.store.zoom = sessionZoom;
    refresh();
}

function setSize(size: number): void {
    sessionSize = Math.min(Math.max(size, 50), 1000);
    if (settings.store.saveZoomValues) settings.store.size = sessionSize;
    refresh();
}

const settings = definePluginSettings({
    saveZoomValues: {
        type: OptionType.BOOLEAN,
        description: "Whether to save zoom and lens size values",
        default: true,
    },
    invertScroll: {
        type: OptionType.BOOLEAN,
        description: "Invert scroll",
        default: true,
    },
    nearestNeighbour: {
        type: OptionType.BOOLEAN,
        description: "Use Nearest Neighbour Interpolation when scaling images",
        default: false,
        onChange: refresh,
    },
    square: {
        type: OptionType.BOOLEAN,
        description: "Make the lens square",
        default: false,
        onChange: refresh,
    },
    zoom: {
        description: "Zoom of the lens",
        type: OptionType.SLIDER,
        markers: ZOOM_MARKERS,
        stickToMarkers: false,
        default: 2,
        onChange() {
            sessionZoom = null;
            refresh();
        },
    },
    size: {
        description: "Radius / Size of the lens",
        type: OptionType.SLIDER,
        markers: SIZE_MARKERS,
        stickToMarkers: false,
        default: 100,
        onChange() {
            sessionSize = null;
            refresh();
        },
    },
    zoomSpeed: {
        description: "How fast the zoom / lens size changes",
        type: OptionType.SLIDER,
        markers: SPEED_MARKERS,
        stickToMarkers: false,
        default: 0.5,
    },
});

const imageContextMenuPatch: NavContextMenuPatchCallback = children => {
    children.push([
        {
            id: "vc-square",
            label: "Square Lens",
            checked: settings.store.square,
            onClick() {
                settings.store.square = !settings.store.square;
            },
        },
        {
            id: "vc-nearest-neighbour",
            label: "Nearest Neighbour",
            checked: settings.store.nearestNeighbour,
            onClick() {
                settings.store.nearestNeighbour = !settings.store.nearestNeighbour;
            },
        },
        {
            id: "vc-zoom",
            label: `Zoom (${getCurrentZoom().toFixed(1)}x)`,
            onClick: () => setZoom(nextMarker(getCurrentZoom(), ZOOM_MARKERS)),
        },
        {
            id: "vc-size",
            label: `Lens Size (${Math.round(getCurrentSize())}px)`,
            onClick: () => setSize(nextMarker(getCurrentSize(), SIZE_MARKERS)),
        },
        {
            id: "vc-zoom-speed",
            label: `Zoom Speed (${Number(settings.store.zoomSpeed).toFixed(1)}x)`,
            onClick() {
                settings.store.zoomSpeed = nextMarker(Number(settings.store.zoomSpeed) || 0.5, SPEED_MARKERS);
            },
        },
    ]);
};

definePlugin({
    name: "ImageZoom",
    description: "Lets you zoom in to images and gifs. Use scroll wheel to zoom in and shift + scroll wheel to increase lens radius / size",
    tags: ["Media", "Utility"],
    authors: [Devs.Aria],
    isVencord: true,
    settings,

    contextMenus: {
        "image-context": imageContextMenuPatch,
    },

    start: refresh,

    stop() {
        sessionZoom = null;
        sessionSize = null;
        setImageLens?.(null);
    },

    gateway: {
        // As in Vencord every hold starts from the settings.
        "equicord:mouseup"({ button }: Equicord.MouseEvent) {
            if (button !== 0 || sessionZoom === null && sessionSize === null) return;
            sessionZoom = null;
            sessionSize = null;
            refresh();
        },
        "equicord:wheel"({ deltaY, deltaMode, shift }: Equicord.WheelEvent) {
            if (!imageLensShown?.()) return;
            // A notch is 100 pixels in the browser Vencord's numbers are for.
            const scrolled = (deltaMode === 1 ? Math.sign(deltaY) * 100 : deltaY) * (settings.store.invertScroll ? -1 : 1) * settings.store.zoomSpeed;
            if (shift) setSize(getCurrentSize() + scrolled);
            else setZoom(getCurrentZoom() + scrolled / 100);
        },
    },
});
