import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin, { OptionType } from "@utils/types";

const SHIKI_REPO = "shikijs/textmate-grammars-themes";
const SHIKI_REPO_COMMIT = "bc5436518111d87ea58eb56d97b3f9bec30e6b83";
const shikiRepoTheme = (name: string) =>
    `https://cdn.jsdelivr.net/gh/${SHIKI_REPO}@${SHIKI_REPO_COMMIT}/packages/tm-themes/themes/${name}.json`;

const themes = {
    DarkPlus: shikiRepoTheme("dark-plus"),
    MaterialCandy: "https://raw.githubusercontent.com/millsp/material-candy/master/material-candy.json",
    Andromeeda: shikiRepoTheme("andromeeda"),
    AuroraX: shikiRepoTheme("aurora-x"),
    AyuDark: shikiRepoTheme("ayu-dark"),
    CatppuccinLatte: shikiRepoTheme("catppuccin-latte"),
    CatppuccinFrappe: shikiRepoTheme("catppuccin-frappe"),
    CatppuccinMacchiato: shikiRepoTheme("catppuccin-macchiato"),
    CatppuccinMocha: shikiRepoTheme("catppuccin-mocha"),
    DraculaSoft: shikiRepoTheme("dracula-soft"),
    Dracula: shikiRepoTheme("dracula"),
    EverforestDark: shikiRepoTheme("everforest-dark"),
    EverforestLight: shikiRepoTheme("everforest-light"),
    GithubDarkDefault: shikiRepoTheme("github-dark-default"),
    GithubDarkDimmed: shikiRepoTheme("github-dark-dimmed"),
    GithubDarkHighContrast: shikiRepoTheme("github-dark-high-contrast"),
    GithubDark: shikiRepoTheme("github-dark"),
    GithubLightDefault: shikiRepoTheme("github-light-default"),
    GithubLightHighContrast: shikiRepoTheme("github-light-high-contrast"),
    GithubLight: shikiRepoTheme("github-light"),
    GruvBoxDarkHard: shikiRepoTheme("gruvbox-dark-hard"),
    GruvBoxDarkMedium: shikiRepoTheme("gruvbox-dark-medium"),
    GruvBoxDarkSoft: shikiRepoTheme("gruvbox-dark-soft"),
    GruvBoxLightHard: shikiRepoTheme("gruvbox-light-hard"),
    GruvBoxLightMedium: shikiRepoTheme("gruvbox-light-medium"),
    GruvBoxLightSoft: shikiRepoTheme("gruvbox-light-soft"),
    Houston: shikiRepoTheme("houston"),
    KanagawaDragon: shikiRepoTheme("kanagawa-dragon"),
    KanagawaLotus: shikiRepoTheme("kanagawa-lotus"),
    KanagawaWave: shikiRepoTheme("kanagawa-wave"),
    LaserWave: shikiRepoTheme("laserwave"),
    LightPlus: shikiRepoTheme("light-plus"),
    MaterialDarker: shikiRepoTheme("material-theme-darker"),
    MaterialDefault: shikiRepoTheme("material-theme"),
    MaterialLighter: shikiRepoTheme("material-theme-lighter"),
    MaterialOcean: shikiRepoTheme("material-theme-ocean"),
    MaterialPalenight: shikiRepoTheme("material-theme-palenight"),
    MinDark: shikiRepoTheme("min-dark"),
    MinLight: shikiRepoTheme("min-light"),
    Monokai: shikiRepoTheme("monokai"),
    NightOwl: shikiRepoTheme("night-owl"),
    Nord: shikiRepoTheme("nord"),
    OneDarkPro: shikiRepoTheme("one-dark-pro"),
    OneLight: shikiRepoTheme("one-light"),
    Plastic: shikiRepoTheme("plastic"),
    Poimandres: shikiRepoTheme("poimandres"),
    Red: shikiRepoTheme("red"),
    RosePineDawn: shikiRepoTheme("rose-pine-dawn"),
    RosePineMoon: shikiRepoTheme("rose-pine-moon"),
    RosePine: shikiRepoTheme("rose-pine"),
    SlackDark: shikiRepoTheme("slack-dark"),
    SlackOchin: shikiRepoTheme("slack-ochin"),
    SnazzyLight: shikiRepoTheme("snazzy-light"),
    SolarizedDark: shikiRepoTheme("solarized-dark"),
    SolarizedLight: shikiRepoTheme("solarized-light"),
    Synthwave84: shikiRepoTheme("synthwave-84"),
    TokyoNight: shikiRepoTheme("tokyo-night"),
    Vesper: shikiRepoTheme("vesper"),
    VitesseBlack: shikiRepoTheme("vitesse-black"),
    VitesseDark: shikiRepoTheme("vitesse-dark"),
    VitesseLight: shikiRepoTheme("vitesse-light"),
} as const;

