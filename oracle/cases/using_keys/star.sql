select * from teams t left join stats s using (org_id, id) where org_id = :org and id = :id
