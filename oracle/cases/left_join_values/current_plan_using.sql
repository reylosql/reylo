select t.id, p.name from teams t left join (select team as id, plan from subs) s using (id) join plans p on p.id = coalesce(s.plan, 1) where t.id = 3
