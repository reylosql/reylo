select t.id, p.name from teams t left join subs s on s.team = t.id and s.plan in (select id from plans where name <> 'old') join plans p on p.id = coalesce(s.plan, 1) where t.id = 2
