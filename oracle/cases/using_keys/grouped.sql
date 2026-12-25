select org_id, count(*) as n from teams t join members m using (org_id, id) where org_id = :org group by org_id
