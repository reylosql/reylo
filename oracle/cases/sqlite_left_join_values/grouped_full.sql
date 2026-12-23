select t.id, count(*) as n from teams t full join members m on m.tenant = t.id and m.id = 10 where t.id = coalesce(m.tenant, 1) group by t.id
