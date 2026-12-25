select t.name, g.id from teams t natural join generate_series(1, 2) g (id) where t.org_id = :org and t.id = :id
