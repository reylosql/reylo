-- jsonb_build_object over the LATERAL column at the top, whose field probe is the renamed_left_join statement.
select jsonb_build_object('n', c.name) as o from posts q left join users s on false cross join lateral (select name from users u (a, b)) c
