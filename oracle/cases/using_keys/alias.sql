select t.name from teams t join stats s using (org_id, id) as k where k.org_id = :org and k.id = :id