function pascalToTitle(name: string): string {
    return name.replace(/([a-z0-9])([A-Z])/g, "$1 $2");
}

const themeOptions = (Object.keys(themes) as (keyof typeof themes)[]).map(themeName => ({
    label: pascalToTitle(themeName),
    value: themes[themeName] as string,
    default: themes[themeName] === themes.DarkPlus,
}));

function isValidThemeUrl(value: string): boolean {
    if (!value) return true;
    try {
        const url = new URL(value);
        return url.protocol === "https:" && url.pathname.endsWith(".json");
    } catch {
        return false;
    }
}

function resolveThemeUrl(override?: { theme?: string; customTheme?: string; }): string {
    const custom = (override?.customTheme ?? settings.store.customTheme ?? "").trim();
    if (custom && isValidThemeUrl(custom)) return custom;
    const selected = (override?.theme ?? settings.store.theme ?? "").trim();
    if (selected.startsWith("https://")) return selected;
    if (selected) return shikiRepoTheme(selected);
    return themes.DarkPlus;
}

// Phoenix colours code itself, with one design token per kind of word. A theme's colours go into those tokens. Each
// takes the colour of the first scope the theme knows.
const TOKENS: Record<string, string[]> = {
    addition: ["markup.inserted"],
    attribute: ["entity.other.attribute-name"],
    builtin: ["support.function.builtin", "entity.name.function"],
    bullet: ["punctuation.definition.list.begin.markdown", "markup.list"],
    comment: ["comment.line"],
    decorator: ["entity.name.function.decorator", "meta.decorator"],
    deletion: ["markup.deleted"],
    error: ["invalid.illegal"],
    escape: ["constant.character.escape"],
    keyword: ["keyword.control"],
    link: ["markup.underline.link", "string.other.link"],
    namespace: ["entity.name.namespace", "entity.name.type"],
    number: ["constant.numeric.decimal"],
    operator: ["keyword.operator"],
    property: ["variable.other.property", "support.type.property-name"],
    regexp: ["string.regexp"],
    section: ["markup.heading", "entity.name.section"],
    string: ["string.quoted.double"],
    tag: ["entity.name.tag"],
    title: ["entity.name.function"],
    type: ["entity.name.type.class", "support.type", "storage.type"],
    variable: ["variable.other.readwrite"],
};

interface Theme {
    colors?: Record<string, string>;
    tokenColors?: { scope?: string | string[]; settings?: { foreground?: string; }; }[];
}

interface Palette {
    background: string;
    text: string;
    tokens: Record<string, string>;
}

const STYLE_ID = "shiki-codeblocks-theme";
const CACHE_KEY = "shiki-palettes";
const HEX = /^#(?:[\da-f]{3,4}|[\da-f]{6}|[\da-f]{8})$/i;
const palettes = new Map<string, Palette>();
let running = false;
let loadSeq = 0;

