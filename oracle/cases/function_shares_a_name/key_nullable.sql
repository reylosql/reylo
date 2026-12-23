select id, name from keyed.orgs(nullif(:id::int, 0))
