select t.name, p.plan from teams t join (stats s join plans p using (org_id, id)) using (org_id, id) where org_id = :org and id = :id
