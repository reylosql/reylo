select t.id, n.id as note from teams t left join (members m join notes n on n.member = m.id) on m.tenant = t.id and m.id = 10 and n.id = 100 where t.id = coalesce(m.tenant, n.member)
