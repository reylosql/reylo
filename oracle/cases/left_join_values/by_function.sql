select t.id, m.id as member from teams t left join (members m join abs(t.id) as f(team) on f.team = m.tenant) on m.id = 10 where t.id = coalesce(m.tenant, 1)
