select t.name, m.email from teams t join members m using (org_id, id) where org_id = :org and id = :id
