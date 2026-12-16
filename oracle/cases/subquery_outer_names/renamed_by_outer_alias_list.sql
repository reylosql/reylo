-- The subquery's column renamed by the LATERAL alias's column list, still the outer null-extended users.name.
select c.x from posts q left join users s on false cross join lateral (select name from users u (a, b)) c (x)
