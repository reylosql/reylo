select t.id, m.id as member from teams t left join settings s using (id) as k left join members m on m.tenant = k.id and m.id = 10 where t.id = coalesce(m.tenant, 1)
