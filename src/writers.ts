// The writers of a parameter's value that more than one database has, each its own export, so that
// a module imports the ones its statement uses.
import type { Write } from "./statement.ts";
import { describe, ParameterError } from "./values.ts";

/** Refuses a value as the parameter `name`, saying why. */
export const refuse = (name: string, why: string): never => {
  throw new ParameterError(`Parameter "${name}" ${why}`);
};

/** Binary data, a Uint8Array alone: a string means other bytes on each database. */
export const writeBytes: Write = (v, name) =>
  v instanceof Uint8Array ? v : refuse(name, `is binary data, so it takes a Uint8Array (a Buffer is one), as \`.run()\` returns one; got ${describe(v)}. ${v instanceof ArrayBuffer ? "Wrap an ArrayBuffer in one: new Uint8Array(buffer)." : "Decode base64 or hex text into one first."}`);

/** A date or a time with no zone, which takes its wall-clock text and no Date. */
export const writeWallClock: Write = (v, name) =>
  v instanceof Date ? refuse(name, 'has no time zone, so it takes the wall-clock text ("2026-10-12 19:06:48.282", "2026-10-12"), not a Date: drivers write a Date\'s time in different zones (the app\'s, the server\'s or UTC).') : v;
