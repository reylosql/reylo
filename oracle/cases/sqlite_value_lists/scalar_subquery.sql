select n.id, (select o.status from orgs o where o.id = n.org_id) as s from notes n
