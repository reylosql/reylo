select t.name, w.note from teams t join wide w using (id) where w.id = :id and t.org_id = :org
