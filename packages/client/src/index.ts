export { DaemonClient, PROTOCOL_VERSION, type ClientOptions } from "./client.ts";
export { RpcError } from "./rpcError.ts";
export type { DaemonConnection, RpcTransport } from "./transport.ts";
export { WebSocketTransport, type SocketFactory, type SocketLike } from "./webSocketTransport.ts";
