select t.id, m.id as member from members m right join teams t on m.tenant = t.id and m.id = 10 where t.id = coalesce(m.tenant, 1)
