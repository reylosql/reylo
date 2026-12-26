select t.name, s.seats, p.plan from teams t join stats s using (org_id, id) left join plans p using (org_id, id) where id = :id and org_id = :org
