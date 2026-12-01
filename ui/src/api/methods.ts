// The request API's types, from the generated `Request` (each method's params) and
// `RequestReplies` (each method's reply, as the core's router declares it).
import type { Request } from './gen/Request';
import type { RequestReplies } from './gen/RequestReplies';

export type Method = Request['method'];
export type ParamsOf<M extends Method> = Extract<Request, { method: M }> extends { params: infer P } ? P : undefined;
/** `call`'s arguments after the method: its params, or none for a method without. */
export type ParamsArgs<M extends Method> = ParamsOf<M> extends undefined ? [] : [params: ParamsOf<M>];
/** What `M` answers. A bytes reply (`blobBytes`) is the transport's: an `ArrayBuffer` (the app's
 * IPC) or a `Uint8Array` (the harness socket, the website demo). */
export type ReplyOf<M extends Method> = RequestReplies[M];

/** Fails to compile when a method has no reply in the map, or the map a key no method has. */
type RepliesMatchMethods = [Exclude<Method, keyof RequestReplies>, Exclude<keyof RequestReplies, Method>] extends [never, never] ? true : never;
const repliesMatchMethods: RepliesMatchMethods = true;
void repliesMatchMethods;
