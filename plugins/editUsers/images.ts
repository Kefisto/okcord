import { createStore, get, set, del, entries } from "@api/DataStore";
import { pickFiles, pickJson, saveJson } from "@api/Files";
import { canvas, decode, encodeGif, encodePng } from "@api/Images";

export type ImageKind = "avatar" | "banner";
/** A picture as a data address, the way Phoenix takes it in place of one on the web. */
export type UserImages = Partial<Record<ImageKind, string>>;
/** Null removes a picture. */
export type ImageChanges = Partial<Record<ImageKind, string | null>>;

const KINDS = ["avatar", "banner"] as const;
const IMAGE_TYPES = ".png,.jpg,.jpeg,.gif,.webp";
const DATA_HEADER = /^data:image\/(png|jpeg|gif|webp);base64,/;
const MOST_FILE_BYTES = 8 * 1024 * 1024;
/** Phoenix copies the address of a picture whenever it draws it, so what it gets is no larger than what it shows. */
const LIMITS = {
    avatar: { side: 160, bytes: 256 * 1024 },
    banner: { side: 680, bytes: 1024 * 1024 },
} as const;

/** Its message is for the user. */
export class ImageError extends Error {
    name = "ImageError";
}

const store = createStore("VencordEditUsers", "images");
const loaded = new Map<string, UserImages>();

export const getImages = (userId: string): UserImages => loaded.get(userId) ?? {};
export const usersWithImages = (): string[] => [...loaded.keys()];

function keep(userId: string, images: UserImages): boolean {
    if (images.avatar || images.banner) {
        loaded.set(userId, images);
        return true;
    }
    loaded.delete(userId);
    return false;
}

export async function loadImages(): Promise<void> {
    for (const [userId, images] of await entries<UserImages>(store)) keep(userId, images ?? {});
}

export async function saveImages(userId: string, changes: ImageChanges): Promise<void> {
    const images: UserImages = { ...await get<UserImages>(userId, store) };
    for (const kind of KINDS) {
        const change = changes[kind];
        if (change === undefined) continue;
        if (change) images[kind] = change;
        else delete images[kind];
    }
    if (keep(userId, images)) await set(userId, images, store);
    else await del(userId, store);
}

function toBase64(bytes: Uint8Array): string {
    let binary = "";
    for (let i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
    return btoa(binary);
}

/** With pauses, as a plugin may only run for two seconds at a time. */
async function fromBase64(base64: string): Promise<Uint8Array> {
    if (base64.length > MOST_FILE_BYTES * 4 / 3 + 4) throw new ImageError("Images must be 8 MB or smaller.");
    let binary: string;
    try {
        binary = atob(base64);
    } catch {
        throw new ImageError("The backup contains an invalid image URL.");
    }
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) {
        if (i && i % 1_000_000 === 0) await new Promise<void>(resume => setTimeout(resume));
        bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
}

/** Scales a picture down to what Phoenix shows. A GIF that stays too large keeps its first frame. */
export async function prepareImage(bytes: Uint8Array, kind: ImageKind): Promise<string> {
    if (!bytes.length || bytes.length > MOST_FILE_BYTES) throw new ImageError("Images must be 8 MB or smaller.");
    let frames: Equicord.ImageFrame[];
    try {
        frames = await decode(bytes);
    } catch {
        throw new ImageError("The selected file could not be decoded as an image.");
    }
    const { side, bytes: most } = LIMITS[kind];
    const resize = async (frame: Equicord.ImageFrame, limit: number) => {
        const scale = Math.min(1, limit / Math.max(frame.width, frame.height));
        if (scale === 1) return frame;
        const [width, height] = [frame.width, frame.height].map(length => Math.max(1, Math.round(length * scale)));
        return { ...await canvas(width, height, [{ image: frame, x: 0, y: 0, width, height }]), delay: frame.delay };
    };
    if (frames.length > 1) {
        for (const limit of [side, side / 2]) {
            const resized: Equicord.ImageFrame[] = [];
            for (const frame of frames) resized.push(await resize(frame, limit));
            const gif = await encodeGif(resized);
            if (gif.length <= most) return `data:image/gif;base64,${toBase64(gif)}`;
        }
    }
    for (let limit: number = side; limit >= 32; limit /= 2) {
        const png = await encodePng(await resize(frames[0], limit));
        if (png.length <= most) return `data:image/png;base64,${toBase64(png)}`;
    }
    throw new ImageError("The selected image is too large.");
}

/** Null when nothing was picked. */
export async function pickImage(kind: ImageKind): Promise<string | null> {
    const file = (await pickFiles({ accept: IMAGE_TYPES }))?.[0];
    return file ? prepareImage(file.bytes, kind) : null;
}

export async function exportImages(): Promise<boolean> {
    return saveJson("edit-users-images.json", JSON.stringify(Object.fromEntries(loaded)));
}

/** Reads a backup of this plugin or of Vencord's and says how many users it had. Null when nothing was picked. */
export async function importImages(): Promise<number | null> {
    const text = await pickJson();
    if (text === null) return null;
    const backup: unknown = JSON.parse(text);
    if (!backup || typeof backup !== "object" || Array.isArray(backup)) throw new ImageError("The backup must be a JSON object mapping user IDs to images.");
    const read = new Map<string, ImageChanges>();
    for (const [userId, data] of Object.entries(backup)) {
        if (!/^\d{17,20}$/.test(userId)) throw new ImageError("The backup contains an invalid user ID.");
        // Older backups hold one kind of picture each.
        const entry: Record<string, unknown> = typeof data === "string" ? { avatar: data } : data ?? {};
        const images: ImageChanges = {};
        for (const kind of KINDS) {
            if (entry[kind] === undefined) continue;
            const url = String(entry[kind]);
            const header = DATA_HEADER.exec(url)?.[0];
            if (!header) throw new ImageError("The backup contains an invalid image URL.");
            images[kind] = await prepareImage(await fromBase64(url.slice(header.length)), kind);
        }
        if (!images.avatar && !images.banner) throw new ImageError("Each backup entry must contain an avatar or banner.");
        read.set(userId, images);
    }
    for (const [userId, images] of read) await saveImages(userId, images);
    return read.size;
}
