select o.status, n.status as note from orgs o join notes n on n.org_id = o.id where n.status = 'live'
