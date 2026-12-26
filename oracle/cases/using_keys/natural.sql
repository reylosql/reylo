select t.name, s.seats from teams t natural join stats s where org_id = :org and id = :id
