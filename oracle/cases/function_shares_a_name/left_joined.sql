select o.name, t.id, t.title from orgs o left join api.todos() t on t.org = o.id
