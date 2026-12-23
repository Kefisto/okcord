// Turns the source of a user plugin into the bundle the loader runs. The loader runs this file in a
// QuickJS of its own, without any host function, so a plugin that is only compiled can't do anything.
import { transform } from "sucrase";

import { header, readManifest } from "./manifest";

/** Path in the plugin's folder, with forward slashes, to its text. */
type Files = Record<string, string>;

interface Module {
    code: string;
    /** What the module imports: the ID of another module, or why there is none. */
    links: Record<string, { id: string; } | { missing: string; }>;
}

/** The modules of plugins/shared by the name plugins import them with, already transformed. */
declare const SHARED: Files;

const SOURCE = /\.[jt]sx?$/;
const ENTRIES = ["index.ts", "index.tsx", "index.js", "index.jsx"];
const ENDINGS = ["", ".ts", ".tsx", ".js", ".jsx", ".json", "/index.ts", "/index.tsx", "/index.js", "/index.jsx"];
const WEB_ONLY = /^(react(\/|$)|react-dom|@webpack|@components\/|@vencord\/|@equicord\/|@moonlight|electron$|~|(@equicord)?plugins\/)/;

function join(folder: string, path: string): string | undefined {
    const parts = folder ? folder.split("/") : [];
    for (const part of path.split("/")) {
        if (part === "" || part === ".") continue;
        if (part !== "..") parts.push(part);
        else if (parts.pop() === undefined) return undefined;
    }
    return parts.join("/");
}

function resolve(from: string, spec: string, files: Files): { id: string; } | { missing: string; } {
    const shared = from.startsWith("@");
    if (spec.startsWith(".")) {
        const path = join(from.split("/").slice(0, -1).join("/"), spec);
        const paths = path === undefined ? [] : [path, ...path.endsWith(".js") || path.endsWith(".jsx") ? [path.replace(/\.js(x?)$/, ".ts$1")] : []];
        const found = paths.flatMap(path => ENDINGS.map(ending => (path + ending).replace(/^\//, "")))
            .find(path => Object.hasOwn(shared ? SHARED : files, path));
        if (found) return { id: found };
        return { missing: path === undefined ? `${spec} is outside of the plugin's folder` : `${spec} is not in the plugin's folder` };
    }
    if (Object.hasOwn(SHARED, spec)) return { id: spec };
    if (WEB_ONLY.test(spec)) return { missing: `it needs ${spec} from the old Electron Discord, which the new Discord does not have` };
    return { missing: `it needs ${spec}, which Okcord does not have` };
}

function translate(path: string, text: string): string {
    if (path.endsWith(".json")) return `module.exports = ${JSON.stringify(JSON.parse(text))};`;
    const typed = /\.tsx?$/.test(path);
    const jsx = path.endsWith("x");
    // Sucrase drops these without a word.
    if (typed && /^\s*(export\s+)?namespace\s+[\w.]+\s*\{/m.test(text)) throw new Error(`${path} has a TypeScript namespace, which can't be compiled here`);
    const { code } = transform(text, {
        filePath: path,
        transforms: ["imports", ...typed ? ["typescript" as const] : [], ...jsx ? ["jsx" as const] : []],
        disableESTransforms: true,
        production: true,
    });
    if (jsx && /\bReact\.(createElement|Fragment)\b/.test(code)) throw new Error(`${path} draws with React, which the new Discord does not have`);
    return code;
}

function collect(entry: string, files: Files): Map<string, Module> {
    const modules = new Map<string, Module>();
    const waiting = [entry];
    for (let id = waiting.pop(); id !== undefined; id = waiting.pop()) {
        if (modules.has(id)) continue;
        const code = id.startsWith("@") ? SHARED[id] : translate(id, files[id]);
        const links: Module["links"] = {};
        for (const [, spec] of code.matchAll(/\brequire\(["']([^"'\n]+)["']\)/g)) {
            const link = links[spec] ??= resolve(id, spec, files);
            if ("id" in link) waiting.push(link.id);
        }
        modules.set(id, { code, links });
    }
    return modules;
}

function bundle(entry: string, modules: Map<string, Module>): string {
    const table = [...modules].map(([id, { code, links }]) =>
        `${JSON.stringify(id)}: [${JSON.stringify(links)}, (require, exports, module) => {\n${code}\n}],\n`);
    return `"use strict";
(() => {
const modules = {
${table.join("")}};
const loaded = {};
const load = id => {
    if (loaded[id]) return loaded[id].exports;
    const module = loaded[id] = { exports: {} };
    const [links, run] = modules[id];
    run(spec => {
        const link = links[spec] ?? { missing: \`it needs \${spec}, which Okcord does not have\` };
        if (link.missing) throw Object.assign(new Error(link.missing), { missing: true });
        return load(link.id);
    }, module.exports, module);
    return module.exports;
};
load(${JSON.stringify(entry)});
})();
`;
}

function check(plugin: Equicord.Manifest | undefined): Equicord.Manifest {
    if (!plugin) throw new Error("it never calls definePlugin");
    if (!/^[A-Za-z0-9]+$/.test(plugin.name ?? "")) throw new Error("its name must be letters and digits");
    if ("flux" in plugin) throw new Error("it listens to flux events of the old Electron Discord, which the new Discord does not have. The new one has gateway events");
    const patches = plugin.patches ?? [];
    if (patches.some(patch => "replacement" in patch)) throw new Error("it patches the web code of the old Electron Discord, which the new Discord does not have");
    // Vencord's authors have bigint IDs, and one that is missing from Devs is undefined here.
    const authors = [plugin.authors ?? []].flat().filter(author => author?.name).map(({ name, id }) => ({ name, id: id ? String(id) : undefined }));
    return { ...plugin, description: plugin.description ?? "", authors, patches, tags: Array.isArray(plugin.tags) ? plugin.tags : [] };
}

/** The bundle of the plugin in `files`, with the header the loader reads. Throws with a reason the user can read. */
export function compile(files: Files): string {
    const names = Object.keys(files);
    const entry = ENTRIES.find(name => Object.hasOwn(files, name)) ?? (names.length === 1 && SOURCE.test(names[0]) ? names[0] : undefined);
    if (!entry) throw new Error("it has no index.ts");
    const code = bundle(entry, collect(entry, files));
    const plugin = check(readManifest(globals => new Function(...Object.keys(globals), code)(...Object.values(globals))));
    return header(plugin) + code;
}
