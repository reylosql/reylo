-- A bare * expands every item, the LATERAL subquery's first column the outer null-extended users.name.
select * from posts q left join users s on false cross join lateral (select name from users u (a, b)) c
