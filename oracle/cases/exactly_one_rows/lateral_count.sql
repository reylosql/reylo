select o.n from people p left join lateral (select count(*)::bigint as n from memberships m where m.person_id = p.id) o on true
