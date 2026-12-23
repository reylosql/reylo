// The binary forms Bun.sql's `.raw()` hands over on Postgres, each written as the text the server
// writes for the value, which the column's reader then reads as on every other driver.
import { hexText } from "./postgres-values.ts";
import { civilFromDays, DecodeError } from "./values.ts";

/**
 * The types Bun.sql 1.4.4 and later read in binary in a `.raw()` query that has parameters, on a
 * client that prepares its statements; a simple query's results, and every other type, are text
 * (Bun's docs, "`.raw()` format", and its `Tag::is_binary_in`).
 */
export const BUN_BINARY: ReadonlySet<number> = new Set([16, 17, 23, 700, 701, 1083, 1114, 1184, 1007, 1021, 1700]);

const notBinary = (name: string, oid: number, bytes: number) =>
  new DecodeError(`Column "${name}" came from Bun.sql in ${bytes} bytes, which is not the binary form of its type (oid ${oid}) that Bun's .raw() hands over for it. Reylo refuses it rather than misread it: run the query on a client made with prepare: false, whose results are text.`);

/** A value of the type `oid` that Bun.sql handed over in binary as the text the server writes for it. */
export function binaryText(oid: number, v: Uint8Array, name: string): string {
  const view = (length?: number) => {
    if (length !== undefined && v.byteLength !== length) throw notBinary(name, oid, v.byteLength);
    return new DataView(v.buffer, v.byteOffset, v.byteLength);
  };
  switch (oid) {
    case 16:
      return view(1).getUint8(0) ? "t" : "f";
    case 17:
      return hexText(v);
    case 23:
      return String(view(4).getInt32(0));
    case 700:
      return float4Text(view(4).getFloat32(0));
    case 701:
      return floatText(view(8).getFloat64(0));
    case 1083:
      return timeText(view(8));
    case 1114:
    case 1184:
      return timestampText(view(8), oid === 1184);
    case 1700:
      return numericText(view(), name);
    case 1007:
    case 1021:
      return arrayText(view(), oid === 1007 ? (d, at) => String(d.getInt32(at)) : (d, at) => float4Text(d.getFloat32(at)), oid === 1007 ? 23 : 700, name);
    default:
      throw notBinary(name, oid, v.byteLength);
  }
}

/** A float8 as Postgres writes it: with an exponent from 1e15, so that no digits alone read as an integer past 2^53, which a double rounds. */
export const floatText = (f: number): string => (Object.is(f, -0) ? "-0" : Math.abs(f) >= 1e15 && Math.abs(f) < Infinity ? f.toExponential() : String(f));

/** A float4 as Postgres writes it: the shortest text that reads back as the same 32-bit float. */
function float4Text(f: number): string {
  if (!f) return floatText(f);
  for (let p = 1; p <= 9; p++) {
    const n = +f.toPrecision(p);
    if (Math.fround(n) === f) return floatText(n);
  }
  return floatText(f);
}

/** A signed 64-bit integer, exact: as a number where it fits, else through a BigInt. */
function int64(d: DataView, at = 0): number | bigint {
  const hi = d.getInt32(at);
  return hi > -0x200000 && hi < 0x200000 ? hi * 4294967296 + d.getUint32(at + 4) : d.getBigInt64(at);
}

/** Whole units of `per` in `v` and what is left, floored, for a number or a BigInt. */
function divide(v: number | bigint, per: number): [number, number] {
  if (typeof v === "number") {
    const q = Math.floor(v / per);
    return [q, v - q * per];
  }
  const p = BigInt(per);
  let q = v / p;
  if (v % p < 0n) q -= 1n;
  return [Number(q), Number(v - q * p)];
}

const two = (n: number) => (n < 10 ? `0${n}` : String(n));
const fraction = (us: number) => (us === 0 ? "" : `.${String(us).padStart(6, "0").replace(/0+$/, "")}`);
const clock = (seconds: number, us: number) => `${two(Math.floor(seconds / 3600))}:${two(Math.floor(seconds / 60) % 60)}:${two(seconds % 60)}${fraction(us)}`;

