// The types a project may ask for a `String` of (`rust.codecs`), which each matrix sends through one with `--text`,
// with no date or decimal library on.

/** Whether a type's value, or each bound of it, may be a text. */
export const hasText = (type: string): boolean => /^(?:numeric|decimal|money|smallmoney|date|time|interval|smalldatetime|(?:num|date|ts|tstz)(?:multi)?range|price|stamp|span|cents|second)/i.test(type);

/** What a run's dates and times are: jiff's, or those of the library its flag names, or texts. */
export const datesOf = (flags: string[]): "jiff" | "chrono" | "time" | "text" => (["chrono", "time", "text"] as const).find((of) => flags.includes(`--${of}`)) ?? "jiff";

/** The project file that asks for the text of each. */
export const project = (more = ""): string => `${more}rust:
  codecs: { ${["decimal", "date", "time", "datetime", "instant", "zoned_datetime", "duration"].map((kind) => `${kind}: String`).join(", ")} }
`;
