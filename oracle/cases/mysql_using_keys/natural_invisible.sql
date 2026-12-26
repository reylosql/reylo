select h.note, s.seats from stats s natural join hidden h where s.org_id = :org and s.id = :id
