select (select jsonb_agg(t.name) from tokens t where t.kind = 'service' and t.org_id = o.id) as names from orgs o
