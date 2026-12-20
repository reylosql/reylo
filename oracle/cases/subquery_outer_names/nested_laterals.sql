-- A LATERAL subquery inside a LATERAL subquery reads the bare name from the top query's null-extended users.
select c.name from posts q left join users s on false cross join lateral (select d.name from posts w, lateral (select name from users u (a, b)) d) c
