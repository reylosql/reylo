// @planetscale/database through ps-http-sim (porg-dm-ps-sim, PlanetScale's HTTP API in front of
// the MySQL 8.4 container): a connect() Connection, a Client, conn.transaction(tx => ...), and a
// Connection inside BEGIN/COMMIT by hand, whose session the simulator reports as PlanetScale does.
import { args, callbackTx, manualTx, notRun, rawSavepoint, requireFrom, runJob } from "../lib/harness.ts";

const a = args();
const meta = { pkg: "@planetscale/database", version: a.version!, target: "MySQL 8.4 via ps-http-sim" };
const url = `http://root:porg@${process.env.DM_PS_SIM ?? "127.0.0.1:38080"}`;

let ps: any;
try {
  ps = requireFrom(a.pkg!);
} catch (e) {
  notRun(meta, `cannot load ${a.pkg}: ${(e as Error).message}`);
  process.exit(0);
}

await runJob(meta, async () => {
  const conn = ps.connect({ url });
  const client = new ps.Client({ url });
  const begin = (fn: (tx: any) => Promise<unknown>) => conn.transaction(fn);
  // 2.0 takes no query parameters at all, so the raw count inlines the tag as a literal.
  const literal = (s: string) => `'${s.replace(/'/g, "''")}'`;
  // 2.0 binds no parameters by design, and reylo refuses it by name at each statement, with its own
  // TypeError whose cause is PlanetScale's error.
  const refused = a.version!.startsWith("2.") ? { refused: /@planetscale\/database 2\.0 binds no parameters: use its 1\.x line/ } : {};
  return {
    ...meta,
    dialect: "mysql",
    adapter: "planetscale",
    count: async (tag) => Number((await conn.execute(`select count(*) as n from scratch where tag = ${literal(tag)}`)).rows[0].n),
    shapes: [
      { name: "connect() Connection", kind: "async", scope: (fn) => fn(conn), ...refused },
      { name: "Client", kind: "async", scope: (fn) => fn(client), ...refused },
      {
        name: "conn.transaction(tx)",
        kind: "async",
        inTransaction: true,
        ...refused,
        scope: (fn) => begin((tx) => fn(tx)),
        tx: callbackTx(
          begin,
          rawSavepoint((tx, sql) => tx.execute(sql)),
        ),
      },
      ...("refused" in refused
        ? []
        : [
            {
              name: "Connection in BEGIN/COMMIT",
              kind: "async" as const,
              skip: Object.fromEntries(["S16g", "S16i"].map((id) => [id, "each statement is an HTTP request, and the simulator's session takes one at a time, so what is sent together arrives in any order or not at all, without reylo too"])),
              tx: manualTx({
                open: async () => ({ client: ps.connect({ url }) }),
                begin: (c) => c.execute("BEGIN"),
                commit: (c) => c.execute("COMMIT"),
                rollback: (c) => c.execute("ROLLBACK"),
                exec: (c, sql) => c.execute(sql),
              }),
            },
          ]),
    ],
  };
});
