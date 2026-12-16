-- jsonb_agg of the LATERAL column at the top, whose elements are the null-extended users.name.
select jsonb_agg(c.name) as names from posts q left join users s on false cross join lateral (select name from users u (a, b)) c
