select id, (select n.id, 'note' as kind, coalesce(n.status, 'none') as s from notes n where n.org_id = o.id for json path) as notes from orgs o
