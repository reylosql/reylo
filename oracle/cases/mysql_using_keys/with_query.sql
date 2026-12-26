with wanted as (select org_id, id from teams where org_id = :org and id = :id) select t.name from wanted join teams t using (org_id, id)