function readTheme({ colors = {}, tokenColors = [] }: Theme): Palette {
    const text = colors["editor.foreground"] ?? tokenColors.find(({ scope }) => !scope)?.settings?.foreground ?? "#d4d4d4";
    const rules = tokenColors.flatMap(({ scope, settings: { foreground } = {} }) => {
        if (!scope || !foreground || !HEX.test(foreground)) return [];
        return (Array.isArray(scope) ? scope : scope.split(",")).map(selector => ({ selector: selector.trim(), foreground }));
    });
    // The longest selector that starts the scope wins, the later one of two equals.
    const colorOf = (scope: string) => {
        let best: typeof rules[number] | undefined;
        for (const rule of rules) {
            if (`${scope}.`.startsWith(`${rule.selector}.`) && rule.selector.length >= (best?.selector.length ?? 0)) best = rule;
        }
        return best?.foreground;
    };
    const tokens: Record<string, string> = {};
    for (const [token, scopes] of Object.entries(TOKENS)) {
        tokens[token] = scopes.map(colorOf).find(color => color !== undefined) ?? text;
    }
    return { background: colors["editor.background"] ?? "#1e1e1e", text, tokens };
}

function applyPalette({ background, text, tokens }: Palette, bgOpacity = settings.store.bgOpacity): void {
    if (!running) return;
    const opacity = Math.min(Math.max(Number(bgOpacity), 0), 100);
    const variables = [
        `--background-code: color-mix(in srgb, ${background} ${opacity}%, transparent)`,
        `--text-code: ${text}`,
        ...Object.entries(tokens).map(([token, color]) => `--text-code-${token}: ${color}`),
    ];
    registerStyle(STYLE_ID, `:root { ${variables.join("; ")}; }`);
}

async function loadTheme(override?: { theme?: string; customTheme?: string; bgOpacity?: number; }): Promise<void> {
    if (!running) return;
    const seq = ++loadSeq;
    const url = resolveThemeUrl(override);
    let palette = palettes.get(url);
    if (!palette) {
        const cached = await DataStore.get<Record<string, Palette>>(CACHE_KEY) ?? {};
        palette = cached[url];
        if (!palette) {
            try {
                const response = await fetch(url);
                if (!response.ok) throw new Error(`HTTP ${response.status}`);
                palette = readTheme(await response.json<Theme>());
            } catch (e) {
                log.error("Failed to load a theme", e);
                return;
            }
            await DataStore.set(CACHE_KEY, { ...cached, [url]: palette });
        }
        palettes.set(url, palette);
    }
    if (seq === loadSeq) applyPalette(palette, override?.bgOpacity);
}

const settings = definePluginSettings({
    theme: {
        type: OptionType.SELECT,
        description: "Default themes",
        options: themeOptions,
        onChange(value: string) {
            void loadTheme({ theme: value });
        },
        disabled() { return !!this.store.customTheme; },
    },
    customTheme: {
        type: OptionType.STRING,
        description: "A link to a custom vscode theme",
        default: "",
        onChange(value: string) {
            void loadTheme({ customTheme: value.trim() });
        },
        isValid(value: string) {
            if (!value) return true;
            if (!URL.canParse(value)) return "Must be a valid URL";
            return isValidThemeUrl(value.trim()) || "Must be a json file";
        },
        placeholder: themes.MaterialCandy,
    },
    bgOpacity: {
        type: OptionType.SLIDER,
        description: "Background opacity",
        markers: [0, 20, 40, 60, 80, 100],
        stickToMarkers: false,
        default: 100,
        onChange(value: number) {
            void loadTheme({ bgOpacity: value });
        },
    },
});

definePlugin({
    name: "ShikiCodeblocks",
    description: "Brings vscode-style codeblocks into Discord, powered by Shiki",
    tags: ["Appearance", "Chat", "Customisation"],
    authors: [Devs.Vap],
    isVencord: true,
    settings,

    start() {
        running = true;
        void loadTheme();
    },

    stop() {
        running = false;
        loadSeq++;
        unregisterStyle(STYLE_ID);
    },
});
