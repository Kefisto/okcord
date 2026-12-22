import { RestAPI } from "@api/RestAPI";

export interface UploadFile {
    name: string;
    bytes: Uint8Array;
}

export type UploadedFile = {
    id: string;
    filename: string;
    uploaded_filename: string;
};

/** Puts files where Discord takes them from, for the `attachments` of a message that is sent or edited next. */
export async function uploadFiles(channelId: string, files: readonly UploadFile[]): Promise<UploadedFile[]> {
    const { body } = await RestAPI.post<{ attachments: { id: string | number; upload_url: string; upload_filename: string; }[]; }>({
        url: `/channels/${channelId}/attachments`,
        body: { files: files.map(({ name, bytes }, i) => ({ filename: name, file_size: bytes.length, id: String(i), is_clip: false })) },
    });
    return Promise.all(body.attachments.map(async ({ id, upload_url, upload_filename }, i) => {
        const { ok } = await fetch(upload_url, { method: "PUT", body: files[i].bytes });
        if (!ok) throw new Error("Discord did not take the file.");
        return { id: String(id), filename: files[i].name, uploaded_filename: upload_filename };
    }));
}
