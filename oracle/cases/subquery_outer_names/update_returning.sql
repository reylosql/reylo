-- An UPDATE's RETURNING reads a LATERAL subquery of its FROM whose bare name is the null-extended users.name.
update posts t set title = t.title from posts q left join users s on false, lateral (select name from users u (a, b)) c where t.id = q.id returning c.name
