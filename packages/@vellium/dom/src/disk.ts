// SPDX-License-Identifier: MIT
// What a Blob is made of: bytes in memory and ranges of files of the user, which the host reads when a script asks for them.

import { DOMException } from "./events.js";

export type Bytes = Uint8Array<ArrayBuffer>;
/** What the host gives for a file. A script cannot make one, and never sees it. */
export type FileHandle = object;
type Range = [file: FileHandle, start: number, end: number];
/** Bytes, or several pieces when some of them are on disk. */
export type BlobData = Bytes | (Bytes | Range)[];
/** A file or folder as the host tells of it. The path goes from the folder that the user chose. */
export type FileInfo = [name: string, type: string, modified: number, size: number, file: FileHandle, folder: boolean, path: string];

export type DiskHost = {
  /** Asks a listing for its next batch. */
  fetchCredit(id: number, amount: number): void;
  /** Each of these answers through the listener of `id`. */
  fileRead?(id: number, file: FileHandle, start: number, end: number): void;
  fileRenew?(id: number, file: FileHandle): void;
  folderList?(id: number, folder: FileHandle, deep: boolean): void;
  fileSame?(a: FileHandle, b: FileHandle): boolean;
};
type Subscribe = (listener: (kind: string, payload: unknown) => void) => number;

/** The most that one read brings into memory. */
const READ = 64 * 1024 * 1024;
const PROGRESS_READ = 4 * 1024 * 1024;
export const STREAM_READ = 256 * 1024;

const messages: Record<string, string> = {
  NotFoundError: "A requested file or directory could not be found at the time an operation was processed.",
  NotReadableError: "The requested file could not be read, typically due to permission problems that have occurred after a " +
    "reference to a file was acquired.",
};

let host: Required<DiskHost>;
let subscribe: Subscribe;
let release: (id: number) => void;

/** Connects the files of this realm to the host. */
export function installDisk(disk: DiskHost, listen: Subscribe, forget: (id: number) => void): void {
  if (disk.fileRead === undefined) return;
  host = disk as Required<DiskHost>;
  subscribe = listen;
  release = forget;
}

function request(send: (id: number) => void, receive: (kind: string, payload: unknown) => boolean): Promise<void> {
  return new Promise((resolve, reject) => {
    const id = subscribe((kind, payload) => {
      if (kind !== "unreadable" && !receive(kind, payload)) return;
      release(id);
      if (kind === "unreadable") reject(new DOMException(messages[payload as string], payload as string));
      else resolve();
    });
    send(id);
  });
}

async function readRange([file, start, end]: Range): Promise<Bytes> {
  let bytes: Bytes;
  await request(id => host.fileRead(id, file, start, end), (_, payload) => { bytes = payload as Bytes; return true; });
  return bytes!;
}

/** The files and folders in a folder, or every file below it, given in batches. */
export function listFolder(folder: FileHandle, deep: boolean, each: (files: FileInfo[]) => void): Promise<void> {
  let id: number;
  return request(request => host.folderList(id = request, folder, deep), (kind, payload) => {
    if (kind === "listed") {
      each(payload as FileInfo[]);
      host.fetchCredit(id, 1);
    }
    return kind === "end";
  });
}

/** A file as it is now. */
export async function renewFile(file: FileHandle): Promise<FileInfo> {
  let info: FileInfo;
  await request(id => host.fileRenew(id, file), (kind, payload) => {
    if (kind === "listed") [info] = payload as FileInfo[];
    return kind === "end";
  });
  return info!;
}

/** The file that data is the whole of, if it is just one. */
export function fileOf(data: BlobData | undefined): FileHandle | undefined {
  const part = data instanceof Uint8Array || data?.length !== 1 ? undefined : data[0];
  return part instanceof Uint8Array ? undefined : part?.[0];
}

export function sameFile(a: BlobData | undefined, b: BlobData | undefined): boolean {
  const [first, second] = [fileOf(a), fileOf(b)];
  return first !== undefined && second !== undefined && host.fileSame(first, second);
}

function partSize(part: Bytes | Range): number { return part instanceof Uint8Array ? part.length : part[2] - part[1]; }

export function dataSize(data: BlobData): number {
  return data instanceof Uint8Array ? data.length : data.reduce((size, part) => size + partSize(part), 0);
}

export function combine(chunks: Uint8Array[], length: number): Bytes {
  const result = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    result.set(chunk, offset);
    offset += chunk.length;
  }
  return result;
}

/** One after the other, as a copy. Pieces in memory that follow each other are copied into one. */
export function joinData(all: BlobData[]): BlobData {
  if (all.every(data => data instanceof Uint8Array)) return combine(all, all.reduce((size, bytes) => size + bytes.length, 0));
  const joined: (Bytes | Range)[] = [];
  let memory: Bytes[] = [];
  const flush = () => {
    if (memory.length !== 0) joined.push(combine(memory, memory.reduce((size, bytes) => size + bytes.length, 0)));
    memory = [];
  };
  for (const part of all.flatMap((data): (Bytes | Range)[] => data instanceof Uint8Array ? [data] : data)) {
    if (part instanceof Uint8Array) memory.push(part);
    else {
      flush();
      joined.push(part);
    }
  }
  flush();
  return joined;
}

/** The data from `start` to `end`, which count as in `Blob.slice`. */
export function sliceData(data: BlobData, start?: number, end?: number): BlobData {
  if (data instanceof Uint8Array) return data.subarray(start, end);
  const size = dataSize(data);
  const offset = (value: number | undefined, otherwise: number) => {
    const number = value === undefined ? otherwise : Math.trunc(Number(value)) || 0;
    return number < 0 ? Math.max(0, size + number) : Math.min(number, size);
  };
  const from = offset(start, 0), to = offset(end, size);
  let at = 0;
  const parts = data.flatMap((part): (Bytes | Range)[] => {
    const length = partSize(part), first = Math.max(0, from - at), last = Math.min(length, to - at);
    at += length;
    if (first >= last) return [];
    return [part instanceof Uint8Array ? part.subarray(first, last) : [part[0], part[1] + first, part[1] + last]];
  });
  return parts.some(part => !(part instanceof Uint8Array)) ? parts : joinData(parts as Bytes[]);
}

/** Gives data in chunks of at most `limit` bytes, and reads the next when it is asked for. */
export async function* readChunks(data: Exclude<BlobData, Bytes>, limit: number): AsyncGenerator<Bytes, void> {
  for (const part of data) {
    if (part instanceof Uint8Array) yield part.slice();
    else {
      let [file, at, end] = part;
      do {
        const next = Math.min(end, at + limit);
        yield await readRange([file, at, next]);
        at = next;
      } while (at < end);
    }
  }
}

/** A copy of all the data. `progress` hears how much there is so far. */
export async function readData(data: BlobData, progress?: (loaded: number) => void): Promise<Bytes> {
  if (data instanceof Uint8Array) return data.slice();
  const size = dataSize(data), limit = progress === undefined ? READ : PROGRESS_READ;
  let result: Bytes | undefined, loaded = 0;
  for await (const chunk of readChunks(data, limit)) {
    if (chunk.length === size) result = chunk;
    else {
      try {
        result ??= new Uint8Array(size);
      } catch {
        throw new DOMException(messages.NotReadableError, "NotReadableError");
      }
      result.set(chunk, loaded);
    }
    loaded += chunk.length;
    progress?.(loaded);
  }
  return result ?? new Uint8Array();
}
