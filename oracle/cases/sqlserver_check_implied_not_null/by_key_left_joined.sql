select o.id, t.name from orgs o left join tokens t on t.id = o.id and t.kind = 'service' where o.id = :id
