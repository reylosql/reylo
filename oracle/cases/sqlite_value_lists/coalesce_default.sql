select o.id, coalesce(n.status, 'none') as note from orgs o left join notes n on n.org_id = o.id
