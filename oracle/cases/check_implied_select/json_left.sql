select json_build_object('n', t.name) as doc from orgs o left join tokens t on t.org_id = o.id and t.kind = 'service'
