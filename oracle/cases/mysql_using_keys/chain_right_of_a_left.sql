select t.name, p.plan from teams t left join (stats s join plans p using (org_id, id)) using (org_id, id) where t.org_id = :org and t.id = :id
