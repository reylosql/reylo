select t.name, s.seats from teams t left join stats s using (org_id, id) where s.org_id = :org and s.id = :id
