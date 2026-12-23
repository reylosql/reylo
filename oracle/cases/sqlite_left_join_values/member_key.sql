select a.team from (select t.id as team, m.id as member from teams t left join members m on m.tenant = t.id where t.id = coalesce(m.tenant, 1)) a where a.member = 10
