select t.name, p.plan from teams t join stats s using (org_id, id) join plans p on p.org_id = s.org_id and p.id = s.id where t.org_id = :org and s.id = :id
