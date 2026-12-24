select t.id, m.id as member from teams t left join members m on m.tenant = t.parent and m.id = 10 where t.id = iif(m.id is null, 2, 1)
