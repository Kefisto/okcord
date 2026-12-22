import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const BOOL = /^(true|false)$/i;
const WORD = /^\S+$/;
const SLOP = /^(?:[0-9]|[1-9][0-9]|100)$/;
const ID = /^\d{17,20}$/;

const text = (answer: string) => answer;
const boolean = (answer: string) => answer.toLowerCase() === "true";

interface SearchFilter {
    queryKey: string;
    answer: RegExp;
    parse(answer: string): string | number | boolean;
}

function makeFilter(key: string, answer: RegExp, parse: SearchFilter["parse"]): [string, SearchFilter] {
    return [key.toLowerCase(), { queryKey: key.replace(/([A-Z])/g, "_$1").toLowerCase(), answer, parse }];
}

const filters = new Map([
    makeFilter("includeNsfw", BOOL, boolean),
    makeFilter("repliedToMessageId", ID, text),
    makeFilter("repliedToUserId", ID, text),
    makeFilter("mentionsRoleId", ID, text),
    makeFilter("mentionEveryone", BOOL, boolean),
    makeFilter("embedType", WORD, text),
    makeFilter("embedProvider", WORD, text),
    makeFilter("commandId", ID, text),
    makeFilter("commandName", WORD, text),
    makeFilter("slop", SLOP, Number),
]);

/** Phoenix's search box sends a filter it does not know as text. Takes ours out of it, a wrong answer stays text. */
function extract(content: string): { content: string; found: Record<string, string | number | boolean>; } | null {
    const words = content.split(/\s+/).filter(Boolean);
    const kept: string[] = [];
    const found: Record<string, string | number | boolean> = {};
    for (let i = 0; i < words.length; i++) {
        const colon = words[i].indexOf(":");
        const filter = colon > 0 ? filters.get(words[i].slice(0, colon).toLowerCase()) : undefined;
        const own = words[i].slice(colon + 1);
        const answer = own || words[i + 1];
        if (!filter || !answer || !filter.answer.test(answer)) {
            kept.push(words[i]);
            continue;
        }
        found[filter.queryKey] = filter.parse(answer);
        if (!own) i++;
    }
    return Object.keys(found).length ? { content: kept.join(" "), found } : null;
}

function rewriteQuery(url: string): string | null {
    const [path, query] = url.split("?", 2);
    const params = new URLSearchParams(query ?? "");
    const result = extract(params.get("content") ?? "");
    if (!result) return null;
    if (result.content) params.set("content", result.content);
    else params.delete("content");
    for (const [key, value] of Object.entries(result.found)) params.set(key, String(value));
    return `${path}?${params}`;
}

function rewriteBody(search: Record<string, any>): void {
    const result = typeof search.content === "string" ? extract(search.content) : null;
    if (!result) return;
    if (result.content) search.content = result.content;
    else delete search.content;
    Object.assign(search, result.found);
}

definePlugin({
    name: "BetterSearch",
    description: "Allows you to use channel message search options that aren't normally available",
    authors: [Devs.theo],
    isVencord: true,

    onBeforeRestRequest(request) {
        if (!/^\/(?:guilds|channels|users)\/(?:\d+|@me)\/messages\/search(?:\/tabs)?(?:\?|$)/.test(request.url)) return;
        const url = rewriteQuery(request.url);
        if (url) request.url = url;
        const { body } = request;
        if (!body || typeof body !== "object") return;
        rewriteBody(body);
        for (const tab of Object.values(body.tabs ?? {})) {
            if (tab && typeof tab === "object") rewriteBody(tab as Record<string, any>);
        }
    },
});
