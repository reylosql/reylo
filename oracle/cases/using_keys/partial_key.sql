select t.name, s.state from teams t join seats s using (org_id, id) where org_id = :org and id = :id and s.state = 'held'
