# Reylo example: tRPC and TanStack DB

A React task list gets its types from a Postgres query:

```sql
select t.id, t.title, u.name as assignee
from tasks t
left join users u on u.id = t.assignee_id
```

Try renaming `assignee` to `owner` in [the query](./src/list_tasks.sql). Run `npm run typecheck` after setup and TypeScript flags both uses in [React](./src/client.tsx).

## Run it

Use Node 24+ and a dedicated, empty Postgres database. From this directory:

```sh
npm install
createdb reylo_tasks
unset DATABASE_URL
cp .env.example .env
```

Check the connection URL in `.env` before creating the tables:

```sh
npm run setup   # creates users and tasks once
npm run build   # checks the types and bundles the client
npm start
```

Open [the task list](http://127.0.0.1:3000) and click **Unassigned**. TanStack DB filters and sorts the four tasks locally, without another request.

## How Reylo is wired in

The [tRPC server](./src/server.ts) imports the query and runs it on a `pg` pool:

```ts
import listTasks from "./list_tasks.sql";

const router = t.router({
  tasks: t.procedure.query(() => listTasks.run(pool)),
});
export type AppRouter = typeof router;
```

The browser imports only the router type. The TanStack DB collection infers `assignee` as `string | null` from the left join:

```ts
const tasks = collectionOptions("tasks", () =>
  queryCollectionOptions({
    queryClient,
    queryKey: ["tasks"],
    queryFn: () => api.tasks.query(),
    getKey: (task) => task.id,
    staleTime: Infinity,
  }),
);
```

## In your own project

Use the versions in [package.json](./package.json), including Reylo 0.13.0. Add the top-level `contentMappers` entry from [tsconfig.json](./tsconfig.json).

Set `DATABASE_URL` for both commands:

```sh
npx tsc --noEmit --runExternalCode
node --import reylo/register src/server.ts
```
