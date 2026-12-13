export interface TranslateOptions {
  /** Schema for emulated temp tables. */
  tempEmulationSchema?: string;
  /** 8 characters, a letter first, then a-z0-9. Random per module instance when omitted. */
  sessionId?: string;
}

export type ErrorKind =
  | "UnknownDialect"
  | "UnsupportedDialect"
  | "InvalidSessionId"
  | "MultipleStatements"
  | "Parse"
  | "Engine"
  | "InvalidOption"
  | "InstanceUnusable"
  | "TooDeep"
  | "Other";

export class SqlRenderError extends Error {
  kind: ErrorKind;
  /** The construct an unsupported-construct error names, when it has one. */
  construct?: string;
}

/** Translates OHDSI SQL (T-SQL with parameters already rendered) into `target`. */
export function translate(
  sql: string,
  target: string,
  options?: TranslateOptions,
): string;

export function supportedDialects(): string[];

/**
 * Resolves once an instance that overflowed the call stack has been replaced. Calls made after
 * the replacement is ready (normally a few milliseconds) work without it.
 */
export function reinitialize(): Promise<void>;
