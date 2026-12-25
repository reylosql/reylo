select r.* from (select * from teams t join stats s using (org_id, id)) r where r.org_id = :org and r.id = :id
