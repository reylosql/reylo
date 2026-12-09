select p.id, (select count(*) from memberships m where m.person_id = p.id) as n from people p