/** A time, microseconds since midnight, as Postgres writes it: `12:00:01.5`, up to `24:00:00`. */
function timeText(d: DataView): string {
  const [seconds, us] = divide(int64(d), 1e6);
  return clock(seconds, us);
}

/** Days from 1970-01-01 to 2000-01-01, Postgres's epoch. */
const POSTGRES_EPOCH_DAYS = 10957;

/**
 * A timestamp, microseconds since 2000-01-01, as Postgres writes it in DateStyle ISO, a year before 1
 * with ` BC`; a timestamptz in UTC with `+00`; and each infinity as its word.
 */
function timestampText(d: DataView, zoned: boolean): string {
  const hi = d.getInt32(0), lo = d.getUint32(4);
  if (hi === 0x7fffffff && lo === 0xffffffff) return "infinity";
  if (hi === -0x80000000 && lo === 0) return "-infinity";
  const [seconds, us] = divide(int64(d), 1e6);
  const [days, sod] = divide(seconds, 86400);
  const [y, m, day] = civilFromDays(days + POSTGRES_EPOCH_DAYS);
  const year = y > 0 ? String(y).padStart(4, "0") : String(1 - y).padStart(4, "0");
  return `${year}-${two(m)}-${two(day)} ${clock(sod, us)}${zoned ? "+00" : ""}${y > 0 ? "" : " BC"}`;
}

/** A numeric as Postgres writes it: its base-10000 digits, its weight and its display scale. */
function numericText(d: DataView, name: string): string {
  if (d.byteLength < 8) throw notBinary(name, 1700, d.byteLength);
  const ndigits = d.getUint16(0), weight = d.getInt16(2), sign = d.getUint16(4), dscale = d.getUint16(6);
  if (d.byteLength !== 8 + 2 * ndigits) throw notBinary(name, 1700, d.byteLength);
  if (sign === 0xc000) return "NaN";
  if (sign === 0xd000) return "Infinity";
  if (sign === 0xf000) return "-Infinity";
  const digit = (k: number) => (k >= 0 && k < ndigits ? d.getUint16(8 + 2 * k) : 0);
  let whole = "";
  for (let k = 0; k <= weight; k++) whole += k === 0 ? String(digit(k)) : String(digit(k)).padStart(4, "0");
  let frac = "";
  for (let k = weight + 1; frac.length < dscale; k++) frac += String(digit(k)).padStart(4, "0");
  return `${sign === 0x4000 ? "-" : ""}${whole || "0"}${dscale > 0 ? `.${frac.slice(0, dscale)}` : ""}`;
}

/** An array of int4 or float4 in Postgres's binary form as its text: `{1,NULL}`, nested by dimension, with its bounds where one is not 1. */
function arrayText(d: DataView, element: (d: DataView, at: number) => string, elementOid: number, name: string): string {
  const fail = () => notBinary(name, elementOid === 23 ? 1007 : 1021, d.byteLength);
  if (d.byteLength < 12) throw fail();
  const ndim = d.getInt32(0);
  if (ndim === 0) return "{}";
  if (d.getInt32(8) !== elementOid || d.byteLength < 12 + 8 * ndim) throw fail();
  const dims: number[] = [], lower: number[] = [];
  for (let k = 0; k < ndim; k++) {
    dims.push(d.getInt32(12 + 8 * k));
    lower.push(d.getInt32(16 + 8 * k));
  }
  let at = 12 + 8 * ndim;
  const level = (k: number): string => {
    const parts: string[] = [];
    for (let i = 0; i < dims[k]!; i++) {
      if (k + 1 < ndim) {
        parts.push(level(k + 1));
        continue;
      }
      if (at + 4 > d.byteLength) throw fail();
      const length = d.getInt32(at);
      at += 4;
      if (length === -1) parts.push("NULL");
      else {
        if (length !== 4 || at + 4 > d.byteLength) throw fail();
        parts.push(element(d, at));
        at += 4;
      }
    }
    return `{${parts.join(",")}}`;
  };
  const text = level(0);
  if (at !== d.byteLength) throw fail();
  return lower.every((l) => l === 1) ? text : `${lower.map((l, k) => `[${l}:${l + dims[k]! - 1}]`).join("")}=${text}`;
}
