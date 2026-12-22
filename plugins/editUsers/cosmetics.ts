import { RestAPI } from "@api/RestAPI";

const enum CosmeticType {
    AvatarDecoration = 0,
    ProfileEffect = 1,
    Nameplate = 2,
    ProfileFrame = 3,
}

export const COSMETICS = [
    { key: "decoration", label: "Avatar Decoration", type: CosmeticType.AvatarDecoration },
    { key: "profileEffect", label: "Profile Effect", type: CosmeticType.ProfileEffect },
    { key: "nameplate", label: "Nameplate", type: CosmeticType.Nameplate },
    { key: "profileFrame", label: "Profile Frame", type: CosmeticType.ProfileFrame },
] as const;

export type Cosmetic = typeof COSMETICS[number]["key"];
type Cosmetics = Partial<Record<Cosmetic, CosmeticOverride>>;

export interface CosmeticOverride {
    skuId: string;
    name?: string;
    asset?: string;
    label?: string;
    palette?: string;
    /** A profile effect has an id of its own. */
    effectId?: string;
}

interface Item {
    type?: number;
    id?: string;
    sku_id?: string;
    asset?: string;
    label?: string;
    palette?: string;
    expires_at?: string | null;
}

/** Its message is for the user. */
class CosmeticError extends Error {
    name = "CosmeticError";
}

export const isSnowflake = (text: string) => /^\d{17,20}$/.test(text);

export const decorationUrl = (asset: string) =>
    `https://cdn.discordapp.com/avatar-decoration-presets/${encodeURIComponent(asset)}.png?size=64&passthrough=false`;

export function getShopSku(input: string): string | undefined {
    if (isSnowflake(input)) return input;
    return /^https:\/\/(?:(?:canary|ptb|www)\.)?discord\.com\/shop#itemSkuId=(\d{17,20})$/.exec(input)?.[1];
}

const toOverride = (item: Item, name?: string): CosmeticOverride => ({
    skuId: item.sku_id ?? "",
    name,
    asset: item.asset,
    label: item.label,
    palette: item.palette,
    effectId: item.type === CosmeticType.ProfileEffect ? item.id : undefined,
});

export async function fetchShopItem(sku: string): Promise<Cosmetics> {
    const { body: product } = await RestAPI.get<{ name?: string; items?: Item[]; }>({
        url: `/collectibles-products/${sku}`,
        query: { include_bundles: true },
    });
    const all = product?.items ?? [];
    const exact = all.filter(item => item.sku_id === sku);
    const found: Cosmetics = {};
    for (const { key, type } of COSMETICS) {
        const item = (exact.length ? exact : all).find(item => item.type === type);
        if (item) found[key] = toOverride(item, product.name);
    }
    if (!Object.keys(found).length) throw new CosmeticError("That shop item has no supported cosmetics.");
    return found;
}

const isEquipped = (item?: Item | null): item is Item => !!item && (!item.expires_at || Date.parse(item.expires_at) > Date.now());

function readCosmetics(profile: Record<string, any> | null | undefined, user: Record<string, any> | null | undefined): Cosmetics {
    const found: Cosmetics = {};
    for (const { key, type } of COSMETICS) {
        const item = (profile?.collectibles as Item[] | null | undefined)?.find(item => item.type === type && isEquipped(item));
        const equipped: Item | null | undefined = key === "decoration" ? user?.avatar_decoration_data
            : key === "nameplate" ? user?.collectibles?.nameplate
                : key === "profileEffect" ? profile?.profile_effect : undefined;
        const details = isEquipped(equipped) ? equipped : undefined;
        const skuId = item?.sku_id ?? details?.sku_id ?? details?.id;
        if (skuId || details?.asset) found[key] = { ...toOverride({ ...item, ...details, type }), skuId: skuId ?? "" };
    }
    return found;
}

export async function fetchProfileCosmetics(userId: string, guildId?: string): Promise<Cosmetics> {
    const get = (guild_id?: string) => RestAPI.get<Record<string, any>>({
        url: `/users/${userId}/profile`,
        query: { with_mutual_guilds: false, with_mutual_friends_count: false, guild_id },
    });
    const { body } = await get(guildId).catch(e => {
        if (!guildId || e?.status !== 403 && e?.status !== 404) throw e;
        return get();
    });
    const found = {
        ...readCosmetics(body.user_profile, body.user),
        ...readCosmetics(body.guild_member_profile, body.guild_member),
    };
    if (found.nameplate && !found.nameplate.asset) {
        const { nameplate } = await fetchShopItem(found.nameplate.skuId).catch((): Cosmetics => ({}));
        if (nameplate?.asset) found.nameplate = nameplate;
        else delete found.nameplate;
    }
    if (!Object.keys(found).length) throw new CosmeticError("That user has no equipped cosmetics to copy.");
    return found;
}
