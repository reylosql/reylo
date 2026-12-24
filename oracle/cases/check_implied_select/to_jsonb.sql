select to_jsonb(t) as doc from orgs o left join tokens t on t.org_id = o.id and t.kind = 'service'
