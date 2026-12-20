# Next.js

> How to use Reylo in a Next.js app. The config wrapper, queries in server code, client components and the build's type check.

Your server code imports `.sql` files, and the build checks their types.

| | |
| --- | --- |
| Config | `withReylo` from `reylo/next`, around your Next.js config |
| Bundlers | Turbopack, and webpack with `--webpack` |
| Queries run in | Server components, route handlers and server actions |
| Edge runtime | A driver that connects over HTTP or WebSockets, such as Neon's |
| Example | [nextjs](https://github.com/reylosql/reylo/tree/main/examples/nextjs), a Next.js 16.4 app on Postgres with a page, a server action and a route handler |

```sql
create table users (
  id serial primary key,
  name text not null,
  email text
);

create table posts (
  id serial primary key,
  user_id integer not null references users (id),
  title text not null,
  body text
);
```

## Setup

Wrap your Next.js config with `withReylo`, which loads `.sql` files in server code:

`next.config.ts`:

```ts
import type { NextConfig } from "next";
import { withReylo } from "reylo/next";

const nextConfig: NextConfig = {
  // ...
};

export default withReylo(nextConfig);
```

Add Reylo to `tsconfig.json` as a content mapper, as in [Setup](https://reylo.dev/docs/typescript#typescript):

`tsconfig.json`:

```jsonc
{
  "compilerOptions": { /* ... */ },
  "contentMappers": [{ "package": "reylo" }]
}
```

To type-check without building, run `next typegen` first, which writes the route types:

`package.json`:

```json
{
  "scripts": {
    "typecheck": "next typegen && tsc --noEmit --runExternalCode"
  }
}
```

## Server code

Await a query in a server component. Route handlers and server actions run queries the same way:

`page.tsx`:

```tsx
import { db } from "@/lib/db";
import listPosts from "./list_posts.sql";

export default async function Page() {
  const posts = await listPosts.run(db);
  //    ^? const posts: {
  //           id: Id<number, "public.posts.id">;
  //           title: string;
  //           author: string;
  //       }[]
  return (
    <ul>
      {posts.map((post) => (
        <li key={post.id}>
          {post.title} by {post.author}
        </li>
      ))}
    </ul>
  );
}
```

`list_posts.sql`:

```sql
select p.id, p.title, u.name as author
from posts p
join users u on u.id = p.user_id
order by p.id
```

## Client components

A client component can't import a query. Run it in a server component, and pass the rows as props:

`page.tsx`:

```tsx
import { db } from "@/lib/db";
import listPosts from "./list_posts.sql";
import { PostList } from "./post-list";

export default async function Page() {
  return <PostList posts={await listPosts.run(db)} />;
}
```

`post-list.tsx`:

```tsx
"use client";
import type listPosts from "./list_posts.sql";

type Posts = Awaited<ReturnType<typeof listPosts.run>>;

export function PostList({ posts }: { posts: Posts }) {
  return (
    <ul>
      {posts.map((post) => (
        <li key={post.id}>{post.title}</li>
      ))}
    </ul>
  );
}
```

A type-only import, as in `post-list.tsx`, is fine. Importing the query itself into a client component fails the build.

## Building

The build runs Reylo's type check after the compile. A type error in a query or its caller stops it:

```terminal
$ next build
✓ Compiled successfully in 1760ms
  Running next.config.js provided runAfterProductionCompile ...
app/page.tsx(10,33): error TS2551: Property 'authr' does not exist on type '{ id: number; title: string; author: string; }'. Did you mean 'author'?
⨯ Failed to run runAfterProductionCompile: Failed to type check (tsc --runExternalCode).
```

How the build checks types:

- Next.js's own check runs without `--runExternalCode`, so `withReylo` turns it off and runs Reylo's instead. The build still prints "Skipping validation of types" for Next.js's check.
- Setting `typescript.ignoreBuildErrors` in your config turns Reylo's check off too.
- The build needs your dev database, as the type check does. In CI, start it and [apply your migrations](https://reylo.dev/docs/deployment) first. A host that builds before it migrates, such as Vercel, can [run the build on a dry run of the deploy](https://reylo.dev/docs/deployment#build-before-migrate).
