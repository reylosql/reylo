select t.name, w.note from teams t join wide w using (id) where id = :id and t.org_id = :org
