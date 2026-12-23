select t.id, u.id as other from teams t left join members m on m.tenant = t.id and m.id = 10 left join teams u on u.id = coalesce(m.tenant, 1) where t.id = u.id
