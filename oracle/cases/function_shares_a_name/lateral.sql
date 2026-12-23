select o.name, t.title, t.note from orgs o cross join lateral named.todos(o.id) t
