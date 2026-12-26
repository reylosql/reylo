select r.* from (select * from teams t left join members m using (org_id, id)) r where r.org_id = :org and r.id = :id
