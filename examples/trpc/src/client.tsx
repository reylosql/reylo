import { QueryClient } from "@tanstack/query-core";
import { queryCollectionOptions } from "@tanstack/query-db-collection";
import { collectionOptions, DbClient, DbProvider, isNull, useLiveQuery } from "@tanstack/react-db";
import { createTRPCClient, httpLink } from "@trpc/client";
import { useState } from "react";
import { createRoot } from "react-dom/client";
import type { AppRouter } from "./server.ts";

const api = createTRPCClient<AppRouter>({ links: [httpLink({ url: "/trpc" })] });
const db = new DbClient();
const queryClient = new QueryClient();
const tasks = collectionOptions("tasks", () =>
  queryCollectionOptions({
    queryClient,
    queryKey: ["tasks"],
    queryFn: () => api.tasks.query(),
    getKey: (task) => task.id,
    staleTime: Infinity,
  }),
);

function TaskList() {
  const [unassigned, setUnassigned] = useState(false);
  const [descending, setDescending] = useState(false);
  const { data, isLoading, isLoadingError } = useLiveQuery({
    queryKey: ["list", unassigned, descending],
    query: (q) => {
      const all = q.from({ task: tasks });
      const visible = unassigned ? all.where(({ task }) => isNull(task.assignee)) : all;
      return visible.orderBy(({ task }) => task.title, descending ? "desc" : "asc");
    },
  });

  return (
    <main>
      <h1>Tasks</h1>
      <nav aria-label="Task filters">
        <button aria-pressed={!unassigned} onClick={() => setUnassigned(false)}>All</button>
        <button aria-pressed={unassigned} onClick={() => setUnassigned(true)}>Unassigned</button>
        <button onClick={() => setDescending(!descending)}>Title: {descending ? "Z–A" : "A–Z"}</button>
      </nav>
      {isLoadingError ? <p role="alert">Could not load tasks.</p> :
        isLoading ? <p>Loading tasks…</p> :
        data.length === 0 ? <p>No tasks found.</p> :
        <ul>
          {data.map((task) => (
            <li key={task.id}>
              {task.title}
              <span>{task.assignee ?? "Unassigned"}</span>
            </li>
          ))}
        </ul>}
    </main>
  );
}

createRoot(document.getElementById("root")!).render(
  <DbProvider client={db}><TaskList /></DbProvider>,
);
