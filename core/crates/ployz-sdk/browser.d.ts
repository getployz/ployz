import type { RpcError as RpcErrorPayload } from './generated/payloads';

export type ConnectOptions = {
  /** The browser's own Management Client key for one Machine, as a `ployz1:` Management Capability. */
  readonly capability: string;
  /** The relay both sides use. Defaults to `https://relay.ployz.dev`; an `http://` relay is for local development. */
  readonly relay?: string;
};

/**
 * Rejections are `Error & RpcErrorPayload` named `RpcError`. A key the Machine does not hold rejects with code
 * `unauthenticated` and `details.management_client` of `refused`, `revoked` or `cleared`.
 */
export type RpcError = Error & RpcErrorPayload;

/** One `tail_logs` frame. Output is decoded as UTF-8, with invalid bytes replaced. */
export type LogFrame = {
  metadata: import('./generated/payloads').LogMetadata;
  /** Decimal, since nanoseconds since the epoch overflow a JavaScript number. */
  timestamp_unix_nanos: string;
} & ({ stdout: string } | { stderr: string } | { error: string });

/** One authenticated connection to a Machine over `ployz/rpc/2`, straight from the browser through the relay. */
export interface Machine {
  /** A Machine RPC answered once, by its command (`describe_contract`, `list_containers`), resolving to the response's payload. */
  call(command: string, payload?: unknown): Promise<unknown>;
  /**
   * A streaming Machine RPC (`tail_logs`, `runtime_changes`), one frame per step. Ends when `signal` aborts.
   * A `tail_logs` frame is a {@link LogFrame}; any other stream's frame is its JSON as the Machine sent it.
   */
  stream(command: string, payload?: unknown, options?: { signal?: AbortSignal }): AsyncIterable<unknown>;
  /** Close once the calls in flight end. */
  close(): Promise<void>;
}

export declare function connect(options: ConnectOptions): Promise<Machine>;
