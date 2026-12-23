select t.id, m.id as member from teams t left join members m on m.tenant = t.id and m.id = 10 where t.id = (select coalesce(m.tenant, 1))
