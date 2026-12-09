select o.n from people p left join lateral (select count(*) as n, generate_series(1, 0) as s from memberships) o on true
