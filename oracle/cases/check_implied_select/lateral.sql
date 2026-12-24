select s.name from orgs o left join lateral (select t.name from tokens t where t.kind = 'service' and t.org_id = o.id) s on true
