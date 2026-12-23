select t.id, p.name from teams t left join lateral (select s.plan from subs s where s.team = t.id order by s.ends_at desc limit 1) s on true join plans p on p.id = coalesce(s.plan, 1) where t.id = 2
