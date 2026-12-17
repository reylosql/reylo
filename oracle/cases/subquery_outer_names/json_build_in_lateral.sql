-- A LATERAL subquery builds JSON from the bare name, the outer null-extended users.name.
select c.o from posts q left join users s on false cross join lateral (select jsonb_build_object('n', name) as o from users u (a, b)) c
