select t.id, m.id as member from teams t left join (members m join notes n on n.member = m.id) on m.tenant = t.id where n.id = 100 and t.id = coalesce(m.tenant, 1)
