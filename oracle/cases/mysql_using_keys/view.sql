select h.name, s.seats from held h join stats s using (org_id, id) where org_id = :org and id = :id
