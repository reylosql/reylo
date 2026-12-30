select p.id, (select json_build_object('status', p.status, 'comment', c.id) from comment c where c.author_id = p.id and p.status = 'active' order by c.id limit 1) as doc from person p
