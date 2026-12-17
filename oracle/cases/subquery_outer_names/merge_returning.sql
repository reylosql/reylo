-- A MERGE's RETURNING reads its source's column, which is a LATERAL subquery's bare name renamed away there: the null-extended users.name.
merge into posts t using (select q.id, c.name from posts q left join users s on false cross join lateral (select name from users u (a, b) where u.a = q.user_id) c) src on t.id = src.id when matched then update set title = t.title returning src.name
