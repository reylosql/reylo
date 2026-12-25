select t.name, s.seats from teams t natural left join stats s where t.org_id = :org and t.id = :id
