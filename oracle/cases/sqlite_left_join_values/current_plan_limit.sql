select t.id, p.name from teams t left join subs s on s.team = t.id and s.ends_at > unixepoch() join plans p on p.id = coalesce(s.plan, 1) where t.id = :id limit 1
