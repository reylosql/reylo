select t.name from orgs o left join (tokens t join orgs o2 on o2.id = t.org_id and t.kind = 'service') on o.id = t.org_id
