select t.name, m.email from teams t join members m using (org_id) where t.org_id = :org and t.id = :id
