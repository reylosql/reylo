select t.name, s.seats from teams t right join stats s using (org_id, id) where t.org_id = :org and t.id = :id
