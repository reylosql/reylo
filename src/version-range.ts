// Whether an analysis one version of Reylo made can be read by another.
import { REYLO_VERSION } from "./version.ts";

const SEMVER = /^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

function parseSemver(value: string): [number, number, number] | undefined {
  const match = SEMVER.exec(value);
  if (!match) return undefined;
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

/**
 * Checks a received Reylo package version against `expected` (defaults to the installed
 * `REYLO_VERSION`), matching `0.minor` before 1.0 and `major` from 1.0 onward. Descriptor fields
 * may still change within that range.
 */
export function isCompatibleVersion(received: string, expected: string = REYLO_VERSION): boolean {
  const got = parseSemver(received);
  const want = parseSemver(expected);
  if (!got || !want) return false;
  return want[0] === 0 ? got[0] === 0 && got[1] === want[1] : got[0] === want[0];
}

/** The versions `isCompatibleVersion` takes for `expected`, as a message names them. */
export function expectedVersionRange(expected: string): string {
  const want = parseSemver(expected);
  if (!want) return expected;
  return want[0] === 0 ? `0.${want[1]}.x` : `${want[0]}.x`;
}
