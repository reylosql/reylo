select t.id, m.id as member from teams t left join members m on m.id = 10 where t.id = coalesce(m.tenant, 1)
