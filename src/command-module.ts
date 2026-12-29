// The module a `.sql` file loads as inside a command of its own project file, where its query
// can't be typed: a script that prints `direct_url` runs before the database it names is known, and
// may import the app's code, whose `.sql` files are imported with it. It loads, so that the script
// runs, and says why it isn't a query to whatever would run it.

/** The module of the file whose text is `raw`, each use of whose query throws `message`. */
export function commandModule(raw: string, message: string): string {
  // What an app's modules do with a query as they load runs nothing: a clause names a column, `$` and
  // its name, `.extend()` gives a query again, and `.bindParams()` one with its parameters. `then` is
  // read off whatever is awaited. Node shows the line that throws, so the message has a line of its own.
  return `const raw = ${JSON.stringify(raw)};
const message = ${JSON.stringify(message)};
const refuse = () => { throw new Error(message); };
const query = new Proxy({ raw, then: undefined, extend: () => query, bindParams: (params = {}) => ({ query, params }) }, {
  get: (own, name) => name in own ? own[name] : typeof name === "string" && name[0] === "$" ? { [Symbol.for("reylo.column")]: name.slice(1) } : refuse(),
  has: refuse,
  ownKeys: refuse,
});
const sql = new Proxy({}, { get: refuse, has: refuse, ownKeys: refuse });
export { raw, sql, sql as params };
export default query;
`;
}
