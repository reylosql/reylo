select t.name, s.seats from teams t full join stats s using (org_id, id) where org_id = :org and id = :id
