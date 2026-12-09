select o.n from people p left join lateral (select count(*) as n from memberships m where m.person_id = p.id having count(*) > 0) o on true
