update plans p set plan = t.name from teams t join stats s using (org_id, id) where t.org_id = :org and t.id = :id and p.org_id = t.org_id and p.id = t.id returning p.plan
