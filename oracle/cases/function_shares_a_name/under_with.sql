with todos as (select id, null::text as title from orgs) select t.title from todos cross join api.todos() t
