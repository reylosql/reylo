select o.n from people p left join lateral (select m.id as n from memberships m where m.person_id = p.id limit 1) o on true
