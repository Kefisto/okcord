const GLOBALS = [
    "console", "setTimeout", "setInterval", "clearTimeout", "clearInterval", "fetch",
    "URL", "URLSearchParams", "TextEncoder", "TextDecoder", "atob", "btoa", "Intl",
];

/** Runs a bundle once against a stub equicord to read what it passes to definePlugin. Nothing it can reach does anything. */
export function readManifest(run: (globals: Record<string, unknown>) => void): Equicord.Manifest | undefined {
    let found: Equicord.Manifest | undefined;
    const deep: any = new Proxy(function () { }, {
        get(target, key) {
            if (key === "prototype") return target.prototype;
            if (key === Symbol.toPrimitive) return () => "0";
            if (key === Symbol.iterator) return () => [].values();
            return typeof key === "symbol" ? undefined : deep;
        },
        apply: () => deep,
        construct: () => deep,
    });
    const stub: any = new Proxy({
        OptionType: { STRING: "string", NUMBER: "number", BIGINT: "bigint", BOOLEAN: "boolean", SELECT: "select", SLIDER: "slider", CUSTOM: "custom", COMPONENT: "component" },
        definePlugin: (plugin: Equicord.Manifest) => found = plugin,
        definePluginSettings: (def: object) => {
            const settings: any = {
                def,
                store: {},
                plain: {},
                pluginName: "",
                withPrivateSettings: () => settings,
            };
            return settings;
        },
    }, { get: (target, key) => key in target ? target[key as keyof typeof target] : deep });
    try {
        run({ ...Object.fromEntries(GLOBALS.map(name => [name, deep])), equicord: stub });
    } catch (err: any) {
        // What fails after definePlugin may only fail with these stand-ins. A missing module always does.
        if (!found || err?.missing) throw err;
    }
    return found;
}

/** The comment lines the loader reads in place of running the plugin. */
export function header(plugin: Equicord.Manifest): string {
    const line = (value: unknown) => String(value ?? "").replace(/[\r\n\u2028\u2029]+/g, " ");
    return [
        ["name", plugin.name],
        ["description", line(plugin.description)],
        ...plugin.authors.map(author => ["author", line([author.name, author.id].filter(Boolean).join(" "))]),
        ...plugin.tags?.length ? [["tags", line(plugin.tags.join(", "))]] : [],
        ["enabled", plugin.enabledByDefault ?? false],
        ...plugin.required ? [["required", true]] : [],
        ...plugin.isVencord ? [["vencord", true]] : [],
        ...plugin.isModified ? [["modified", true]] : [],
        ...(plugin.patches ?? []).map(patch => ["patch", JSON.stringify(patch).replaceAll("\u2028", "\\u2028").replaceAll("\u2029", "\\u2029")]),
    ].map(([field, value]) => `// @${field} ${value}\n`).join("");
}
