select t.name, s.n from teams t join (select org_id, id, count(*) as n from members group by org_id, id) s using (org_id, id) where t.org_id = :org and t.id = :id
