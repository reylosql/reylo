select t.name from orgs o left join tokens t on t.org_id = o.id where t.kind = 'service'
