// Just enough protobuf to change one message inside Discord's settings and leave every other byte alone.
const LENGTH_DELIMITED = 2;

interface Field {
    number: number;
    /** The bytes of a message, a string or a fixed number. */
    payload: number[];
    raw: number[];
    isMessage: boolean;
}

export const fromBase64 = (text: string) => Uint8Array.from(atob(text), char => char.charCodeAt(0));

export function toBase64(bytes: ArrayLike<number>): string {
    let text = "";
    for (let i = 0; i < bytes.length; i += 8192) text += String.fromCharCode(...Array.prototype.slice.call(bytes, i, i + 8192));
    return btoa(text);
}

function varint(value: number): number[] {
    const out: number[] = [];
    for (; value > 127; value = Math.floor(value / 128)) out.push(value % 128 | 128);
    out.push(value);
    return out;
}

/** A message or string field. */
export const message = (number: number, bytes: number[]) => [...varint(number * 8 + LENGTH_DELIMITED), ...varint(bytes.length), ...bytes];

/** Throws when the bytes are not protobuf. */
export function fields(bytes: ArrayLike<number>): Field[] {
    const all: number[] = Array.from(bytes);
    const out: Field[] = [];
    let at = 0;
    const read = () => {
        let value = 0;
        for (let scale = 1; ; scale *= 128) {
            if (at >= all.length || scale > 2 ** 63) throw new Error("Invalid protobuf");
            const byte = all[at++];
            value += (byte & 127) * scale;
            if (byte < 128) return value;
        }
    };
    while (at < all.length) {
        const start = at;
        const key = read();
        const wire = key % 8;
        let from = at;
        if (wire === 0) read();
        else if (wire === 1) at += 8;
        else if (wire === 5) at += 4;
        else if (wire === LENGTH_DELIMITED) {
            const length = read();
            from = at;
            at += length;
        } else throw new Error("Invalid protobuf");
        if (at > all.length) throw new Error("Invalid protobuf");
        out.push({ number: Math.floor(key / 8), payload: all.slice(from, at), raw: all.slice(start, at), isMessage: wire === LENGTH_DELIMITED });
    }
    return out;
}

/** The message in a field, null when it is not there, and the bytes of all other fields. */
export function take(bytes: ArrayLike<number>, number: number): { found: number[] | null; rest: number[]; } {
    let found: number[] | null = null;
    const rest: number[] = [];
    for (const field of fields(bytes)) {
        if (field.number === number && field.isMessage) found = [...found ?? [], ...field.payload];
        else for (const byte of field.raw) rest.push(byte);
    }
    return { found, rest };
}
