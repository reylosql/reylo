// Signs a user up through Better Auth, and reads their row and the app's own beside it.
import { auth } from "./auth.ts";
import { db, sql } from "./db.ts";
import getAccount from "./get_account.sql";

const { user } = await auth.api.signUpEmail({ body: { name: "Ada", email: "ada@example.com", password: "password1234" } });
await sql`insert into projects ("ownerId", name) values (${user.id}, 'Engine')`;
const account = await db.run(getAccount, { id: user.id });
const name: string | undefined = account?.projects[0]?.name;
console.log(JSON.stringify(account), name);
await sql.end();
