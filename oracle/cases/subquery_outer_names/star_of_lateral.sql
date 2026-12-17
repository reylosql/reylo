-- c.* expands the LATERAL subquery's columns, the first the outer null-extended users.name.
select c.* from posts q left join users s on false cross join lateral (select name, u.a from users u (a, b)) c
