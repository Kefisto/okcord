import { build } from "esbuild";
import { existsSync } from "fs";
import { mkdir, readFile, readdir, rm, writeFile } from "fs/promises";
import { join } from "path";
import { runInNewContext } from "vm";
import { bundleQuickCss } from "./bundleQuickCss.ts";
import { bundleUserPlugins } from "./bundleUserPlugins.ts";
import { header, readManifest } from "./userPlugins/manifest.ts";

const root = import.meta.dirname;
const out = join(root, "../dist/plugins");
const entries = await readdir(root, { withFileTypes: true });
const names = entries.filter(entry => entry.isDirectory() && existsSync(join(root, entry.name, "index.ts"))).map(entry => entry.name);

function metadata(dir: string, code: string): Equicord.Manifest {
    const found = readManifest(globals => runInNewContext(code, { ...globals, URL, URLSearchParams, TextEncoder, TextDecoder, atob, btoa }));
    if (!found) throw new Error(`${dir} never calls definePlugin`);
    if (!/^[A-Za-z0-9]+$/.test(found.name ?? "")) throw new Error(`${dir}: name must be letters and digits`);
    if (typeof found.description !== "string" || !Array.isArray(found.authors)) throw new Error(`${dir}: description and authors are required`);
    return found;
}

// Nothing in dist/plugins is touched until every plugin has bundled.
const bundles = await Promise.all(names.map(async dir => {
    const result = await build({
        entryPoints: [join(root, dir, "index.ts")],
        bundle: true,
        write: false,
        format: "iife",
        target: "es2023",
        charset: "utf8",
        logLevel: "warning",
    });
    const code = result.outputFiles[0].text;
    return [`${dir}.js`, header(metadata(dir, code)) + code];
}));

await mkdir(out, { recursive: true });
const wanted = new Set(bundles.map(([file]) => file));
await Promise.all((await readdir(out)).filter(file => file.endsWith(".js") && !wanted.has(file)).map(file => rm(join(out, file))));
await Promise.all(bundles.map(async ([file, text]) => {
    const path = join(out, file);
    if (await readFile(path, "utf8").catch(() => undefined) !== text) await writeFile(path, text);
}));

await bundleQuickCss(root);
await bundleUserPlugins(root);

console.log(`Bundled ${names.length} plugins`);
