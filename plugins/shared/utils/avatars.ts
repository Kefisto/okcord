interface AvatarUser {
    readonly id: string;
    readonly avatar?: string | null;
}

/** The default avatar of a user without one of their own. */
export function getDefaultAvatarUrl(userId: string): string {
    const index = /^\d+$/.test(userId) ? (BigInt(userId) >> 22n) % 6n : 0n;
    return `https://cdn.discordapp.com/embed/avatars/${index}.png`;
}

export function getUserAvatarUrl(user: AvatarUser, size = 64, member?: { guildId?: string | null; avatar?: string | null; }): string {
    const [path, hash] = member?.guildId && member.avatar
        ? [`guilds/${member.guildId}/users/${user.id}/avatars`, member.avatar]
        : [`avatars/${user.id}`, user.avatar];
    if (!hash) return getDefaultAvatarUrl(user.id);
    return `https://cdn.discordapp.com/${path}/${hash}.${hash.startsWith("a_") ? "gif" : "png"}?size=${size}`;
}
