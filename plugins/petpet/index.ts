import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, sendBotMessage } from "@api/Commands";
import { attachFiles } from "@api/Files";
import { canvas, decode, encodeGif } from "@api/Images";
import { RestAPI } from "@api/RestAPI";
import { migratePluginSettings } from "@api/Settings";
import { DraftType, UploadAttachmentStore, UploadManager } from "@api/Stores";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin from "@utils/types";

const DEFAULT_DELAY = 20;
const DEFAULT_RESOLUTION = 128;
const MOST_RESOLUTION = 1024;
const FRAMES = 10;

let frames: Promise<Equicord.ImageFrame[]> | null = null;

async function download(url: string): Promise<Uint8Array> {
    try {
        const response = await fetch(url);
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        return await response.bytes();
    } catch {
        throw new Error("The image could not be loaded.");
    }
}

async function loadImage(url: string): Promise<Equicord.ImageFrame> {
    return (await decode(await download(url)))[0];
}

async function loadFrames(): Promise<Equicord.ImageFrame[]> {
    const files = await Promise.all(Array.from({ length: FRAMES }, (_, i) => download(`https://raw.githubusercontent.com/VenPlugs/petpet/main/frames/pet${i}.gif`)));
    const loaded: Equicord.ImageFrame[] = [];
    // Only two images are decoded at a time.
    for (const file of files) loaded.push((await decode(file))[0]);
    return loaded;
}

function getFrames(): Promise<Equicord.ImageFrame[]> {
    frames ??= loadFrames();
    frames.catch(() => frames = null);
    return frames;
}

async function avatarUrl(userId: string, guildId: string | undefined): Promise<string> {
    const cdn = "https://cdn.discordapp.com";
    if (guildId) {
        const member = await RestAPI.get({ url: `/guilds/${guildId}/members/${userId}` }).catch(() => null);
        if (member?.body?.avatar) return `${cdn}/guilds/${guildId}/users/${userId}/avatars/${member.body.avatar}.png?size=1024`;
    }
    const { body: user } = await RestAPI.get({ url: `/users/${userId}` });
    if (user.avatar) return `${cdn}/avatars/${userId}/${user.avatar}.png?size=1024`;
    const index = user.discriminator && user.discriminator !== "0" ? Number(user.discriminator) % 5 : Number((BigInt(userId) >> 22n) % 6n);
    return `${cdn}/embed/avatars/${index}.png`;
}

async function resolveImage(options: Equicord.CommandArgument[], ctx: Equicord.CommandContext): Promise<Equicord.ImageFrame | null> {
    for (const option of options) {
        switch (option.name) {
            case "image": {
                const upload = UploadAttachmentStore.getUpload(ctx.channel.id, option.name, DraftType.SlashCommand);
                if (!upload) break;
                if (!upload.isImage) throw new Error("Upload is not an image.");
                return (await decode(await upload.item.file.bytes()))[0];
            }
            case "url":
                return loadImage(option.value);
            case "user": {
                const ownAvatar = findOption(options, "no-server-pfp", false);
                const url = await avatarUrl(option.value, ownAvatar ? undefined : ctx.guild?.id).catch(() => {
                    throw new Error("Failed to fetch user.");
                });
                return loadImage(url);
            }
        }
    }
    return null;
}

async function pet(image: Equicord.ImageFrame, resolution: number, delay: number): Promise<Uint8Array> {
    const hands = await getFrames();
    const output: Equicord.ImageFrame[] = [];
    for (let i = 0; i < FRAMES; i++) {
        const j = i < FRAMES / 2 ? i : FRAMES - i;
        const width = 0.8 + j * 0.02;
        const height = 0.8 - j * 0.05;
        const x = (1 - width) * 0.5 + 0.1;
        const y = 1 - height - 0.08;
        const px = (part: number) => Math.round(part * resolution);
        const frame = await canvas(resolution, resolution, [
            { image, x: px(x), y: px(y), width: Math.max(px(width), 1), height: Math.max(px(height), 1) },
            { image: hands[i], x: 0, y: 0, width: resolution, height: resolution },
        ]);
        output.push({ ...frame, delay });
    }
    return encodeGif(output);
}

migratePluginSettings("PetPet", "petpet");

definePlugin({
    name: "PetPet",
    description: "Adds a /petpet slash command to create headpet gifs from any image",
    tags: ["Fun", "Commands"],
    authors: [Devs.Ven, Devs.u32],
    isVencord: true,

    commands: [
        {
            inputType: ApplicationCommandInputType.BUILT_IN,
            name: "petpet",
            description: "Create a petpet gif. You can only specify one of the image options",
            options: [
                {
                    name: "delay",
                    description: "The delay between each frame in ms. Rounded to nearest 10ms. Defaults to the minimum value of 20.",
                    type: ApplicationCommandOptionType.INTEGER,
                },
                {
                    name: "resolution",
                    description: `Resolution for the gif, up to ${MOST_RESOLUTION}. Defaults to ${DEFAULT_RESOLUTION}.`,
                    type: ApplicationCommandOptionType.INTEGER,
                },
                { name: "image", description: "Image attachment to use", type: ApplicationCommandOptionType.ATTACHMENT },
                { name: "url", description: "URL to fetch image from", type: ApplicationCommandOptionType.STRING },
                { name: "user", description: "User whose avatar to use as image", type: ApplicationCommandOptionType.USER },
                {
                    name: "no-server-pfp",
                    description: "Use the normal avatar instead of the server specific one when using the 'user' option",
                    type: ApplicationCommandOptionType.BOOLEAN,
                },
            ],
            async execute(options, ctx) {
                const channelId = ctx.channel.id;
                const answer = (content: string) => void sendBotMessage(channelId, { content });
                try {
                    const delay = findOption(options, "delay", DEFAULT_DELAY);
                    if (delay < 20) return answer("Delay must be at least 20.");
                    const resolution = findOption(options, "resolution", DEFAULT_RESOLUTION);
                    if (resolution < 1 || resolution > MOST_RESOLUTION) return answer(`Resolution must be between 1 and ${MOST_RESOLUTION}.`);
                    const image = await resolveImage(options, ctx);
                    if (!image) return answer("No Image specified!");
                    const bytes = await pet(image, resolution, delay);
                    if (!attachFiles([{ name: "petpet.gif", bytes }])) answer("The gif could not be added to the message box.");
                } catch (e) {
                    log.error("Failed to make a petpet gif", e);
                    answer(e instanceof Error ? e.message : "Failed to make the gif.");
                } finally {
                    UploadManager.clearAll(channelId, DraftType.SlashCommand);
                }
            },
        },
    ],
});
