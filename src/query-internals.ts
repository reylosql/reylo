import { DecodeError, ParameterError } from "./values.ts";

/** A stream can read the module of a query built by another copy of Reylo. */
export const MODULE = Symbol.for("reylo.module");

/** Prefix Reylo's parameter and decoding errors with the SQL file. Leave driver errors alone. */
export function errorsAt(where: string) {
  return function named(error: unknown): unknown {
    if (where && (error instanceof ParameterError || error instanceof DecodeError) && !error.message.startsWith(where)) {
      const message = error.message;
      error.message = where + message;
      // V8 writes the stack when it is first read, with the message as it is then; a stack written
      // earlier (read before, or on Bun) still has the old message in its first line.
      if (typeof error.stack === "string" && !error.stack.includes(error.message)) error.stack = error.stack.replace(message, () => error.message);
    }
    return error;
  };
}
