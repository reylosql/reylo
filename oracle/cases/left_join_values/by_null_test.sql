select t.id, m.id as member from teams t left join members m on m.tenant = t.parent and m.id = 10 where t.id = (m.id is null)::int + 1
