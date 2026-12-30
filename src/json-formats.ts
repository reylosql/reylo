// JSON Schema's formats, apart from the validator (src/json-schema.ts), since most schemas name
// none: a module passes them to it where its schema does.
import type { Format } from "./json-schema.ts";

const DATE = /^(\d{4})-(\d{2})-(\d{2})$/;
const TIME = /^(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:z|([+-])(\d{2}):(\d{2}))$/i;

function date(v: string): boolean {
  const m = DATE.exec(v);
  if (!m) return false;
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
  const days = [31, y % 4 === 0 && (y % 100 !== 0 || y % 400 === 0) ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
  return mo >= 1 && mo <= 12 && d >= 1 && d <= days[mo - 1]!;
}

function time(v: string): boolean {
  const m = TIME.exec(v);
  if (!m) return false;
  const [h, mi, s] = [Number(m[1]), Number(m[2]), Number(m[3])];
  if (h > 23 || mi > 59 || s > 60) return false;
  if (m[4] && (Number(m[5]) > 23 || Number(m[6]) > 59)) return false;
  // A leap second is 23:59:60 in UTC.
  if (s === 60) {
    const offset = m[4] ? (m[4] === "+" ? 1 : -1) * (Number(m[5]) * 60 + Number(m[6])) : 0;
    const utc = (((h * 60 + mi - offset) % 1440) + 1440) % 1440;
    return utc === 23 * 60 + 59;
  }
  return true;
}

/** The formats Reylo asserts (RFC 3339, RFC 4122, RFC 5321's address form loosely, RFC 3986's scheme): any other passes. */
export const formats: Format = (name, v) => {
  switch (name) {
    case "date": return date(v);
    case "time": return time(v);
    case "date-time": {
      const t = v.search(/[tT ]/);
      return t === 10 && date(v.slice(0, 10)) && time(v.slice(11));
    }
    case "uuid": return /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(v);
    case "email": return email(v);
    case "ipv4": return /^(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)$/.test(v);
    case "ipv6": return ipv6(v);
    case "uri": return uri(v);
    case "hostname": return hostname(v);
    case "regex":
      try {
        new RegExp(v, "u");
        return true;
      } catch {
        return false;
      }
    default: return true;
  }
};

// RFC 5321's mailbox, in ASCII: a dot-string or a quoted string, `@`, and a domain of letter,
// digit and hyphen labels or an address literal.
const ATOM = "[A-Za-z0-9!#$%&'*+\\-/=?^_`{|}~]+";
const DOT_STRING = /* @__PURE__ */ (() => new RegExp(`^${ATOM}(?:\\.${ATOM})*$`))();
const QUOTED = /^"(?:[\x20\x21\x23-\x5b\x5d-\x7e]|\\[\x20-\x7e])*"$/;
const LABEL = /^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?$/;

function email(v: string): boolean {
  const at = v.lastIndexOf("@");
  if (at < 1) return false;
  const local = v.slice(0, at);
  const domain = v.slice(at + 1);
  if (!(DOT_STRING.test(local) || QUOTED.test(local))) return false;
  if (domain.startsWith("[") && domain.endsWith("]")) {
    const literal = domain.slice(1, -1);
    return /^ipv6:/i.test(literal) ? ipv6(literal.slice(5)) : formats("ipv4", literal);
  }
  return domain.length <= 255 && domain.split(".").every((label) => label.length <= 63 && LABEL.test(label));
}

// RFC 3986's URI: a scheme, `:`, an authority after `//` or a path, a query and a fragment, each
// of the characters its part allows, a `%` always followed by two hexadecimal digits.
const UNRESERVED = "A-Za-z0-9\\-._~";
const SUB_DELIMS = "!$&'()*+,;=";
const PCT = "%[0-9A-Fa-f]{2}";
const PCHAR = /* @__PURE__ */ (() => `(?:[${UNRESERVED}${SUB_DELIMS}:@]|${PCT})`)();
const URI = /* @__PURE__ */ (() => new RegExp(`^([A-Za-z][A-Za-z0-9+.-]*):(?://([^/?#]*))?((?:/|${PCHAR})*)(?:\\?((?:${PCHAR}|[/?])*))?(?:#((?:${PCHAR}|[/?])*))?$`))();
const USERINFO = /* @__PURE__ */ (() => new RegExp(`^(?:[${UNRESERVED}${SUB_DELIMS}:]|${PCT})*$`))();
const REG_NAME = /* @__PURE__ */ (() => new RegExp(`^(?:[${UNRESERVED}${SUB_DELIMS}]|${PCT})*$`))();

function uri(v: string): boolean {
  const m = URI.exec(v);
  if (!m) return false;
  const authority = m[2];
  // Without an authority a path may not start with `//`.
  if (authority === undefined) return !(m[3] ?? "").startsWith("//");
  const at = authority.lastIndexOf("@");
  if (at >= 0 && !USERINFO.test(authority.slice(0, at))) return false;
  const hostport = authority.slice(at + 1);
  if (hostport.startsWith("[")) {
    const close = hostport.indexOf("]");
    if (close < 0) return false;
    const literal = hostport.slice(1, close);
    const ok = /^v[0-9a-f]+\.[A-Za-z0-9\-._~!$&'()*+,;=:]+$/i.test(literal) || ipv6(literal);
    return ok && /^(?::\d*)?$/.test(hostport.slice(close + 1));
  }
  const colon = hostport.lastIndexOf(":");
  const host = colon >= 0 ? hostport.slice(0, colon) : hostport;
  if (colon >= 0 && !/^\d*$/.test(hostport.slice(colon + 1))) return false;
  return REG_NAME.test(host);
}

// RFC 1123's host name: labels of letters, digits and hyphens, at most 63 characters each and 253
// in all. A label with `--` in its third and fourth places is an A-label (`xn--`), whose Punycode
// must decode (RFC 3492) to a U-label that IDNA 2008's contextual rules allow (RFC 5892,
// appendix A): this checks the ones for MIDDLE DOT, Greek KERAIA, Hebrew GERESH and GERSHAYIM,
// KATAKANA MIDDLE DOT, the two sets of Arabic-Indic digits, the joiners after a virama, a combining
// mark first, and the code points RFC 5892 lists as DISALLOWED exceptions. A ZERO WIDTH NON-JOINER
// that follows no virama is taken where it joins two letters of a joining script, short of the
// Unicode joining types the rule names.
function hostname(v: string): boolean {
  if (v.length === 0 || v.length > 253) return false;
  return v.split(".").every((label) => {
    if (label.length === 0 || label.length > 63 || !/^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?$/.test(label)) return false;
    if (label.slice(2, 4) !== "--") return true;
    if (label.slice(0, 2).toLowerCase() !== "xn") return false;
    const u = punycode(label.slice(4).toLowerCase());
    return u !== undefined && uLabel(u);
  });
}

const VIRAMA = new Set([0x094d, 0x09cd, 0x0a4d, 0x0acd, 0x0b4d, 0x0bcd, 0x0c4d, 0x0ccd, 0x0d3b, 0x0d3c, 0x0d4d, 0x0dca, 0x0e3a, 0x0eba, 0x0f84, 0x1039, 0x103a, 0x1714, 0x1715, 0x1734, 0x17d2, 0x1a60, 0x1b44, 0x1baa, 0x1bab, 0x1bf2, 0x1bf3, 0x2d7f, 0xa806, 0xa82c, 0xa8c4, 0xa953, 0xa9c0, 0xaaf6, 0xabed, 0x10a3f, 0x11046, 0x11070, 0x1107f, 0x110b9, 0x11133, 0x11134, 0x111c0, 0x11235, 0x112ea, 0x1134d, 0x11442, 0x114c2, 0x115bf, 0x1163f, 0x116b6, 0x1172b, 0x11839, 0x1193d, 0x1193e, 0x119e0, 0x11a34, 0x11a47, 0x11a99, 0x11c3f, 0x11d44, 0x11d45, 0x11d97, 0x11f41, 0x11f42]);
const DISALLOWED = new Set([0x0640, 0x07fa, 0x302e, 0x302f, 0x3031, 0x3032, 0x3033, 0x3034, 0x3035, 0x303b]);
const JOINING = /[\p{Script=Arabic}\p{Script=Syriac}\p{Script=Nko}\p{Script=Mongolian}\p{Script=Mandaic}\p{Script=Manichaean}\p{Script=Adlam}\p{Script=Hanifi_Rohingya}\p{Script=Sogdian}]/u;

function uLabel(label: string): boolean {
  const cps = [...label];
  if (cps.length === 0 || /^\p{M}/u.test(label) || label.slice(2, 4) === "--") return false;
  const at = (i: number) => cps[i] ?? "";
  for (let i = 0; i < cps.length; i++) {
    const c = cps[i]!.codePointAt(0)!;
    if (DISALLOWED.has(c)) return false;
    switch (c) {
      case 0x00b7: if (at(i - 1) !== "l" || at(i + 1) !== "l") return false; break;
      case 0x0375: if (!/\p{Script=Greek}/u.test(at(i + 1))) return false; break;
      case 0x05f3: case 0x05f4: if (!/\p{Script=Hebrew}/u.test(at(i - 1))) return false; break;
      case 0x30fb: if (!cps.some((x) => x !== "・" && /[\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Han}]/u.test(x))) return false; break;
      case 0x200d: if (!VIRAMA.has(at(i - 1).codePointAt(0) ?? -1)) return false; break;
      case 0x200c: {
        if (VIRAMA.has(at(i - 1).codePointAt(0) ?? -1)) break;
        let before = i - 1;
        while (before >= 0 && /\p{Mn}/u.test(at(before))) before--;
        let after = i + 1;
        while (after < cps.length && /\p{Mn}/u.test(at(after))) after++;
        if (!(JOINING.test(at(before)) && JOINING.test(at(after)))) return false;
        break;
      }
    }
  }
  const arabic = cps.some((x) => /[٠-٩]/.test(x));
  const extended = cps.some((x) => /[۰-۹]/.test(x));
  return !(arabic && extended);
}

/** RFC 3492's decoding of a Punycode string, or `undefined` where it is not one. */
function punycode(input: string): string | undefined {
  const base = 36, tMin = 1, tMax = 26, skew = 38, damp = 700;
  const delimiter = input.lastIndexOf("-");
  const output = delimiter > 0 ? [...input.slice(0, delimiter)].map((c) => c.codePointAt(0)!) : [];
  if (output.some((c) => c >= 0x80)) return undefined;
  let n = 128, i = 0, bias = 72;
  const adapt = (delta: number, points: number, first: boolean) => {
    delta = first ? Math.floor(delta / damp) : delta >> 1;
    delta += Math.floor(delta / points);
    let k = 0;
    while (delta > ((base - tMin) * tMax) >> 1) {
      delta = Math.floor(delta / (base - tMin));
      k += base;
    }
    return k + Math.floor(((base - tMin + 1) * delta) / (delta + skew));
  };
  const digit = (c: string) => (/[a-z]/.test(c) ? c.charCodeAt(0) - 97 : /[0-9]/.test(c) ? c.charCodeAt(0) - 22 : -1);
  let pos = delimiter > 0 ? delimiter + 1 : 0;
  if (pos >= input.length && delimiter <= 0) return undefined;
  while (pos < input.length) {
    const old = i;
    let w = 1;
    for (let k = base; ; k += base) {
      if (pos >= input.length) return undefined;
      const d = digit(input[pos++]!);
      if (d < 0) return undefined;
      i += d * w;
      const t = k <= bias ? tMin : k >= bias + tMax ? tMax : k - bias;
      if (d < t) break;
      w *= base - t;
      if (!Number.isSafeInteger(i) || !Number.isSafeInteger(w)) return undefined;
    }
    bias = adapt(i - old, output.length + 1, old === 0);
    n += Math.floor(i / (output.length + 1));
    i %= output.length + 1;
    if (n > 0x10ffff) return undefined;
    output.splice(i++, 0, n);
  }
  return String.fromCodePoint(...output);
}

function ipv6(v: string): boolean {
  if (!/^[0-9a-f:.]+$/i.test(v) || v.includes(":::")) return false;
  const halves = v.split("::");
  if (halves.length > 2) return false;
  const groups = (h: string) => (h === "" ? [] : h.split(":"));
  const parts = halves.flatMap(groups);
  const last = parts[parts.length - 1] ?? "";
  const v4 = last.includes(".");
  // Only at the end, so not before a `::`.
  if (v4 && (v.endsWith(":") || !formats("ipv4", last))) return false;
  const words = parts.length + (v4 ? 1 : 0);
  if (parts.slice(0, v4 ? -1 : undefined).some((g) => !/^[0-9a-f]{1,4}$/i.test(g))) return false;
  return halves.length === 2 ? words < 8 : words === 8;
}
