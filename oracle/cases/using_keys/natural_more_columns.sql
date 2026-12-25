select s.seats, p.plan from stats s natural join plans p where s.org_id = :org and s.id = :id
