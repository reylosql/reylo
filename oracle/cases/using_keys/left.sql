select t.name, s.seats from teams t left join stats s using (org_id, id) where org_id = :org and t.id = :id
