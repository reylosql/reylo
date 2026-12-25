select o.id, n.status from orgs o left join notes n on n.org_id = o.id and n.status = 'live'
