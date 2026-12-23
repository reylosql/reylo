// The writers of a parameter's value that more than one database has, each its own export, so that
// a module imports the ones its statement uses.
import type { Write } from "./statement.ts";
import { describe, ParameterError, zoned } from "./values.ts";

/** Refuses a value as the parameter `name`, saying why. */
export const refuse = (name: string, why: string): never => {
  throw new ParameterError(`Parameter "${name}" ${why}`);
};

/** A parameter no value fits, as one its type check found in two places that take nothing in common. */
export const writeNever: Write = (v, name) => refuse(name, `is never, which holds no value; got ${describe(v)}.`);

/** Binary data, a Uint8Array alone: a string means other bytes on each database. */
export const writeBytes: Write = (v, name) =>
  v instanceof Uint8Array ? v : refuse(name, `is binary data, so it takes a Uint8Array (a Buffer is one), as \`.run()\` returns one; got ${describe(v)}. ${v instanceof ArrayBuffer ? "Wrap an ArrayBuffer in one: new Uint8Array(buffer)." : "Decode base64 or hex text into one first."}`);

/** A date or a time with no zone, which takes its wall-clock text and no Date. */
export const writeWallClock: Write = (v, name) =>
  v instanceof Date
    ? refuse(name, 'has no time zone, so it takes the wall-clock text ("2026-10-12 19:06:48.282", "2026-10-12"), not a Date: drivers write a Date\'s time in different zones (the app\'s, the server\'s or UTC).')
    : typeof v === "number" && !Number.isFinite(v)
      ? refuse(name, `is a date or a time, which takes its text; got ${v}.`)
      : v;

/** An instant, whose text names its zone, as `.run()` returns one. */
export const writeInstant: Write = (v, name) =>
  v instanceof Date
    ? refuse(name, 'is a timestamptz, which takes the instant as a string that names its zone, as `.run()` returns one, not a Date: pass date.toISOString() ("2026-10-12T19:06:48.282Z").')
    : typeof v !== "string" || zoned.test(v.trim())
      ? v
      : refuse(name, `is a timestamptz, an instant, so a string for it names its zone ("2026-10-12T19:06:48.282Z", "2026-10-12 19:06:48+09"); got ${JSON.stringify(v)}, which the server would read in the session's time zone.`);
