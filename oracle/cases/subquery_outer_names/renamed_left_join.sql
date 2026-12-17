-- A bare name the LATERAL subquery's one table no longer has (renamed by its column list) is the LEFT JOIN's null-extended users.name, which the aliased reading calls the subquery's own.
select c.name from posts q left join users s on false cross join lateral (select name from users u (a, b)) c
