select a.id from (select t.id, coalesce(m.tenant, 1) as team from teams t left join members m on m.tenant = t.id and m.id = 10) a where a.id = a.team
