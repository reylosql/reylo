select t.id, p.name from teams t left join subs s on s.team = t.id and s.id = 1 join plans p on p.id = s.plan where t.id = coalesce(s.team, 1)
