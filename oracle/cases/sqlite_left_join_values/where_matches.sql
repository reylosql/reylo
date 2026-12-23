select t.id, m.id as member from teams t left join members m on m.tenant = t.id where m.id = 10 and t.id = coalesce(m.tenant, 1)
