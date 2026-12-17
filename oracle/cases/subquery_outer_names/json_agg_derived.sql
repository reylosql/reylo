-- A derived table in a scalar subquery reads the bare name from the outer null-extended users; the JSON field probe makes it LATERAL beside the outer FROM.
select q.id, (select jsonb_agg(jsonb_build_object('n', c.name)) from (select name from users u (a, b)) c) as names from posts q left join users s on false
