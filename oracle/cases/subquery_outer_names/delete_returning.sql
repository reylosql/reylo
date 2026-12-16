-- A DELETE's RETURNING reads a LATERAL subquery of its USING whose bare name is the null-extended users.name.
delete from posts t using posts q left join users s on false, lateral (select name from users u (a, b)) c where t.id = q.id returning c.name
