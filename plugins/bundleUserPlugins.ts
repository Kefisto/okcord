import { build } from "esbuild";
import { mkdir, readFile, readdir, writeFile } from "fs/promises";
import { join } from "path";
import { transform } from "sucrase";

/** Bundles the compiler of user plugins with the shared modules they can import into one file for the loader. */
export async function bundleUserPlugins(root: string) {
    const shared: Record<string, string> = {};
    for (const folder of ["api", "utils"]) {
        const files = await readdir(join(root, "shared", folder), { recursive: true });
        for (const file of files.filter(file => file.endsWith(".ts")).sort()) {
            const path = `@${folder}/${file.replaceAll("\\", "/").slice(0, -3)}`;
            const { code } = transform(await readFile(join(root, "shared", folder, file), "utf8"), {
                transforms: ["typescript", "imports"],
                disableESTransforms: true,
                production: true,
            });
            shared[path] = code;
        }
    }
    const result = await build({
        entryPoints: [join(root, "userPlugins", "compile.ts")],
        bundle: true,
        write: false,
        minify: true,
        format: "iife",
        globalName: "compiler",
        target: "es2023",
        charset: "utf8",
        logLevel: "warning",
        define: { SHARED: "SHARED" },
        banner: { js: `const SHARED = ${JSON.stringify(shared)};` },
    });
    const out = join(root, "../dist/user-plugins");
    const path = join(out, "compile.js");
    const text = result.outputFiles[0].text;
    await mkdir(out, { recursive: true });
    if (await readFile(path, "utf8").catch(() => undefined) !== text) await writeFile(path, text);
}
